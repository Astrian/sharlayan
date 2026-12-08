use std::collections::HashSet;
use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Discovered Steam Linux Runtime and Proton executable pair on the Linux host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtonInstallation {
    pub steam_root: PathBuf,
    pub runtime_entry: PathBuf,
    pub proton_name: String,
    pub proton_script: PathBuf,
}

const CANDIDATE_PROTON_DIRS: &[&str] = &[
    "Proton 11.0",
    "Proton - Experimental",
    "Proton 10.0",
    "Proton 9.0 (Beta)",
    "Proton 9.0",
];

const CANDIDATE_RUNTIMES: &[&str] = &[
    "SteamLinuxRuntime_4/run",
    "SteamLinuxRuntime_sniper/run",
];

/// Probes default Steam roots on Linux / Bazzite (`$STEAM_COMPAT_CLIENT_INSTALL_PATH`, `~/.local/share/Steam`, Flatpak).
pub fn discover_default_proton() -> Option<ProtonInstallation> {
    discover_proton_with_preference(None)
}

fn candidate_steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(env_root) = env::var_os("STEAM_COMPAT_CLIENT_INSTALL_PATH") {
        roots.push(PathBuf::from(env_root));
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".local/share/Steam"));
        roots.push(home.join(".steam/root"));
        roots.push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }
    roots
}

/// Enumerates all usable Proton & `GE-Proton` (`compatibilitytools.d`) installations on the host.
pub fn discover_all_installed_protons() -> Vec<ProtonInstallation> {
    let mut seen_scripts = std::collections::HashSet::new();
    let mut results = Vec::new();

    for steam_root in candidate_steam_roots() {
        let common = steam_root.join("steamapps").join("common");
        let Some(runtime_entry) = CANDIDATE_RUNTIMES
            .iter()
            .map(|rel| common.join(rel))
            .find(|p| p.is_file())
        else {
            continue;
        };

        // 1. Recommended official Valve Proton order first
        for &name in CANDIDATE_PROTON_DIRS {
            let script = common.join(name).join("proton");
            if script.is_file() {
                let canon = fs::canonicalize(&script).unwrap_or_else(|_| script.clone());
                if seen_scripts.insert(canon) {
                    results.push(ProtonInstallation {
                        steam_root: steam_root.clone(),
                        runtime_entry: runtime_entry.clone(),
                        proton_name: name.to_string(),
                        proton_script: script,
                    });
                }
            }
        }

        // 2. Any other `Proton*` directories inside `steamapps/common`
        if let Ok(rd) = fs::read_dir(&common) {
            let mut extra: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            extra.sort();
            for dir in extra {
                let Some(fname) = dir.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !fname.starts_with("Proton") {
                    continue;
                }
                let script = dir.join("proton");
                if script.is_file() {
                    let canon = fs::canonicalize(&script).unwrap_or_else(|_| script.clone());
                    if seen_scripts.insert(canon) {
                        results.push(ProtonInstallation {
                            steam_root: steam_root.clone(),
                            runtime_entry: runtime_entry.clone(),
                            proton_name: fname.to_string(),
                            proton_script: script,
                        });
                    }
                }
            }
        }

        // 3. Community `compatibilitytools.d` (`GE-Proton*`, `Proton-CachyOS`, etc.)
        let compat_d = steam_root.join("compatibilitytools.d");
        if let Ok(rd) = fs::read_dir(&compat_d) {
            let mut tools: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            tools.sort();
            tools.reverse(); // newest GE-Proton versions first
            for dir in tools {
                let Some(fname) = dir.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let script = dir.join("proton");
                if script.is_file() {
                    let canon = fs::canonicalize(&script).unwrap_or_else(|_| script.clone());
                    if seen_scripts.insert(canon) {
                        results.push(ProtonInstallation {
                            steam_root: steam_root.clone(),
                            runtime_entry: runtime_entry.clone(),
                            proton_name: fname.to_string(),
                            proton_script: script,
                        });
                    }
                }
            }
        }
    }

    results
}

/// Resolves the user's preferred Proton installation by `proton_name`, falling back to automatic selection.
pub fn discover_proton_with_preference(preferred_name: Option<&str>) -> Option<ProtonInstallation> {
    let all = discover_all_installed_protons();
    if let Some(pref) = preferred_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto") && *s != "自动")
    {
        if let Some(matched) = all.iter().find(|p| p.proton_name == pref) {
            return Some(matched.clone());
        }
    }
    all.into_iter().next()
}

/// Probes a Steam installation root (e.g., `~/.local/share/Steam`) for usable Runtime + Proton.
pub fn discover_proton(steam_root: &Path) -> Option<ProtonInstallation> {
    let common = steam_root.join("steamapps").join("common");
    let runtime_entry = CANDIDATE_RUNTIMES
        .iter()
        .map(|rel| common.join(rel))
        .find(|p| p.is_file())?;

    for name in CANDIDATE_PROTON_DIRS {
        let script = common.join(name).join("proton");
        if script.is_file() {
            return Some(ProtonInstallation {
                steam_root: steam_root.to_path_buf(),
                runtime_entry,
                proton_name: (*name).to_string(),
                proton_script: script,
            });
        }
    }
    None
}

/// Default root for Sharlayan's self-managed runtime (`~/.sharlayan`).
pub fn default_sharlayan_home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".sharlayan")
}

/// Default self-managed Proton prefix (`~/.sharlayan/prefix`).
pub fn default_sharlayan_prefix_dir() -> PathBuf {
    default_sharlayan_home_dir().join("prefix")
}

/// Default standalone SDO login component directory (`~/.sharlayan/sdo`).
pub fn default_sharlayan_sdo_dir() -> PathBuf {
    default_sharlayan_home_dir().join("sdo")
}

/// Default managed game binary directory (`~/.sharlayan/game_bin`).
pub fn default_sharlayan_game_bin_dir() -> PathBuf {
    default_sharlayan_home_dir().join("game_bin")
}

/// Assembles `C:\FF14\{game, sdo}` inside `<compat_data>/pfx/drive_c/FF14` using symlinks
/// when `game_root` or `sdo_dir` lives outside `drive_c/FF14` (e.g. `~/.sharlayan/game_bin`,
/// an SD card partition, or an external XIVLauncher CN install).
///
/// Never deletes a real non-symlink directory that already contains files; returns the
/// pure-ASCII `<compat_data>/pfx/drive_c/FF14` root for clean `C:\FF14\game\ffxiv_dx11.exe` launch.
pub fn assemble_prefix_ff14_symlinks(
    compat_data_path: &Path,
    game_root_or_game_dir: &Path,
    fallback_sdo_dir: &Path,
) -> Result<PathBuf, String> {
    let drive_c = if compat_data_path
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n == "pfx")
    {
        compat_data_path.join("drive_c")
    } else {
        compat_data_path.join("pfx/drive_c")
    };
    let ff14_root = drive_c.join("FF14");
    fs::create_dir_all(&ff14_root)
        .map_err(|e| format!("failed creating {}: {e}", ff14_root.display()))?;

    // 1. Resolve actual host `game/` directory
    let actual_game_dir = if game_root_or_game_dir.join("game/ffxiv_dx11.exe").is_file()
        || game_root_or_game_dir.join("game/ffxivgame.ver").is_file()
        || game_root_or_game_dir.join("game").is_dir()
    {
        game_root_or_game_dir.join("game")
    } else {
        game_root_or_game_dir.to_path_buf()
    };
    ensure_dir_symlink_if_needed(&ff14_root.join("game"), &actual_game_dir)?;

    // 2. Resolve actual host `sdo/` directory (prefer sibling `sdo/` if complete, else `~/.sharlayan/sdo`)
    let sibling_sdo = game_root_or_game_dir.join("sdo");
    let actual_sdo_dir = if sibling_sdo
        .join("sdologin/SdoLoginComServer.exe")
        .is_file()
    {
        sibling_sdo
    } else {
        fallback_sdo_dir.to_path_buf()
    };
    if actual_sdo_dir.exists() {
        ensure_dir_symlink_if_needed(&ff14_root.join("sdo"), &actual_sdo_dir)?;
    }

    Ok(ff14_root)
}

fn ensure_dir_symlink_if_needed(link_path: &Path, target_dir: &Path) -> Result<(), String> {
    let target_canon = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    if let Ok(meta) = fs::symlink_metadata(link_path) {
        let existing_canon = fs::canonicalize(link_path).unwrap_or_else(|_| link_path.to_path_buf());
        if existing_canon == target_canon {
            return Ok(());
        }
        if meta.file_type().is_symlink() {
            fs::remove_file(link_path)
                .map_err(|e| format!("failed removing stale symlink {}: {e}", link_path.display()))?;
        } else if meta.is_dir() {
            // Only replace an empty placeholder directory; never delete real game data
            let is_empty = fs::read_dir(link_path)
                .map(|mut rd| rd.next().is_none())
                .unwrap_or(false);
            if is_empty {
                fs::remove_dir(link_path).map_err(|e| {
                    format!("failed removing empty dir {}: {e}", link_path.display())
                })?;
            } else {
                return Ok(());
            }
        }
    }
    symlink(&target_canon, link_path).map_err(|e| {
        format!(
            "failed symlinking {} -> {}: {e}",
            link_path.display(),
            target_canon.display()
        )
    })
}

/// Converts an absolute Linux host path into `C:\...` if it resides inside `<compat_data>/pfx/drive_c`,
/// or falls back to Wine's `Z:\...` drive mapping.
///
/// Checks the **non-canonicalized** path first so symlinks inside `drive_c/FF14/game` pointing to
/// external SD cards or `~/.sharlayan/game_bin` still launch as `C:\FF14\game\ffxiv_dx11.exe`.
pub fn host_to_prefix_win_path(compat_data_path: &Path, host_path: &Path) -> String {
    let raw_drive_c = compat_data_path.join("pfx/drive_c");
    if let Ok(rel) = host_path.strip_prefix(&raw_drive_c) {
        let rel_win = rel.to_string_lossy().replace('/', "\\");
        return format!("C:\\{rel_win}");
    }
    let abs_compat = fs::canonicalize(compat_data_path).unwrap_or_else(|_| compat_data_path.to_path_buf());
    let canon_drive_c = abs_compat.join("pfx/drive_c");
    if let Ok(rel) = host_path.strip_prefix(&canon_drive_c) {
        let rel_win = rel.to_string_lossy().replace('/', "\\");
        return format!("C:\\{rel_win}");
    }
    let abs_target = fs::canonicalize(host_path).unwrap_or_else(|_| host_path.to_path_buf());
    if let Ok(rel) = abs_target.strip_prefix(&canon_drive_c) {
        let rel_win = rel.to_string_lossy().replace('/', "\\");
        return format!("C:\\{rel_win}");
    }
    host_to_wine_z_path(&abs_target)
}

/// Collects colon-separated external mount roots (`/run/media/...`, `/var/mnt/...`, `/mnt/...`, `/media/...`)
/// from all canonicalized paths so `SteamLinuxRuntime_4` (`pressure-vessel`) bind-mounts them cleanly.
pub fn collect_external_compat_mounts(paths: &[&Path]) -> Option<String> {
    let mut seen = HashSet::new();
    let mut mounts = Vec::new();
    for path in paths {
        let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(root) = external_mount_root_for(&canon) {
            if seen.insert(root.clone()) {
                mounts.push(root);
            }
        }
    }
    if mounts.is_empty() {
        None
    } else {
        Some(mounts.join(":"))
    }
}

fn external_mount_root_for(canon: &Path) -> Option<String> {
    let comps: Vec<String> = canon
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    // comps[0] == "/"
    if comps.len() >= 4 && comps[1] == "run" && comps[2] == "media" {
        if comps.len() >= 5 {
            // `/run/media/<user>/<volume>`
            return Some(format!("/run/media/{}/{}", comps[3], comps[4]));
        }
        return Some(format!("/run/media/{}", comps[3]));
    }
    if comps.len() >= 4 && comps[1] == "var" && comps[2] == "mnt" {
        return Some(format!("/var/mnt/{}", comps[3]));
    }
    if comps.len() >= 3 && (comps[1] == "mnt" || comps[1] == "media") {
        return Some(format!("/{}/{}", comps[1], comps[2]));
    }
    None
}

/// Converts an absolute Linux host path into Wine's `Z:\...` drive path.
pub fn host_to_wine_z_path(host_path: &Path) -> String {
    let abs = fs::canonicalize(host_path).unwrap_or_else(|_| host_path.to_path_buf());
    let raw = abs.to_string_lossy();
    let replaced = raw.replace('/', "\\");
    format!("Z:{replaced}")
}

impl ProtonInstallation {
    /// Constructs a `Command` executing `<runtime> -- <proton> run <win_exe> [args...]`
    /// inside `compat_data_path`, preserving Steam's game tracking environment variables.
    pub fn command_in_prefix<S: AsRef<str>>(
        &self,
        compat_data_path: &Path,
        win_exe: &str,
        args: &[S],
    ) -> Command {
        self.command_in_prefix_with_mounts(compat_data_path, &[], win_exe, args)
    }

    /// Like [`Self::command_in_prefix`], additionally propagating external mount points discovered
    /// by canonicalizing `extra_mount_paths` (e.g. symlinked `game_bin` on an SD card) into
    /// `STEAM_COMPAT_MOUNTS` for `SteamLinuxRuntime_4` (`pressure-vessel`).
    pub fn command_in_prefix_with_mounts<S: AsRef<str>>(
        &self,
        compat_data_path: &Path,
        extra_mount_paths: &[&Path],
        win_exe: &str,
        args: &[S],
    ) -> Command {
        let mut cmd = Command::new(&self.runtime_entry);
        cmd.arg("--")
            .arg(&self.proton_script)
            .arg("run")
            .arg(win_exe);
        for a in args {
            cmd.arg(a.as_ref());
        }

        cmd.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &self.steam_root);
        cmd.env("STEAM_COMPAT_DATA_PATH", compat_data_path);

        // Ensure SteamLinuxRuntime_4 (pressure-vessel) bind-mounts external /run/media SD cards
        // or secondary partitions referenced by either `compat_data_path` or symlinked `game_bin`.
        if env::var_os("STEAM_COMPAT_MOUNTS").is_none() {
            let mut probe_paths: Vec<&Path> = Vec::with_capacity(1 + extra_mount_paths.len());
            probe_paths.push(compat_data_path);
            probe_paths.extend_from_slice(extra_mount_paths);
            if let Some(mounts_str) = collect_external_compat_mounts(&probe_paths) {
                cmd.env("STEAM_COMPAT_MOUNTS", mounts_str);
            }
        }

        // If invoked from an SSH session missing display / Xauthority env vars, fill any missing
        // graphical session variables (KDE Wayland / gamescope) automatically.
        if env::var_os("DISPLAY").is_none()
            || env::var_os("WAYLAND_DISPLAY").is_none()
            || env::var_os("XAUTHORITY").is_none()
        {
            for (k, v) in discover_active_graphical_env() {
                if env::var_os(&k).is_none() {
                    cmd.env(k, v);
                }
            }
        }

        if env::var_os("SteamAppId").is_none() {
            cmd.env("SteamAppId", "0");
        }
        if env::var_os("SteamGameId").is_none() {
            cmd.env("SteamGameId", "sharlayan-ff14");
        }

        // Respect explicit FONTCONFIG_FILE or task-local fonts.conf if present;
        // otherwise keep the host/Proton default font configuration untouched.
        if env::var_os("FONTCONFIG_FILE").is_none() {
            let sibling_fc = compat_data_path.join("fonts.conf");
            let parent_fc = compat_data_path
                .parent()
                .map(|p| p.join("fonts.conf"));
            if sibling_fc.is_file() {
                cmd.env("FONTCONFIG_FILE", sibling_fc);
            } else if let Some(pfc) = parent_fc.filter(|p| p.is_file()) {
                cmd.env("FONTCONFIG_FILE", pfc);
            }
        }

        cmd
    }
}

fn discover_active_graphical_env() -> Vec<(String, String)> {
    const DISPLAY_KEYS: &[&str] = &[
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ];
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut best_pairs: Vec<(String, String)> = Vec::new();
    let mut best_score = 0usize;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if !s.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let comm_path = entry.path().join("comm");
        let Ok(comm) = fs::read_to_string(comm_path) else {
            continue;
        };
        let comm = comm.trim();
        if !matches!(comm, "plasmashell" | "steam" | "gamescope" | "kwin_wayland") {
            continue;
        }
        let Ok(raw_env) = fs::read(entry.path().join("environ")) else {
            continue;
        };
        let mut pairs = Vec::new();
        for item in raw_env.split(|&b| b == 0) {
            let Ok(kv) = std::str::from_utf8(item) else {
                continue;
            };
            if let Some((k, v)) = kv.split_once('=') {
                if DISPLAY_KEYS.contains(&k) && !v.is_empty() {
                    pairs.push((k.to_string(), v.to_string()));
                }
            }
        }
        let has_display = pairs.iter().any(|(k, _)| k == "DISPLAY");
        let has_xauth = pairs.iter().any(|(k, _)| k == "XAUTHORITY");
        let has_wayland = pairs.iter().any(|(k, _)| k == "WAYLAND_DISPLAY");
        let score = (has_display as usize) * 4 + (has_xauth as usize) * 4 + (has_wayland as usize) * 2;
        if score > best_score {
            best_score = score;
            best_pairs = pairs;
        }
    }

    // Fallback: if XAUTHORITY was not in process env, check XDG_RUNTIME_DIR/xauth_*
    if !best_pairs.iter().any(|(k, _)| k == "XAUTHORITY") {
        if let Some((_, xdg)) = best_pairs.iter().find(|(k, _)| k == "XDG_RUNTIME_DIR").cloned() {
            if let Ok(rd) = fs::read_dir(&xdg) {
                for f in rd.flatten() {
                    if f.file_name().to_string_lossy().starts_with("xauth_") {
                        best_pairs.push(("XAUTHORITY".to_string(), f.path().to_string_lossy().to_string()));
                        break;
                    }
                }
            }
        }
    }

    best_pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_c_drive_path_through_external_game_bin_symlink_and_collects_mounts() {
        let tmp = env::temp_dir().join(format!("sharlayan-proton-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let compat = tmp.join("prefix");
        let ext_game = tmp.join("external_sdcard/game");
        let ext_sdo = tmp.join("sdo");
        fs::create_dir_all(&ext_game).unwrap();
        fs::create_dir_all(ext_sdo.join("sdologin")).unwrap();
        fs::write(ext_game.join("ffxiv_dx11.exe"), b"MZ").unwrap();
        fs::write(ext_sdo.join("sdologin/SdoLoginComServer.exe"), b"MZ").unwrap();

        let ff14_root = assemble_prefix_ff14_symlinks(&compat, &ext_game, &ext_sdo).unwrap();
        let exe_in_prefix = ff14_root.join("game/ffxiv_dx11.exe");
        assert!(exe_in_prefix.is_file());
        assert_eq!(
            host_to_prefix_win_path(&compat, &exe_in_prefix),
            r"C:\FF14\game\ffxiv_dx11.exe"
        );

        let mounts = collect_external_compat_mounts(&[
            Path::new("/home/Astrian/.sharlayan/prefix"),
            Path::new("/run/media/Astrian/sdcard-uuid/.sharlayan/game_bin"),
            Path::new("/var/mnt/ssd2/ff14"),
        ])
        .expect("should extract external mount roots");
        assert!(mounts.contains("/run/media/Astrian/sdcard-uuid"));
        assert!(mounts.contains("/var/mnt/ssd2"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
