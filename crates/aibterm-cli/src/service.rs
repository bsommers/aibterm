//! launchd (macOS) and systemd --user (Linux) service unit management for `aibtermd`.

use aibterm_core::{daemon_log_path, data_dir};
use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LAUNCHD_LABEL: &str = "com.aibterm.aibtermd";
pub const SYSTEMD_UNIT_NAME: &str = "aibtermd.service";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ServicePlatform {
    Launchd,
    Systemd,
}

impl ServicePlatform {
    pub fn default_for_host() -> Self {
        if cfg!(target_os = "macos") {
            Self::Launchd
        } else {
            Self::Systemd
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Launchd => "launchd",
            Self::Systemd => "systemd",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServiceConfig {
    pub binary: PathBuf,
    pub log_file: PathBuf,
    pub listen: Option<String>,
    pub home_override: Option<PathBuf>,
}

impl ServiceConfig {
    pub fn resolve(bin_override: Option<PathBuf>, listen: Option<String>) -> Result<Self> {
        let binary = match bin_override {
            Some(p) => p,
            None => aibterm_client::daemon::resolve_sibling_bin("aibtermd")?,
        };
        let home_override = std::env::var_os("AIBTERM_HOME").map(PathBuf::from);
        Ok(Self {
            binary,
            log_file: daemon_log_path(),
            listen,
            home_override,
        })
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn systemd_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '\n' => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn render_launchd_plist(cfg: &ServiceConfig) -> String {
    let stderr_log = cfg
        .log_file
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("aibtermd.stderr.log");
    let mut args = vec![
        cfg.binary.display().to_string(),
        "--log-file".to_string(),
        cfg.log_file.display().to_string(),
    ];
    if let Some(ref addr) = cfg.listen {
        args.push("--listen".to_string());
        args.push(addr.clone());
    }
    let args_xml = args
        .iter()
        .map(|a| format!("        <string>{}</string>", xml_escape(a)))
        .collect::<Vec<_>>()
        .join("\n");

    let env_xml = if let Some(ref home) = cfg.home_override {
        format!(
            "    <key>EnvironmentVariables</key>\n    <dict>\n        <key>AIBTERM_HOME</key>\n        <string>{}</string>\n    </dict>\n",
            xml_escape(&home.display().to_string())
        )
    } else {
        String::new()
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
{args_xml}
    </array>
{env_xml}    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ThrottleInterval</key>
    <integer>2</integer>
    <key>StandardOutPath</key>
    <string>{stderr_log}</string>
    <key>StandardErrorPath</key>
    <string>{stderr_log}</string>
</dict>
</plist>
"#,
        label = LAUNCHD_LABEL,
        args_xml = args_xml,
        env_xml = env_xml,
        stderr_log = xml_escape(&stderr_log.display().to_string()),
    )
}

pub fn render_systemd_unit(cfg: &ServiceConfig) -> String {
    let mut exec_parts = vec![
        systemd_quote(&cfg.binary.display().to_string()),
        "--log-file".to_string(),
        systemd_quote(&cfg.log_file.display().to_string()),
    ];
    if let Some(ref addr) = cfg.listen {
        exec_parts.push("--listen".to_string());
        exec_parts.push(systemd_quote(addr));
    }
    let env_line = if let Some(ref home) = cfg.home_override {
        format!(
            "Environment={}\n",
            systemd_quote(&format!("AIBTERM_HOME={}", home.display()))
        )
    } else {
        String::new()
    };

    format!(
        "[Unit]\n\
Description=aibterm session daemon\n\
After=default.target\n\
\n\
[Service]\n\
Type=simple\n\
ExecStart={exec}\n\
{env_line}Restart=on-failure\n\
RestartSec=2\n\
TimeoutStopSec=10\n\
\n\
[Install]\n\
WantedBy=default.target\n",
        exec = exec_parts.join(" "),
        env_line = env_line,
    )
}

pub fn render_unit(platform: ServicePlatform, cfg: &ServiceConfig) -> String {
    match platform {
        ServicePlatform::Launchd => render_launchd_plist(cfg),
        ServicePlatform::Systemd => render_systemd_unit(cfg),
    }
}

pub fn default_unit_path(platform: ServicePlatform) -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set")?;
    Ok(match platform {
        ServicePlatform::Launchd => home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist")),
        ServicePlatform::Systemd => {
            let cfg_home = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"));
            cfg_home
                .join("systemd")
                .join("user")
                .join(SYSTEMD_UNIT_NAME)
        }
    })
}

pub fn install_unit(
    platform: ServicePlatform,
    cfg: &ServiceConfig,
    output_override: Option<PathBuf>,
) -> Result<PathBuf> {
    let path = match output_override {
        Some(p) => p,
        None => default_unit_path(platform)?,
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let content = render_unit(platform, cfg);
    std::fs::write(&path, content)?;
    Ok(path)
}

pub fn uninstall_unit(platform: ServicePlatform, output_override: Option<PathBuf>) -> Result<bool> {
    let path = match output_override {
        Some(p) => p,
        None => default_unit_path(platform)?,
    };
    if !path.exists() {
        return Ok(false);
    }
    std::fs::remove_file(&path)?;
    Ok(true)
}

pub fn load_unit(platform: ServicePlatform, path: &Path) -> Result<()> {
    match platform {
        ServicePlatform::Launchd => {
            if !cfg!(target_os = "macos") {
                bail!("launchctl is only available on macOS");
            }
            let _ = Command::new("launchctl").arg("unload").arg(path).status();
            let status = Command::new("launchctl")
                .arg("load")
                .arg("-w")
                .arg(path)
                .status()
                .context("failed to invoke launchctl")?;
            if !status.success() {
                bail!("launchctl load failed ({status})");
            }
        }
        ServicePlatform::Systemd => {
            if !cfg!(target_os = "linux") {
                bail!("systemctl is only available on Linux");
            }
            let st1 = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .status()
                .context("failed to invoke systemctl")?;
            if !st1.success() {
                bail!("systemctl --user daemon-reload failed ({st1})");
            }
            let st2 = Command::new("systemctl")
                .args(["--user", "enable", "--now", SYSTEMD_UNIT_NAME])
                .status()
                .context("failed to invoke systemctl")?;
            if !st2.success() {
                bail!("systemctl --user enable --now {SYSTEMD_UNIT_NAME} failed ({st2})");
            }
        }
    }
    Ok(())
}

pub fn unload_unit(platform: ServicePlatform, path: &Path) -> Result<()> {
    match platform {
        ServicePlatform::Launchd => {
            if !cfg!(target_os = "macos") {
                bail!("launchctl is only available on macOS");
            }
            let status = Command::new("launchctl")
                .arg("unload")
                .arg("-w")
                .arg(path)
                .status()
                .context("failed to invoke launchctl")?;
            if !status.success() {
                bail!("launchctl unload failed ({status})");
            }
        }
        ServicePlatform::Systemd => {
            if !cfg!(target_os = "linux") {
                bail!("systemctl is only available on Linux");
            }
            let _ = Command::new("systemctl")
                .args(["--user", "disable", "--now", SYSTEMD_UNIT_NAME])
                .status();
            let _ = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .status();
        }
    }
    Ok(())
}

pub fn service_status(platform: ServicePlatform, output_override: Option<PathBuf>) -> Result<()> {
    let path = match output_override {
        Some(p) => p,
        None => default_unit_path(platform)?,
    };
    let installed = path.is_file();
    println!(
        "platform: {}  unit: {}  installed: {}",
        platform.as_str(),
        path.display(),
        if installed { "yes" } else { "no" }
    );
    println!("data_dir: {}", data_dir().display());
    match platform {
        ServicePlatform::Launchd if cfg!(target_os = "macos") => {
            let out = Command::new("launchctl")
                .args(["list", LAUNCHD_LABEL])
                .output();
            match out {
                Ok(o) if o.status.success() => println!("launchctl: loaded ({LAUNCHD_LABEL})"),
                Ok(_) => println!("launchctl: not loaded"),
                Err(e) => println!("launchctl: unavailable ({e})"),
            }
        }
        ServicePlatform::Systemd if cfg!(target_os = "linux") => {
            let out = Command::new("systemctl")
                .args(["--user", "is-active", SYSTEMD_UNIT_NAME])
                .output();
            match out {
                Ok(o) => println!("systemctl: {}", String::from_utf8_lossy(&o.stdout).trim()),
                Err(e) => println!("systemctl: unavailable ({e})"),
            }
        }
        _ => {
            println!(
                "runtime status: skipped (host OS does not match {})",
                platform.as_str()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launchd_plist_escapes_xml_and_sets_keep_alive() {
        let cfg = ServiceConfig {
            binary: PathBuf::from("/opt/a&b/bin/aibtermd"),
            log_file: PathBuf::from("/Users/test<1>/.aibterm/aibtermd.log"),
            listen: Some("127.0.0.1:7422".into()),
            home_override: Some(PathBuf::from("/tmp/home'dir")),
        };
        let plist = render_launchd_plist(&cfg);
        assert!(plist.contains("<string>com.aibterm.aibtermd</string>"));
        assert!(plist.contains("/opt/a&amp;b/bin/aibtermd"));
        assert!(plist.contains("/Users/test&lt;1&gt;/.aibterm/aibtermd.log"));
        assert!(plist.contains("/tmp/home&apos;dir"));
        assert!(plist.contains("<key>SuccessfulExit</key>"));
        assert!(plist.contains("<false/>"));
        assert!(plist.contains("<string>--listen</string>"));
        assert!(plist.contains("<string>127.0.0.1:7422</string>"));
    }

    #[test]
    fn systemd_unit_quotes_paths_and_sets_restart() {
        let cfg = ServiceConfig {
            binary: PathBuf::from("/home/user/my bin/aibtermd"),
            log_file: PathBuf::from("/home/user/.aibterm/aibtermd.log"),
            listen: Some("127.0.0.1:7422".into()),
            home_override: Some(PathBuf::from("/tmp/a%b")),
        };
        let unit = render_systemd_unit(&cfg);
        assert!(unit.contains("[Unit]"));
        assert!(unit.contains("[Service]"));
        assert!(unit.contains("[Install]"));
        assert!(unit.contains("ExecStart=\"/home/user/my bin/aibtermd\" --log-file \"/home/user/.aibterm/aibtermd.log\" --listen \"127.0.0.1:7422\""));
        assert!(unit.contains("Environment=\"AIBTERM_HOME=/tmp/a%%b\""));
        assert!(unit.contains("Restart=on-failure"));
        assert!(unit.contains("WantedBy=default.target"));
    }

    #[test]
    fn install_and_uninstall_roundtrip_in_tempdir() {
        let dir =
            std::env::temp_dir().join(format!("aibterm-svc-{}", aibterm_core::SessionId::new()));
        let out = dir.join("nested").join("aibtermd.service");
        let cfg = ServiceConfig {
            binary: PathBuf::from("/usr/local/bin/aibtermd"),
            log_file: PathBuf::from("/tmp/aibtermd.log"),
            listen: None,
            home_override: None,
        };
        let installed = install_unit(ServicePlatform::Systemd, &cfg, Some(out.clone())).unwrap();
        assert_eq!(installed, out);
        assert!(out.is_file());
        let body = std::fs::read_to_string(&out).unwrap();
        assert!(body.contains("aibtermd"));

        assert!(uninstall_unit(ServicePlatform::Systemd, Some(out.clone())).unwrap());
        assert!(!out.exists());
        assert!(!uninstall_unit(ServicePlatform::Systemd, Some(out)).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
