use std::env;
use std::fs;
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

/// Converts an absolute Linux host path into `C:\...` if it resides inside `<compat_data>/pfx/drive_c`,
/// or falls back to Wine's `Z:\...` drive mapping.
pub fn host_to_prefix_win_path(compat_data_path: &Path, host_path: &Path) -> String {
    let abs_compat = fs::canonicalize(compat_data_path).unwrap_or_else(|_| compat_data_path.to_path_buf());
    let abs_target = fs::canonicalize(host_path).unwrap_or_else(|_| host_path.to_path_buf());
    let drive_c = abs_compat.join("pfx/drive_c");
    if let Ok(rel) = abs_target.strip_prefix(&drive_c) {
        let rel_win = rel.to_string_lossy().replace('/', "\\");
        return format!("C:\\{rel_win}");
    }
    host_to_wine_z_path(&abs_target)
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
        // even when sharlayan is invoked from $HOME or another mount point.
        if env::var_os("STEAM_COMPAT_MOUNTS").is_none() {
            let canon = fs::canonicalize(compat_data_path)
                .unwrap_or_else(|_| compat_data_path.to_path_buf());
            if canon.starts_with("/run/media") || canon.starts_with("/var/mnt") {
                if let Some(mount_root) = canon.ancestors().nth(1) {
                    cmd.env("STEAM_COMPAT_MOUNTS", mount_root);
                }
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
