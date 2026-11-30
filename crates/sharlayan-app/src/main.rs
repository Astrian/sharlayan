use std::env;
use std::path::PathBuf;
use std::thread;

use sharlayan_cn::CnSdoProvider;
use sharlayan_core::proton::discover_proton;
use sharlayan_core::region::RegionProvider;
use sharlayan_core::storage::IoSchedulePolicy;
use sharlayan_lan_auth::DEFAULT_PAIRING_TIMEOUT;

fn main() {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("inspect") => {
            let ff14_dir = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            run_inspect(&ff14_dir);
        }
        _ => {
            println!("Sharlayan (萨雷安) v{} — Linux Handheld FFXIV Launcher", env!("CARGO_PKG_VERSION"));
            println!("Usage:");
            println!("  sharlayan inspect <path-to-FF14-dir>   Inspect storage policy, local version, and Proton runtime");
        }
    }
}

fn run_inspect(ff14_dir: &PathBuf) {
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let policy = IoSchedulePolicy::for_path(ff14_dir, threads);
    println!("Target Directory : {}", ff14_dir.display());
    println!("Storage Class    : {:?}", policy.storage_kind);
    println!(
        "I/O Policy       : concurrency={}, stream_buf={} MiB, staging={}",
        policy.file_concurrency,
        policy.stream_buffer_bytes / (1024 * 1024),
        policy.staging_dir.display()
    );
    println!(
        "LAN Companion    : on-demand only (timeout={}s, one-time pairing token)",
        DEFAULT_PAIRING_TIMEOUT.as_secs()
    );

    let game_dir = if ff14_dir.join("LocalVersion3.xml").is_file() && ff14_dir.join("ffxiv_dx11.exe").is_file() {
        ff14_dir.clone()
    } else {
        ff14_dir.join("game")
    };

    let provider = CnSdoProvider;
    match provider.read_local_version(&game_dir) {
        Ok(ver) => {
            println!(
                "CN Game Version  : v={} (view={}, ffxivgame.ver={})",
                ver.internal_version,
                ver.display_version,
                ver.engine_version.as_deref().unwrap_or("N/A")
            );
        }
        Err(err) => {
            println!("CN Game Version  : not detected ({err})");
        }
    }

    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        let steam_root = home.join(".local/share/Steam");
        match discover_proton(&steam_root) {
            Some(proton) => {
                println!(
                    "Proton Runtime   : {} via {}",
                    proton.proton_name,
                    proton.runtime_entry.display()
                );
            }
            None => {
                println!("Proton Runtime   : not found under {}", steam_root.display());
            }
        }
    }
}
