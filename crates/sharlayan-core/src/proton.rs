use std::path::{Path, PathBuf};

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
