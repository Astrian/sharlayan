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
    if let Ok(sym_meta) = fs::symlink_metadata(&host_compat_dir) {
        if sym_meta.file_type().is_symlink() {
            return Err(format!(
                "refusing symlinked FF14Compat directory at {}",
                host_compat_dir.display()
            ));
        }
    }
    fs::create_dir_all(&host_compat_dir)
        .map_err(|e| format!("failed to create {}: {e}", host_compat_dir.display()))?;
    fs::set_permissions(&host_compat_dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("failed setting 0700 on {}: {e}", host_compat_dir.display()))?;
    sweep_orphan_compat_artifacts(&host_compat_dir);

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
    pub handoff_confirmed: bool,
    pub game_exit_code: Option<i32>,
}

pub fn is_handoff_confirmed_status(status: &str) -> bool {
    let trimmed = status.trim();
    trimmed == "terminated" || trimmed.starts_with("delivered")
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
    // Idle timeout is counted from the bridge's `ready` status; keep it at the documented
    // 60s so credential residency cannot double (`docs/PROTOCOL_CN_V3.md` §4.1).
    // `compat/SdoComBridge.cs` defaults to the same value.
    let bridge_args = [
        "--handoff",
        win_handoff.as_str(),
        "--tlb",
        r"C:\FF14Compat\SdoLoginComServer.tlb",
        "--status",
        win_status.as_str(),
        "--timeout-sec",
        "60",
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
            shred_and_remove_file(&host_handoff);
            format!("failed to spawn SdoComBridge.exe: {e}")
        })?;

    // Wait for SdoComBridge to register CoRegisterClassObject and delete handoff file
    // (allow 90s for cold SteamLinuxRuntime pressure-vessel + Proton wineserver spin-up on MicroSD).
    wait_for_bridge_readiness(
        &mut bridge_child,
        &host_handoff,
        &host_status,
        Duration::from_secs(90),
        Duration::from_millis(100),
    )?;

    // SdoComBridge shreds and unlinks the handoff file before reporting `ready`;
    // enforce a host-side cleanup pass as defense-in-depth.
    shred_and_remove_file(&host_handoff);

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
        let _ = bridge_child.wait();
        shred_and_remove_file(&host_handoff);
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
            if is_handoff_confirmed_status(trimmed) {
                break;
            }
            if trimmed.starts_with("error") {
                let _ = fs::remove_file(&host_status);
                let _ = bridge_child.kill();
                let _ = bridge_child.wait();
                let _ = game_child.kill();
                let _ = game_child.wait();
                return Err(format!("SdoComBridge failed during COM handoff: {trimmed}"));
            }
        }
        if let Ok(Some(_)) = bridge_child.try_wait() {
            if let Ok(st) = fs::read_to_string(&host_status) {
                let trimmed = st.trim();
                if !trimmed.is_empty() {
                    bridge_final_status = trimmed.to_string();
                }
            }
            if bridge_final_status.starts_with("error") {
                let _ = fs::remove_file(&host_status);
                let _ = game_child.kill();
                let _ = game_child.wait();
                return Err(format!(
                    "SdoComBridge exited with error during COM handoff: {bridge_final_status}"
                ));
            }
            break;
        }
        if let Ok(Some(game_exit)) = game_child.try_wait() {
            if let Ok(st) = fs::read_to_string(&host_status) {
                let trimmed = st.trim();
                if !trimmed.is_empty() {
                    bridge_final_status = trimmed.to_string();
                }
            }
            if is_handoff_confirmed_status(&bridge_final_status) {
                let _ = bridge_child.wait();
                let _ = fs::remove_file(&host_status);
                return Ok(LaunchOutcome {
                    handoff_confirmed: true,
                    bridge_final_status,
                    game_exit_code: if wait_for_game_exit {
                        game_exit.code()
                    } else {
                        None
                    },
                });
            }
            let _ = fs::remove_file(&host_status);
            let _ = bridge_child.kill();
            let _ = bridge_child.wait();
            return Err(format!(
                "ffxiv_dx11.exe exited before completing COM authentication ({game_exit}, bridge={bridge_final_status})"
            ));
        }
        thread::sleep(Duration::from_millis(200));
    }

    let handoff_confirmed = is_handoff_confirmed_status(&bridge_final_status);
    let game_exit_code = if wait_for_game_exit {
        let status = game_child
            .wait()
            .map_err(|e| format!("failed waiting for ffxiv_dx11.exe: {e}"))?;
        let _ = bridge_child.wait();
        if let Ok(st) = fs::read_to_string(&host_status) {
            let trimmed = st.trim();
            if !trimmed.is_empty() {
                bridge_final_status = trimmed.to_string();
            }
        }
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
    let handoff_confirmed = handoff_confirmed || is_handoff_confirmed_status(&bridge_final_status);

    Ok(LaunchOutcome {
        bridge_final_status,
        handoff_confirmed,
        game_exit_code,
    })
}

fn resolve_pfx_drive_c(compat_data_path: &Path) -> PathBuf {
    if compat_data_path.ends_with("drive_c") {
        return compat_data_path.to_path_buf();
    }
    if compat_data_path.ends_with("pfx") {
        return compat_data_path.join("drive_c");
    }
    let nested = compat_data_path.join("pfx/drive_c");
    if nested.is_dir() || !compat_data_path.join("drive_c").is_dir() {
        nested
    } else {
        compat_data_path.join("drive_c")
    }
}

fn shred_and_remove_file(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_file() {
            let len = meta.len().min(65_536) as usize;
            if len > 0 {
                if let Ok(mut f) = OpenOptions::new().write(true).open(path) {
                    let zeros = vec![0u8; len];
                    let _ = f.write_all(&zeros);
                    let _ = f.sync_all();
                }
            }
        }
    }
    let _ = fs::remove_file(path);
}

fn sweep_orphan_compat_artifacts(compat_dir: &Path) {
    let Ok(entries) = fs::read_dir(compat_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("handoff-") && name.ends_with(".dat") {
            shred_and_remove_file(&path);
        } else if name.starts_with("bridge-status-") && name.ends_with(".txt") {
            let _ = fs::remove_file(&path);
        }
    }
}

fn is_valid_pe_executable(path: &Path) -> bool {
    use std::io::Read as _;

    // Mirrors the `qa.yml` deep assertion for the companion bridge: i386 (`0x014C`) PE32
    // (`0x010B`) with a non-empty .NET CLR runtime directory. A bare `MZ` prefix proves nothing
    // about a loadable assembly, so refuse anything that does not match the csc.exe output shape.
    const CLR_DIR_INDEX: usize = 14;
    const PE32_OPT_HEADER_MAGIC: u16 = 0x010B;
    const I386_MACHINE: u16 = 0x014C;
    const CLR_HEADER_MIN_SIZE: u32 = 0x48;

    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 512 {
        return false;
    };
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 4096];
    let Ok(read_len) = f.read(&mut header) else {
        return false;
    };
    let header = &header[..read_len];
    if header.len() < 0x40 {
        return false;
    }
    let le_u16 = |off: usize| -> Option<u16> {
        header
            .get(off..off + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let le_u32 = |off: usize| -> Option<u32> {
        header
            .get(off..off + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };

    if !header.starts_with(b"MZ") {
        return false;
    }
    let Some(pe_off) = le_u32(0x3C).map(|v| v as usize) else {
        return false;
    };
    if pe_off > header.len().saturating_sub(4) {
        return false;
    }
    if &header[pe_off..pe_off + 4] != b"PE\0\0" {
        return false;
    }
    let Some(opt) = pe_off.checked_add(24) else {
        return false;
    };
    let Some(clr_dir) = opt.checked_add(96 + CLR_DIR_INDEX * 8) else {
        return false;
    };
    if clr_dir > header.len().saturating_sub(8) {
        return false;
    }
    let Some(machine) = le_u16(pe_off + 4) else {
        return false;
    };
    let Some(opt_magic) = le_u16(opt) else {
        return false;
    };
    let Some(clr_rva) = le_u32(clr_dir) else {
        return false;
    };
    let Some(clr_size) = le_u32(clr_dir + 4) else {
        return false;
    };

    machine == I386_MACHINE
        && opt_magic == PE32_OPT_HEADER_MAGIC
        && clr_rva > 0
        && clr_size >= CLR_HEADER_MIN_SIZE
}

fn write_ephemeral_handoff_file(path: &Path, ticket: &SensitiveTicket) -> Result<(), String> {
    let tok = ticket.ticket().trim();
    let snda = ticket.snda_id().trim();
    if tok.is_empty()
        || snda.is_empty()
        || tok.contains(['\r', '\n', '\0'])
        || snda.contains(['\r', '\n', '\0'])
    {
        return Err("invalid credential characters for ephemeral COM handoff".to_string());
    }
    let mut payload = format!("{tok}\n{snda}\n");
    let mut created = false;
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("failed creating handoff file: {e}"))?;
        created = true;
        f.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("failed enforcing 0600 on handoff file: {e}"))?;
        f.write_all(payload.as_bytes())
            .map_err(|e| format!("failed writing handoff file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("failed syncing handoff file: {e}"))
    })();
    payload.zeroize();
    if res.is_err() && created {
        shred_and_remove_file(path);
    }
    res
}

fn wait_for_bridge_readiness(
    bridge_child: &mut std::process::Child,
    host_handoff: &Path,
    host_status: &Path,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<(), String> {
    let ready_deadline = Instant::now() + timeout;
    while Instant::now() < ready_deadline {
        if let Ok(st) = fs::read_to_string(host_status) {
            let st_trim = st.trim();
            if st_trim == "ready" {
                return Ok(());
            }
            if st_trim.starts_with("error") {
                shred_and_remove_file(host_handoff);
                let _ = fs::remove_file(host_status);
                let _ = bridge_child.kill();
                let _ = bridge_child.wait();
                return Err(format!("SdoComBridge failed during initialization: {st_trim}"));
            }
        }
        if let Ok(Some(exit)) = bridge_child.try_wait() {
            let st = fs::read_to_string(host_status).unwrap_or_default();
            shred_and_remove_file(host_handoff);
            let _ = fs::remove_file(host_status);
            return Err(format!(
                "SdoComBridge exited prematurely ({exit}): {}",
                st.trim()
            ));
        }
        thread::sleep(poll_interval);
    }

    let _ = bridge_child.kill();
    let _ = bridge_child.wait();
    shred_and_remove_file(host_handoff);
    let _ = fs::remove_file(host_status);
    Err("timed out waiting for SdoComBridge COM server readiness".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn compat_helpers_enforce_handoff_sanitization_orphan_sweep_and_pfx_paths() {
        assert_eq!(
            resolve_pfx_drive_c(Path::new("/tmp/compat/pfx/drive_c")),
            PathBuf::from("/tmp/compat/pfx/drive_c")
        );
        assert_eq!(
            resolve_pfx_drive_c(Path::new("/tmp/compat/pfx")),
            PathBuf::from("/tmp/compat/pfx/drive_c")
        );
        assert!(is_handoff_confirmed_status("terminated"));
        assert!(is_handoff_confirmed_status("delivered ticket_len=32 snda_len=10"));
        assert!(!is_handoff_confirmed_status("ready"));
        assert!(!is_handoff_confirmed_status("initialized app=100001900 area=1"));

        let base = std::env::temp_dir().join(format!(
            "sharlayan-com-bridge-unit-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let bad_ticket = SensitiveTicket::new(
            "ST-BAD\nINJECTED".to_string(),
            "10001".to_string(),
            "1".to_string(),
            "138****0000".to_string(),
        );
        let handoff_path = base.join("handoff-bad.dat");
        assert!(write_ephemeral_handoff_file(&handoff_path, &bad_ticket).is_err());
        assert!(!handoff_path.exists());

        let orphan_handoff = base.join("handoff-deadbeef01020304.dat");
        let orphan_status = base.join("bridge-status-deadbeef01020304.txt");
        let keep_tlb = base.join("SdoLoginComServer.tlb");
        fs::write(&orphan_handoff, b"ST-ORPHAN\n12345\n").unwrap();
        fs::write(&orphan_status, b"ready\n").unwrap();
        fs::write(&keep_tlb, b"MSFT").unwrap();

        sweep_orphan_compat_artifacts(&base);
        assert!(!orphan_handoff.exists());
        assert!(!orphan_status.exists());
        assert!(keep_tlb.exists());

        // Readiness timeout & error status paths MUST kill+reap child and shred+unlink handoff file!
        let hang_handoff = base.join("handoff-timeout.dat");
        let hang_status = base.join("bridge-status-timeout.txt");
        let valid_ticket = SensitiveTicket::new(
            "ST-TIMEOUT-SECRET".to_string(),
            "99999".to_string(),
            "8".to_string(),
            "138****0000".to_string(),
        );
        write_ephemeral_handoff_file(&hang_handoff, &valid_ticket).unwrap();
        fs::write(&hang_status, b"initializing\n").unwrap();
        let mut sleep_child = Command::new("sleep")
            .arg("10")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let timeout_err = wait_for_bridge_readiness(
            &mut sleep_child,
            &hang_handoff,
            &hang_status,
            Duration::from_millis(60),
            Duration::from_millis(10),
        )
        .expect_err("hung bridge must time out");
        assert!(timeout_err.contains("timed out waiting for SdoComBridge"));
        assert!(!hang_handoff.exists(), "handoff secret must be shredded & unlinked on timeout");
        assert!(!hang_status.exists());
        assert!(sleep_child.try_wait().unwrap().is_some(), "timed-out bridge child must be reaped");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pe_validation_requires_i386_pe32_with_clr_directory_not_just_mz_prefix() {
        let base =
            std::env::temp_dir().join(format!("sharlayan-pe-validate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let write = |name: &str, bytes: &[u8]| -> PathBuf {
            let path = base.join(name);
            fs::write(&path, bytes).unwrap();
            path
        };

        // Minimal synthetic csc.exe output: `MZ` + PE32/i386 + a `0x48`-byte CLR directory.
        let mut valid = vec![0u8; 1024];
        valid[0..2].copy_from_slice(b"MZ");
        valid[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        let nt = 0x80usize;
        valid[nt..nt + 4].copy_from_slice(b"PE\0\0");
        valid[nt + 4..nt + 6].copy_from_slice(&0x014Cu16.to_le_bytes());
        let opt = nt + 24;
        valid[opt..opt + 2].copy_from_slice(&0x010Bu16.to_le_bytes());
        let clr = opt + 96 + 14 * 8;
        valid[clr..clr + 4].copy_from_slice(&0x2000u32.to_le_bytes());
        valid[clr + 4..clr + 8].copy_from_slice(&0x48u32.to_le_bytes());
        assert!(
            is_valid_pe_executable(&write("valid.exe", &valid)),
            "i386 PE32 CLR assembly must pass"
        );

        let mut mz_only = vec![0u8; 1024];
        mz_only[0..2].copy_from_slice(b"MZ");
        assert!(
            !is_valid_pe_executable(&write("mz-only.exe", &mz_only)),
            "bare MZ prefix must be rejected"
        );

        let mut wrong_machine = valid.clone();
        wrong_machine[nt + 4..nt + 6].copy_from_slice(&0x8664u16.to_le_bytes());
        assert!(
            !is_valid_pe_executable(&write("amd64.exe", &wrong_machine)),
            "non-i386 image must be rejected"
        );

        let mut wrong_magic = valid.clone();
        wrong_magic[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes());
        assert!(
            !is_valid_pe_executable(&write("pe32plus.exe", &wrong_magic)),
            "PE32+ optional header must be rejected"
        );

        let mut no_clr = valid.clone();
        no_clr[clr..clr + 8].fill(0);
        assert!(
            !is_valid_pe_executable(&write("no-clr.exe", &no_clr)),
            "missing CLR runtime directory must be rejected"
        );

        let _ = fs::remove_dir_all(&base);
    }
}
