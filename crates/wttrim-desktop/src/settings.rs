//! Per-user settings, stored outside any repository.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Repositories, or parent folders searched for repositories.
    pub locations: Vec<PathBuf>,
    /// Paths skipped during discovery (a repository or a whole folder).
    pub excluded: Vec<PathBuf>,
    /// Folder levels searched below each location.
    pub depth: usize,
    /// Read Docker containers every 10 s.
    pub docker: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            locations: Vec::new(),
            excluded: Vec::new(),
            depth: 3,
            docker: true,
        }
    }
}

pub const MAX_DEPTH: usize = 6;

fn path() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let dir = home().map(|h| h.join("Library/Application Support/worktreeTrim"));
    #[cfg(target_os = "windows")]
    let dir = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("worktreeTrim"));
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".config")))
        .map(|c| c.join("worktreetrim"));
    dir.map(|d| d.join("settings.json"))
}

impl Settings {
    /// Missing or unreadable settings fall back to defaults; the error is reported.
    pub fn load() -> (Self, Option<String>) {
        let Some(path) = path() else {
            return (Self::default(), None);
        };
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Self>(&bytes) {
                Ok(mut s) => {
                    s.depth = s.depth.clamp(1, MAX_DEPTH);
                    (s, None)
                }
                Err(e) => (
                    Self::default(),
                    Some(format!("Settings file ignored ({}): {e}", path.display())),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Self::default(), None),
            Err(e) => (Self::default(), Some(format!("Settings unreadable: {e}"))),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let path = path().ok_or_else(|| io::Error::other("no home directory"))?;
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("no settings directory"))?;
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)
    }

    pub fn repositories(&self) -> Vec<PathBuf> {
        wttrim_core::discover_repositories(&self.locations, self.depth, &self.excluded)
    }
}
