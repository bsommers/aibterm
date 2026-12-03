//! Detect and spawn AI coding agent harnesses.

use aibterm_core::{HarnessKind, HarnessListEntry, HarnessOpts, HarnessSignal};
use std::path::{Path, PathBuf};
use std::process::Command;

pub trait Harness: Send + Sync {
    fn kind(&self) -> HarnessKind;
    fn detect(&self) -> bool;
    fn binary_path(&self) -> Option<PathBuf>;
    fn spawn_cmd(&self, opts: &HarnessOpts) -> Command;
    fn restart_hint(&self) -> RestartPolicy {
        RestartPolicy::Relaunch
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    Relaunch,
    SignalResume,
}

fn which_bin(names: &[&str]) -> Option<PathBuf> {
    for n in names {
        if let Ok(p) = which::which(n) {
            return Some(p);
        }
    }
    None
}

macro_rules! simple_harness {
    ($ty:ident, $kind:expr, $bins:expr) => {
        pub struct $ty;
        impl Harness for $ty {
            fn kind(&self) -> HarnessKind {
                $kind
            }
            fn detect(&self) -> bool {
                self.binary_path().is_some()
            }
            fn binary_path(&self) -> Option<PathBuf> {
                which_bin($bins)
            }
            fn spawn_cmd(&self, opts: &HarnessOpts) -> Command {
                let bin = self
                    .binary_path()
                    .unwrap_or_else(|| PathBuf::from($bins[0]));
                let mut cmd = Command::new(bin);
                if let Some(cwd) = &opts.cwd {
                    cmd.current_dir(cwd);
                }
                for a in &opts.args {
                    cmd.arg(a);
                }
                for (k, v) in &opts.env {
                    cmd.env(k, v);
                }
                cmd
            }
        }
    };
}

simple_harness!(
    CursorAgent,
    HarnessKind::CursorAgent,
    &["agent", "cursor-agent", "cursor"]
);
simple_harness!(Claude, HarnessKind::Claude, &["claude"]);
simple_harness!(OpenCode, HarnessKind::OpenCode, &["opencode"]);
simple_harness!(Grok, HarnessKind::Grok, &["grok"]);
simple_harness!(Agy, HarnessKind::Agy, &["agy"]);
simple_harness!(Pi, HarnessKind::Pi, &["pi"]);
simple_harness!(Devin, HarnessKind::Devin, &["devin"]);

pub struct ShellHarness;
impl Harness for ShellHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Shell
    }
    fn detect(&self) -> bool {
        true
    }
    fn binary_path(&self) -> Option<PathBuf> {
        std::env::var_os("SHELL")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from("/bin/sh")))
    }
    fn spawn_cmd(&self, opts: &HarnessOpts) -> Command {
        let bin = self.binary_path().unwrap();
        let mut cmd = Command::new(bin);
        cmd.arg("-l");
        if let Some(cwd) = &opts.cwd {
            cmd.current_dir(cwd);
        }
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        cmd
    }
}

pub struct Registry {
    harnesses: Vec<Box<dyn Harness>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    pub fn new() -> Self {
        Self {
            harnesses: vec![
                Box::new(ShellHarness),
                Box::new(CursorAgent),
                Box::new(Claude),
                Box::new(OpenCode),
                Box::new(Grok),
                Box::new(Agy),
                Box::new(Pi),
                Box::new(Devin),
            ],
        }
    }

    pub fn get(&self, kind: &HarnessKind) -> Option<&dyn Harness> {
        self.harnesses
            .iter()
            .find(|h| h.kind() == *kind)
            .map(|h| h.as_ref())
    }

    pub fn list(&self) -> Vec<HarnessListEntry> {
        self.harnesses
            .iter()
            .map(|h| HarnessListEntry {
                kind: h.kind(),
                available: h.detect(),
                spawnable: Self::can_spawn(&h.kind()),
                binary: h.binary_path().map(|p| p.display().to_string()),
            })
            .collect()
    }

    /// Phase 1 spawnable harnesses; others are detect-only stubs.
    pub fn can_spawn(kind: &HarnessKind) -> bool {
        matches!(
            kind,
            HarnessKind::Shell
                | HarnessKind::CursorAgent
                | HarnessKind::Claude
                | HarnessKind::OpenCode
                | HarnessKind::Custom(_)
        )
    }

    /// Resolve program + args for PTY spawn.
    pub fn resolve_spawn(
        &self,
        kind: &HarnessKind,
        opts: &HarnessOpts,
    ) -> Result<(PathBuf, Vec<String>, PathBuf), String> {
        let h = self
            .get(kind)
            .ok_or_else(|| format!("unknown harness: {}", kind.as_str()))?;
        if !Self::can_spawn(kind) {
            return Err(format!(
                "harness is detect-only (Phase 1): {}",
                kind.as_str()
            ));
        }
        if !h.detect() && !matches!(kind, HarnessKind::Shell | HarnessKind::Custom(_)) {
            return Err(format!(
                "harness not available: {} (binary not on PATH)",
                kind.as_str()
            ));
        }
        let cmd = h.spawn_cmd(opts);
        let program = PathBuf::from(cmd.get_program());
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let cwd = opts
            .cwd
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        Ok((program, args, cwd))
    }

    pub fn signal_policy(&self, kind: &HarnessKind, signal: &HarnessSignal) -> RestartPolicy {
        let _ = signal;
        self.get(kind)
            .map(|h| h.restart_hint())
            .unwrap_or(RestartPolicy::Relaunch)
    }
}

pub fn default_cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_always_available() {
        let reg = Registry::new();
        let shell = reg.get(&HarnessKind::Shell).unwrap();
        assert!(shell.detect());
    }

    #[test]
    fn list_includes_phase1() {
        let list = Registry::new().list();
        let kinds: Vec<_> = list.iter().map(|e| e.kind.as_str().to_string()).collect();
        assert!(kinds.iter().any(|k| k == "cursor-agent"));
        assert!(kinds.iter().any(|k| k == "claude"));
        assert!(kinds.iter().any(|k| k == "opencode"));
    }

    #[test]
    fn stubs_are_detect_only() {
        assert!(!Registry::can_spawn(&HarnessKind::Grok));
        assert!(!Registry::can_spawn(&HarnessKind::Agy));
        assert!(!Registry::can_spawn(&HarnessKind::Pi));
        assert!(!Registry::can_spawn(&HarnessKind::Devin));
        assert!(Registry::can_spawn(&HarnessKind::Claude));
        let err = Registry::new()
            .resolve_spawn(&HarnessKind::Grok, &HarnessOpts::default())
            .unwrap_err();
        assert!(err.contains("detect-only"));
    }
}
