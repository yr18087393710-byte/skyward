//! Ask the phone maker's update server what the newest full package for a
//! phone is, and print its version, its package and where it is.
//!
//! `cargo run -p skyward-net --example newest -- pandora OS4.0.4.0.XBLCNXM 17`

use anyhow::Result;
use skyward_net::release::{self, Installed};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let device = args.get(1).cloned().unwrap_or_else(|| "pandora".into());
    let version = args.get(2).cloned().unwrap_or_else(|| "OS4.0.4.0.XBLCNXM".into());
    let android = args.get(3).cloned().unwrap_or_else(|| "17".into());
    let installed = Installed { device, version, android, unlocked: false };
    let agent = skyward_net::http::agent(crate::default_servers());
    match release::ask(&agent, "https://update.miui.com/updates/miotaV3.php", &installed)? {
        Some(r) => {
            println!("version={}", r.version);
            println!("name={}", r.name);
            println!("md5={}", r.md5);
            println!("size={}", r.size);
            for url in &r.urls {
                println!("url={url}");
            }
        }
        None => println!("none"),
    }
    Ok(())
}

/// The names the phone's network gave, which this only needs for the host in
/// the updater's address.
fn default_servers() -> skyward_net::http::Servers {
    std::sync::Arc::new(std::sync::Mutex::new(vec![std::net::Ipv4Addr::new(8, 8, 8, 8)]))
}