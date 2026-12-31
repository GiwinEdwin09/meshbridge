//! Runs the generator without a UI, e.g. on a Linux GPU server or in CI.
//!
//! ```text
//! meshbridge-headless [--data <dir>] [--adapters <dir>] [--port <port>] [--host <ip>]
//! ```
//! The pairing code is printed on start-up and whenever it changes.

use std::net::IpAddr;
use std::path::PathBuf;

use meshbridge_generator_core::{Generator, GeneratorEvent, GeneratorOptions};

fn usage() -> ! {
    eprintln!("usage: meshbridge-headless [--data <dir>] [--adapters <dir>] [--port <port>] [--host <ip>]");
    std::process::exit(2)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let mut data: Option<PathBuf> = None;
    let mut adapters: Option<PathBuf> = None;
    let mut port: Option<u16> = None;
    let mut host: Option<IpAddr> = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--data") => data = args.next().map(PathBuf::from),
            Some("--adapters") => adapters = args.next().map(PathBuf::from),
            Some("--port") => port = args.next().and_then(|p| p.to_str()?.parse().ok()).or_else(|| usage()),
            Some("--host") => host = args.next().and_then(|h| h.to_str()?.parse().ok()).or_else(|| usage()),
            _ => usage(),
        }
    }
    let data = data.unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join("meshbridge-data"));
    let mut opts = GeneratorOptions::in_dir(data.clone());
    opts.bundled_adapters = adapters.or_else(|| {
        // Running from the repo: use its adapters folder.
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        repo.is_dir().then_some(repo)
    });
    opts.bundled_uv = meshbridge_generator_core::machine::sidecar_uv();
    opts.port_override = port;
    opts.bind_host = host;

    let generator = Generator::start(opts).await?;
    let snap = generator.snapshot();
    println!("meshbridge generator \"{}\" — data in {}", snap.settings.name, data.display());
    match &snap.server.error {
        Some(e) => println!("server error: {e}"),
        None => println!("listening on {} (LAN: {})", snap.server.listening.join(", "), snap.server.lan_addresses.join(", ")),
    }
    for a in &snap.adapters {
        match &a.info {
            Some(i) if i.available => println!("adapter {} ({}) ready", i.id, i.kind.as_str()),
            Some(i) => println!("adapter {} unavailable: {}", i.id, i.unavailable_reason.clone().unwrap_or_default()),
            None => println!("invalid adapter in {}: {}", a.dir, a.errors.join("; ")),
        }
    }
    println!("pairing code: {}", snap.pairing.code);

    let mut events = generator.engine().subscribe();
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            ev = events.recv() => {
                if let Ok(GeneratorEvent::Pairing { pairing }) = ev {
                    println!("pairing code: {}", pairing.code);
                }
            }
        }
    }
    println!("shutting down…");
    generator.shutdown().await;
    Ok(())
}
