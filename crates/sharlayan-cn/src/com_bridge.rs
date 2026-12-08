//! Proton prefix COM handoff orchestrator and game process launcher for CN SDO V3.
//!
//! Coordinates:
//! 1. Read-only generation of `C:\FF14Compat\SdoLoginComServer.tlb`
//! 2. On-demand compilation of `C:\FF14Compat\SdoComBridge.exe` via Wine Mono `csc.exe`
//! 3. Ephemeral `0600` credential handoff file creation + `SdoComBridge.exe` startup
//! 4. Clean `ffxiv_dx11.exe` launch and lifecycle tracking without modifying official files

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use rand::RngCore;
use sharlayan_core::proton::{host_to_prefix_win_path, ProtonInstallation};
use sharlayan_core::region::{DataCenterRoute, SensitiveTicket};
use zeroize::Zeroize;

use crate::typelib::generate_compat_typelib;

const EMBEDDED_SDO_COM_BRIDGE_CS: &str = include_str!("../../../compat/SdoComBridge.cs");

#[derive(Debug, Clone)]
pub struct PreparedPrefixCompat {
    pub host_compat_dir: PathBuf,
    pub tlb_path: PathBuf,
    pub bridge_exe_path: PathBuf,
}

/// Ensures `C:\FF14Compat\SdoLoginComServer.tlb` and `C:\FF14Compat\SdoComBridge.exe`
/// are ready inside `compat_data_path/pfx/drive_c/FF14Compat`.
pub fn prepare_prefix_compat(
    proton: &ProtonInstallation,
    compat_data_path: &Path,
    ff14_root: &Path,
) -> Result<PreparedPrefixCompat, String> {
    let pfx_drive_c = resolve_pfx_drive_c(compat_data_path);
    let host_compat_dir = pfx_drive_c.join("FF14Compat");
    fs::create_dir_all(&host_compat_dir)
        .map_err(|e| format!("failed to create {}: {e}", host_compat_dir.display()))?;

    let com_server_exe = ff14_root.join("sdo/sdologin/SdoLoginComServer.exe");
    if !com_server_exe.is_file() {
        return Err(format!(
            "missing official SdoLoginComServer.exe at {}",
            com_server_exe.display()
        ));
    }

    let tlb_path = generate_compat_typelib(&com_server_exe, &host_compat_dir)?;

    let cs_path = host_compat_dir.join("SdoComBridge.cs");
    let exe_path = host_compat_dir.join("SdoComBridge.exe");

    let needs_compile = match fs::read_to_string(&cs_path) {
        Ok(existing_cs) => {
            existing_cs != EMBEDDED_SDO_COM_BRIDGE_CS || !is_valid_pe_executable(&exe_path)
        }
        Err(_) => true,
    };

    if needs_compile {
        let _ = fs::remove_file(&exe_path);
        fs::write(&cs_path, EMBEDDED_SDO_COM_BRIDGE_CS)
            .map_err(|e| format!("failed writing {}: {e}", cs_path.display()))?;

        let csc_args = [
            "-nologo",
            "-target:winexe",
            "-platform:x86",
            r"-out:C:\FF14Compat\SdoComBridge.exe",
            r"C:\FF14Compat\SdoComBridge.cs",
        ];
        let status = proton
            .command_in_prefix(
                compat_data_path,
                r"C:\windows\Microsoft.NET\Framework\v4.0.30319\csc.exe",
                &csc_args,
            )
            .current_dir(&host_compat_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| {
                let _ = fs::remove_file(&exe_path);
                format!("failed to execute Wine Mono csc.exe via Proton: {e}")
            })?;

        if !status.success() || !is_valid_pe_executable(&exe_path) {
            let _ = fs::remove_file(&exe_path);
            return Err(format!(
                "SdoComBridge.cs compilation failed (status={status})"
            ));
        }
    }

    Ok(PreparedPrefixCompat {
        host_compat_dir,
        tlb_path,
        bridge_exe_path: exe_path,
    })
}

/// Outcome of launching `ffxiv_dx11.exe` with the ephemeral COM bridge.
#[derive(Debug, Clone)]
pub struct LaunchOutcome {
    pub bridge_final_status: String,
    pub game_exit_code: Option<i32>,
}

/// Starts `SdoComBridge.exe` with an ephemeral `0600` credential file, waits for COM readiness,
/// launches `game\ffxiv_dx11.exe` inside the same Proton prefix, confirms COM credential delivery,
/// and optionally waits for the game process to exit (for Steam Gaming Mode lifetime tracking).
pub fn launch_cn_game(
    proton: &ProtonInstallation,
    compat_data_path: &Path,
    ff14_root: &Path,
    route: &DataCenterRoute,
    ticket: &SensitiveTicket,
    wait_for_game_exit: bool,
) -> Result<LaunchOutcome, String> {
    let game_dir = ff14_root.join("game");
    let game_exe_host = game_dir.join("ffxiv_dx11.exe");
    if !game_exe_host.is_file() {
        return Err(format!(
            "missing ffxiv_dx11.exe at {}",
            game_exe_host.display()
        ));
    }

    let prepared = prepare_prefix_compat(proton, compat_data_path, ff14_root)?;

    let mut nonce_bytes = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = nonce_bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    let handoff_filename = format!("handoff-{nonce}.dat");
    let status_filename = format!("bridge-status-{nonce}.txt");
    let host_handoff = prepared.host_compat_dir.join(&handoff_filename);
    let host_status = prepared.host_compat_dir.join(&status_filename);

    write_ephemeral_handoff_file(&host_handoff, ticket)?;

    let win_handoff = format!(r"C:\FF14Compat\{handoff_filename}");
    let win_status = format!(r"C:\FF14Compat\{status_filename}");
    let bridge_args = [
        "--handoff",
        win_handoff.as_str(),
        "--tlb",
        r"C:\FF14Compat\SdoLoginComServer.tlb",
        "--status",
        win_status.as_str(),
        "--timeout-sec",
        "120",
    ];

    let mut bridge_child = proton
        .command_in_prefix(
            compat_data_path,
            r"C:\FF14Compat\SdoComBridge.exe",
            &bridge_args,
        )
        .current_dir(&prepared.host_compat_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            let _ = fs::remove_file(&host_handoff);
            format!("failed to spawn SdoComBridge.exe: {e}")
        })?;

    // Wait for SdoComBridge to register CoRegisterClassObject and delete handoff file
    // (allow 90s for cold SteamLinuxRuntime pressure-vessel + Proton wineserver spin-up on MicroSD).
    let ready_deadline = Instant::now() + Duration::from_secs(90);
    let mut is_ready = false;
    while Instant::now() < ready_deadline {
        if let Ok(st) = fs::read_to_string(&host_status) {
            let st_trim = st.trim();
            if st_trim == "ready" {
                is_ready = true;
                break;
            }
            if st_trim.starts_with("error") {
                let _ = fs::remove_file(&host_handoff);
                let _ = fs::remove_file(&host_status);
                let _ = bridge_child.wait();
                return Err(format!("SdoComBridge failed during initialization: {st_trim}"));
            }
        }
        if let Ok(Some(exit)) = bridge_child.try_wait() {
            let st = fs::read_to_string(&host_status).unwrap_or_default();
            let _ = fs::remove_file(&host_handoff);
            let _ = fs::remove_file(&host_status);
            return Err(format!(
                "SdoComBridge exited prematurely ({exit}): {}",
                st.trim()
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }

    if !is_ready {
        let _ = bridge_child.kill();
        let _ = fs::remove_file(&host_handoff);
        let _ = fs::remove_file(&host_status);
        return Err("timed out waiting for SdoComBridge COM server readiness".to_string());
    }

    // Launch ffxiv_dx11.exe inside the same Proton prefix using its clean C:\FF14\game\... path
    // while propagating any external SD card / partition mounts referenced by symlinks!
    let game_args = route.to_command_line_args();
    let win_game_exe = host_to_prefix_win_path(compat_data_path, &game_exe_host);
    let sdo_dir = ff14_root.join("sdo");
    let mut game_cmd = proton.command_in_prefix_with_mounts(
        compat_data_path,
        &[&game_dir, &sdo_dir],
        &win_game_exe,
        &game_args,
    );
    game_cmd
        .current_dir(&game_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if !wait_for_game_exit {
        game_cmd.process_group(0);
    }

    let mut game_child = game_cmd.spawn().map_err(|e| {
        let _ = bridge_child.kill();
        let _ = fs::remove_file(&host_status);
        format!("failed to launch ffxiv_dx11.exe: {e}")
    })?;

    // Monitor COM handoff completion (delivered / terminated) while ffxiv_dx11.exe initializes.
    let handoff_deadline = Instant::now() + Duration::from_secs(60);
    let mut bridge_final_status = "ready".to_string();
    while Instant::now() < handoff_deadline {
        if let Ok(st) = fs::read_to_string(&host_status) {
            let trimmed = st.trim();
            if !trimmed.is_empty() {
                bridge_final_status = trimmed.to_string();
            }
            if trimmed == "terminated" || trimmed.starts_with("delivered") {
                break;
            }
        }
        if let Ok(Some(_)) = bridge_child.try_wait() {
            if let Ok(st) = fs::read_to_string(&host_status) {
                let trimmed = st.trim();
                if !trimmed.is_empty() {
                    bridge_final_status = trimmed.to_string();
                }
            }
            break;
        }
        if let Ok(Some(game_exit)) = game_child.try_wait() {
            let _ = fs::remove_file(&host_status);
            let _ = bridge_child.kill();
            return Err(format!(
                "ffxiv_dx11.exe exited before completing COM authentication ({game_exit}, bridge={bridge_final_status})"
            ));
        }
        thread::sleep(Duration::from_millis(200));
    }

    let game_exit_code = if wait_for_game_exit {
        let status = game_child
            .wait()
            .map_err(|e| format!("failed waiting for ffxiv_dx11.exe: {e}"))?;
        let _ = bridge_child.wait();
        let _ = fs::remove_file(&host_status);
        status.code()
    } else {
        // Reap bridge in a detached thread once it finishes flushing RPC (~0.5s after SDOLTerminal).
        thread::spawn(move || {
            let _ = bridge_child.wait();
            let _ = fs::remove_file(&host_status);
        });
        None
    };

    Ok(LaunchOutcome {
        bridge_final_status,
        game_exit_code,
    })
}

fn resolve_pfx_drive_c(compat_data_path: &Path) -> PathBuf {
    let nested = compat_data_path.join("pfx/drive_c");
    if nested.is_dir() || !compat_data_path.join("drive_c").is_dir() {
        nested
    } else {
        compat_data_path.join("drive_c")
    }
}

fn is_valid_pe_executable(path: &Path) -> bool {
    use std::io::Read as _;
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 512 {
        return false;
    }
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut mz = [0u8; 2];
    f.read_exact(&mut mz).is_ok() && &mz == b"MZ"
}

fn write_ephemeral_handoff_file(path: &Path, ticket: &SensitiveTicket) -> Result<(), String> {
    let mut payload = format!("{}\n{}\n", ticket.ticket(), ticket.snda_id());
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("failed creating handoff file: {e}"))?;
        let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        f.write_all(payload.as_bytes())
            .map_err(|e| format!("failed writing handoff file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("failed syncing handoff file: {e}"))
    })();
    payload.zeroize();
    res
}
