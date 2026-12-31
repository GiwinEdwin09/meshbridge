//! Small helpers: ids, hashing, random tokens, file names.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

/// A new random id: a UUID v4 without dashes (32 hex chars).
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 0xf) as usize] as char);
    }
    s
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// SHA-256 (lower-case hex) and size of a file, streamed in 1 MiB chunks.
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

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    if getrandom::fill(&mut buf).is_err() {
        // Extremely unlikely; fall back to UUID v4 randomness (also from the OS RNG).
        for chunk in buf.chunks_mut(16) {
            let id = uuid::Uuid::new_v4();
            chunk.copy_from_slice(&id.as_bytes()[..chunk.len()]);
        }
    }
    buf
}

/// A long-lived auth token: 32 random bytes as hex.
pub fn random_token() -> String {
    hex(&random_bytes::<32>())
}

/// A 6-digit pairing code, uniformly distributed.
pub fn random_code() -> String {
    loop {
        let b = random_bytes::<4>();
        let v = u32::from_le_bytes(b);
        // Rejection sampling avoids modulo bias.
        if v < u32::MAX - (u32::MAX % 1_000_000) {
            return format!("{:06}", v % 1_000_000);
        }
    }
}

/// Compares two strings without leaking where they differ through timing.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// On Windows, `\\?\C:\x` as plain `C:\x`. Tauri's path resolver and `canonicalize` return that form,
/// but it looks broken in the UI and some tools that adapters run can't open it. Long paths keep the
/// prefix (they need it), and so does anything that isn't on a drive letter.
pub fn plain_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        // Windows' classic limit is 260; leave room for files inside a folder.
        const LONGEST_PLAIN: usize = 200;
        let on_drive = matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)));
        if let Some(plain) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            if on_drive && plain.encode_utf16().count() <= LONGEST_PLAIN {
                return PathBuf::from(plain);
            }
        }
    }
    path
}

/// Lower-case ASCII extension of a file name (without the dot), if it is short and alphanumeric.
pub fn safe_extension(name: &str) -> Option<String> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    (!ext.is_empty() && ext.len() <= 8 && ext.chars().all(|c| c.is_ascii_alphanumeric())).then_some(ext)
}

/// Makes a file name safe on every OS: no separators or control characters, no Windows reserved
/// names, no trailing dots/spaces, at most 120 bytes. Keeps non-ASCII letters.
pub fn sanitize_file_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    while out.ends_with('.') || out.ends_with(' ') {
        out.pop();
    }
    let trimmed = out.trim_start_matches(['.', ' ']).to_string();
    let mut out = if trimmed.is_empty() { "file".to_string() } else { trimmed };
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
        "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        out.insert(0, '_');
    }
    if out.len() > 120 {
        let ext = safe_extension(&out).map(|e| format!(".{e}")).unwrap_or_default();
        let mut cut = 120 - ext.len();
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str(&ext);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_sha() {
        assert_eq!(hex(&[0, 15, 255]), "000fff");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn tokens_and_codes() {
        let t = random_token();
        assert_eq!(t.len(), 64);
        assert_ne!(t, random_token());
        for _ in 0..50 {
            let c = random_code();
            assert_eq!(c.len(), 6);
            assert!(c.chars().all(|c| c.is_ascii_digit()));
        }
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));
    }

    #[test]
    fn file_names() {
        assert_eq!(sanitize_file_name("model.glb"), "model.glb");
        assert_eq!(sanitize_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(sanitize_file_name("con.txt"), "_con.txt");
        assert_eq!(sanitize_file_name("椅子 モデル.glb"), "椅子 モデル.glb");
        assert_eq!(sanitize_file_name("name. "), "name");
        assert_eq!(sanitize_file_name(""), "file");
        let long = format!("{}.png", "é".repeat(200));
        let s = sanitize_file_name(&long);
        assert!(s.len() <= 120 && s.ends_with(".png"), "{s}");
        assert_eq!(safe_extension("A.PNG").as_deref(), Some("png"));
        assert_eq!(safe_extension("noext"), None);
    }

    #[test]
    fn plain_paths_still_point_to_the_same_folder() {
        let dir = std::env::temp_dir().join(format!("mb plain ü {}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let canon = dir.canonicalize().unwrap();
        let plain = plain_path(canon.clone());
        assert!(!plain.to_string_lossy().starts_with(r"\\?\"), "{}", plain.display());
        assert_eq!(plain.canonicalize().unwrap(), canon);
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn plain_paths_keep_a_needed_prefix() {
        let plain = |s: &str| plain_path(PathBuf::from(s)).to_string_lossy().into_owned();
        assert_eq!(plain(r"\\?\C:\Users\Zoë\meshbridge Generator\adapters"), r"C:\Users\Zoë\meshbridge Generator\adapters");
        assert_eq!(plain(r"D:\already plain"), r"D:\already plain");
        assert_eq!(plain(r"\\?\UNC\server\share\x"), r"\\?\UNC\server\share\x");
        let long = format!(r"\\?\C:\{}", "a".repeat(300));
        assert_eq!(plain(&long), long);
    }

    #[tokio::test]
    async fn file_hash() {
        let dir = std::env::temp_dir().join(format!("mb-hash-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a b ü.bin");
        std::fs::write(&p, b"abc").unwrap();
        let (h, n) = sha256_file(&p).await.unwrap();
        assert_eq!(n, 3);
        assert_eq!(h, sha256_hex(b"abc"));
        std::fs::remove_dir_all(dir).ok();
    }
}
