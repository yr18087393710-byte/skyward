//! Download a package the way the recovery does, and say how fast it came.
//!
//! `cargo run -p skyward-net --example fetch -- <url> <path> [sha256]`

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use skyward_net::download::{self, Progress, Sum};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let url = args.get(1).expect("a url");
    let path = PathBuf::from(args.get(2).expect("a path"));
    let sum = match args.get(3) {
        Some(hex) => Sum::Sha256(hex.clone()),
        None => Sum::Sha256("00".repeat(32)),
    };
    let servers: skyward_net::http::Servers =
        std::sync::Arc::new(std::sync::Mutex::new(vec![std::net::Ipv4Addr::new(8, 8, 8, 8)]));
    let agent = skyward_net::http::agent(servers);
    let started = Instant::now();
    let mut told = Instant::now();
    let mut rate = 0.0;
    let result = download::fetch(&agent, url, &path, &sum, &AtomicBool::new(false), &mut |p| {
        if let Progress::Downloading { done, total } = p {
            if told.elapsed().as_millis() >= 500 {
                told = Instant::now();
                rate = done as f64 / started.elapsed().as_secs_f64() / (1024.0 * 1024.0);
                println!("{done} of {total} bytes, {rate:.2} MiB/s");
            }
        }
    });
    let took = started.elapsed().as_secs_f64();
    println!("{result:?} in {took:.1}s, {:.2} MiB/s", path.metadata().map(|m| m.len()).unwrap_or(0) as f64 / took / (1024.0 * 1024.0));
    Ok(())
}