//! Addresses, HTTP helpers, and resumable uploads/downloads with SHA-256 checks.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use meshbridge_protocol::*;
use reqwest::StatusCode;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// Parses what the user typed in "Connect": `192.168.1.20`, `my-pc.local:47800`, `[::1]:47800`,
/// `fe80::1`, or the same with `http://` in front.
pub fn parse_address(input: &str) -> Result<(String, u16), String> {
    let mut s = input.trim();
    for prefix in ["http://", "ws://", "https://", "wss://"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
        }
    }
    let s = s.split('/').next().unwrap_or("").trim();
    if s.is_empty() {
        return Err("Enter the generator's IP address or host name".into());
    }
    let bad_port = || format!("\"{input}\" has an invalid port (use 1-65535)");
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| format!("\"{input}\" is missing a closing ]"))?;
        let host = &rest[..end];
        let port = match rest[end + 1..].strip_prefix(':') {
            Some(p) => p.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(bad_port)?,
            None if rest[end + 1..].is_empty() => DEFAULT_PORT,
            None => return Err(format!("\"{input}\" isn't a valid address")),
        };
        (host.to_string(), port)
    } else if s.matches(':').count() == 1 {
        let (h, p) = s.split_once(':').unwrap_or((s, ""));
        (h.to_string(), p.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(bad_port)?)
    } else {
        // No colon, or several (a bare IPv6 address).
        (s.to_string(), DEFAULT_PORT)
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | '@' | '?' | '#')) {
        return Err(format!("\"{input}\" isn't a valid address"));
    }
    Ok((host, port))
}

/// `host:port` for display, with brackets around IPv6 addresses.
pub fn display_addr(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

pub fn base_url(host: &str, port: u16) -> String {
    format!("http://{}", display_addr(host, port))
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .read_timeout(Duration::from_secs(60))
        .no_proxy()
        .build()
        .expect("HTTP client")
}

/// Turns a failed request into a sentence for the UI.
pub fn describe_http_error(e: &reqwest::Error, addr: &str) -> String {
    if e.is_connect() {
        let detail = std::error::Error::source(e).map(|s| s.to_string()).unwrap_or_default();
        let detail = detail.to_lowercase();
        if detail.contains("refused") {
            return format!(
                "Can't reach {addr}: connection refused. Is the generator app running, and is that its port?"
            );
        }
        return format!(
            "Can't reach {addr}. Check the address, that both machines are on the same network, and that the \
             generator's firewall allows the port."
        );
    }
    if e.is_timeout() {
        return format!("{addr} didn't answer in time. Check the address and the generator's firewall.");
    }
    format!("Request to {addr} failed: {e}")
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn sha256_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    Ok((hex(&hasher.finalize()), size))
}

/// A file name that is safe on every OS: no folders, no `..`, no reserved characters.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim_start_matches(['.', ' ']).trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() {
        "file".into()
    } else {
        cleaned
    }
}

/// Short folder name for a job's results: a slug of its label plus the start of its id.
pub fn result_folder_name(label: Option<&str>, job_id: &str) -> String {
    let label = label.unwrap_or("").trim();
    // "photo.png" -> "photo"
    let stem = match label.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) => stem,
        _ => label,
    };
    let mut slug = String::new();
    for c in stem.chars() {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.chars().count() >= 32 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "model" } else { slug };
    let id: String = job_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    format!("{slug}-{id}")
}

/// Why a transfer attempt failed, and whether trying again could help.
#[derive(Debug)]
pub enum TransferError {
    Retry(String),
    Fatal(String),
}

impl TransferError {
    pub fn message(&self) -> &str {
        match self {
            TransferError::Retry(m) | TransferError::Fatal(m) => m,
        }
    }
}

async fn api_message(resp: reqwest::Response) -> String {
    let status = resp.status();
    match resp.json::<ApiError>().await {
        Ok(e) => e.message,
        Err(_) => format!("HTTP {status}"),
    }
}

/// Everything needed to talk HTTP to the generator. The token is never logged.
#[derive(Clone)]
pub struct Endpoint {
    pub base: String,
    pub addr: String,
    pub token: String,
}

/// An input file ready to upload.
pub struct UploadFile {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

impl UploadFile {
    pub async fn inspect(path: &Path) -> Result<Self, String> {
        let meta = tokio::fs::metadata(path).await.map_err(|e| format!("Can't read {}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        if meta.len() > MAX_UPLOAD_BYTES {
            return Err(format!("{} is too large (max {} MiB)", path.display(), MAX_UPLOAD_BYTES >> 20));
        }
        let (sha256, size) = sha256_file(path).await.map_err(|e| format!("Can't read {}: {e}", path.display()))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "input".into());
        Ok(Self { path: path.to_path_buf(), name, size, sha256 })
    }
}

/// One upload attempt: asks how much already arrived, then sends the rest.
pub async fn upload_once(
    http: &reqwest::Client,
    ep: &Endpoint,
    upload_id: &str,
    file: &UploadFile,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<(), TransferError> {
    let url = format!("{}{}", ep.base, upload_path(upload_id));
    let retry = |e: reqwest::Error| TransferError::Retry(describe_http_error(&e, &ep.addr));
    let head = http.head(&url).bearer_auth(&ep.token).send().await.map_err(retry)?;
    if head.status() == StatusCode::UNAUTHORIZED {
        return Err(TransferError::Fatal("The generator rejected this app's token. Pair again.".into()));
    }
    let header = |name: &str| head.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let mut offset = header(UPLOAD_OFFSET_HEADER).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let complete = header(UPLOAD_COMPLETE_HEADER).as_deref() == Some("true");
    let same_file = header(SHA256_HEADER).as_deref() == Some(file.sha256.as_str());
    if complete && same_file {
        progress(file.size);
        return Ok(());
    }
    if offset > file.size || (offset > 0 && !same_file) {
        offset = 0;
    }

    let mut f = tokio::fs::File::open(&file.path)
        .await
        .map_err(|e| TransferError::Fatal(format!("Can't read {}: {e}", file.path.display())))?;
    f.seek(SeekFrom::Start(offset)).await.map_err(|e| TransferError::Fatal(e.to_string()))?;
    progress(offset);
    // The body stream must be 'static, so it reports progress through a watch channel that this
    // task drains while the request runs.
    let mut sent = offset;
    let (tx, mut rx) = tokio::sync::watch::channel(offset);
    let stream = tokio_util::io::ReaderStream::with_capacity(f.take(file.size - offset), 256 * 1024).map(move |chunk| {
        if let Ok(bytes) = &chunk {
            sent += bytes.len() as u64;
            let _ = tx.send(sent);
        }
        chunk
    });
    let request = http
        .put(&url)
        .bearer_auth(&ep.token)
        .header(UPLOAD_LENGTH_HEADER, file.size.to_string())
        .header(UPLOAD_OFFSET_HEADER, offset.to_string())
        .header(SHA256_HEADER, &file.sha256)
        .header(UPLOAD_NAME_HEADER, percent_encode(&file.name))
        .body(reqwest::Body::wrap_stream(stream))
        .send();
    tokio::pin!(request);
    let resp = loop {
        tokio::select! {
            r = &mut request => break r.map_err(retry)?,
            changed = rx.changed() => {
                if changed.is_ok() {
                    progress(*rx.borrow_and_update());
                } else {
                    break (&mut request).await.map_err(retry)?;
                }
            }
        }
    };
    match resp.status() {
        s if s.is_success() => {
            let status: UploadStatus = resp.json().await.map_err(|e| TransferError::Retry(e.to_string()))?;
            if status.complete {
                progress(file.size);
                Ok(())
            } else {
                Err(TransferError::Retry(format!("Upload stopped at {} of {} bytes", status.offset, file.size)))
            }
        }
        StatusCode::CONFLICT => Err(TransferError::Retry(api_message(resp).await)),
        StatusCode::UNAUTHORIZED => Err(TransferError::Fatal("The generator rejected this app's token. Pair again.".into())),
        s if s.is_server_error() => Err(TransferError::Retry(api_message(resp).await)),
        StatusCode::BAD_REQUEST => {
            let msg = api_message(resp).await;
            if msg.to_lowercase().contains("checksum") {
                Err(TransferError::Retry(msg))
            } else {
                Err(TransferError::Fatal(msg))
            }
        }
        _ => Err(TransferError::Fatal(api_message(resp).await)),
    }
}

/// One download attempt into `<dest>.part`, resuming with a Range request, then verifies the
/// SHA-256 and moves the file into place.
pub async fn download_once(
    http: &reqwest::Client,
    ep: &Endpoint,
    file: &OutputFile,
    dest: &Path,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<(), TransferError> {
    if !file.url.starts_with("/jobs/") || file.url.contains("..") {
        return Err(TransferError::Fatal(format!("The generator sent an unexpected file address: {}", file.url)));
    }
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let io_fatal = |e: std::io::Error| TransferError::Fatal(format!("Can't write {}: {e}", part.display()));

    let mut have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    if have > file.size {
        let _ = tokio::fs::remove_file(&part).await;
        have = 0;
    }
    if have < file.size || file.size == 0 {
        let mut req = http.get(format!("{}{}", ep.base, file.url)).bearer_auth(&ep.token);
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let resp = req.send().await.map_err(|e| TransferError::Retry(describe_http_error(&e, &ep.addr)))?;
        let append = match resp.status() {
            StatusCode::PARTIAL_CONTENT => true,
            StatusCode::OK => {
                have = 0;
                false
            }
            StatusCode::RANGE_NOT_SATISFIABLE => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(TransferError::Retry("Restarting the download".into()));
            }
            StatusCode::UNAUTHORIZED => {
                return Err(TransferError::Fatal("The generator rejected this app's token. Pair again.".into()))
            }
            StatusCode::NOT_FOUND => {
                return Err(TransferError::Fatal(format!(
                    "The generator no longer has {} (it may have been cleaned up after the retention period)",
                    file.name
                )))
            }
            s if s.is_server_error() => return Err(TransferError::Retry(api_message(resp).await)),
            _ => return Err(TransferError::Fatal(api_message(resp).await)),
        };
        let mut out = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(&part)
            .await
            .map_err(io_fatal)?;
        progress(have);
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk.map_err(|e| TransferError::Retry(format!("Download interrupted: {e}")))?;
            out.write_all(&bytes).await.map_err(io_fatal)?;
            have += bytes.len() as u64;
            progress(have);
        }
        out.flush().await.map_err(io_fatal)?;
        out.sync_all().await.map_err(io_fatal)?;
    }
    let (sha, size) = sha256_file(&part).await.map_err(io_fatal)?;
    if size != file.size || sha != file.sha256.to_ascii_lowercase() {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(TransferError::Retry(format!("{} arrived damaged (checksum mismatch); downloading it again", file.name)));
    }
    tokio::fs::rename(&part, dest).await.map_err(|e| TransferError::Fatal(format!("Can't save {}: {e}", dest.display())))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addresses() {
        assert_eq!(parse_address("192.168.1.20").unwrap(), ("192.168.1.20".into(), DEFAULT_PORT));
        assert_eq!(parse_address(" 10.0.0.5:5000 ").unwrap(), ("10.0.0.5".into(), 5000));
        assert_eq!(parse_address("http://my-pc.local:47800/").unwrap(), ("my-pc.local".into(), 47800));
        assert_eq!(parse_address("[::1]:9000").unwrap(), ("::1".into(), 9000));
        assert_eq!(parse_address("[fe80::1]").unwrap(), ("fe80::1".into(), DEFAULT_PORT));
        assert_eq!(parse_address("fe80::1").unwrap(), ("fe80::1".into(), DEFAULT_PORT));
        assert!(parse_address("").is_err());
        assert!(parse_address("host:0").is_err());
        assert!(parse_address("host:99999").is_err());
        assert!(parse_address("a b").is_err());
        assert!(parse_address("[::1").is_err());
    }

    #[test]
    fn formats_urls() {
        assert_eq!(base_url("::1", 47800), "http://[::1]:47800");
        assert_eq!(base_url("127.0.0.1", 1), "http://127.0.0.1:1");
    }

    #[test]
    fn folder_names_are_short_and_safe() {
        assert_eq!(result_folder_name(Some("photo.png"), "0123456789abcdef"), "photo-01234567");
        assert_eq!(result_folder_name(Some("Mein Stuhl (groß).jpeg"), "abcdef0123"), "Mein-Stuhl-groß-abcdef01");
        assert_eq!(result_folder_name(None, "ab"), "model-ab");
        assert_eq!(result_folder_name(Some("../../etc"), "ab"), "etc-ab");
        let long = "x".repeat(200);
        assert!(result_folder_name(Some(&long), "abcdefgh").len() <= 32 + 9);
    }

    #[test]
    fn file_names_cannot_escape() {
        assert_eq!(safe_file_name("../../evil.glb"), "evil.glb");
        assert_eq!(safe_file_name("..\\x.obj"), "x.obj");
        assert_eq!(safe_file_name(".."), "file");
        assert_eq!(safe_file_name("a:b?.glb"), "a_b_.glb");
        assert_eq!(safe_file_name("modèle.glb"), "modèle.glb");
    }
}
