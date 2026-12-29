//! Resolve terminal text locally. Never send an opener command to the shell.
use anyhow::{ensure, Context, Result};
use std::path::Path;
use std::process::Command;
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub text: String,
    target: String,
}

impl Link {
    pub fn parse(text: &str, cwd: &str) -> Option<Self> {
        if text.is_empty()
            || text.len() > 8192
            || text.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        let path = Path::new(text);
        let target = if path.is_absolute() {
            path.to_owned()
        } else if let Some(rest) = text.strip_prefix("~/") {
            std::env::home_dir()?.join(rest)
        } else if let Ok(url) = Url::parse(text) {
            match url.scheme() {
                "file" if url.host_str().is_none() => url.to_file_path().ok()?,
                "http" | "https" | "ftp" if url.has_host() => {
                    return Some(Self {
                        text: text.into(),
                        target: text.into(),
                    })
                }
                "mailto" if !url.path().is_empty() => {
                    return Some(Self {
                        text: text.into(),
                        target: text.into(),
                    })
                }
                _ => return None,
            }
        } else if text.starts_with("www.") && Url::parse(&format!("https://{text}")).is_ok() {
            return Some(Self {
                text: text.into(),
                target: format!("https://{text}"),
            });
        } else if text.split_once('@').is_some_and(|(user, host)| {
            !user.is_empty() && host.contains('.') && !text.contains(['/', ' '])
        }) {
            return Some(Self {
                text: text.into(),
                target: format!("mailto:{text}"),
            });
        } else {
            let base = Path::new(cwd);
            if !base.is_absolute() || !(text.contains(['/', '\\']) || path.extension().is_some()) {
                return None;
            }
            base.join(path)
        };
        if !target.is_absolute() || target.to_str()?.chars().any(char::is_control) {
            return None;
        }
        Some(Self {
            text: text.into(),
            target: target.to_str()?.into(),
        })
    }

    pub fn menu(&self, ui: &mut egui::Ui) {
        ui.set_max_width(340.0);
        ui.add(egui::Label::new(egui::RichText::new(&self.target).small()).truncate())
            .on_hover_text(&self.target);
        for (title, choose) in [("Open", false), ("Open With…", true)] {
            if ui.button(title).clicked() {
                let ctx = ui.ctx().clone();
                let target = self.target.clone();
                std::thread::spawn(move || {
                    if let Err(err) = open(&target, choose) {
                        ctx.data_mut(|d| d.insert_temp(egui::Id::new(ERROR), format!("{err:#}")));
                        ctx.request_repaint();
                    }
                });
                ui.close_menu();
            }
        }
        if ui.button("Copy Link").clicked() {
            ui.ctx().copy_text(self.text.clone());
            ui.close_menu();
        }
        ui.separator();
    }
}

const ERROR: &str = "open_link_error";
pub fn show_error(ctx: &egui::Context) {
    if let Some(message) = ctx.data(|d| d.get_temp::<String>(egui::Id::new(ERROR))) {
        let mut visible = true;
        egui::Window::new("Could not open link")
            .open(&mut visible)
            .show(ctx, |ui| {
                ui.label(message);
            });
        if !visible {
            ctx.data_mut(|d| d.remove::<String>(egui::Id::new(ERROR)));
        }
    }
}

fn run(command: &mut Command) -> Result<()> {
    let status = command
        .stdin(std::process::Stdio::null())
        .status()
        .context("Cannot start link handler")?;
    ensure!(status.success(), "Link handler exited with {status}");
    Ok(())
}

#[cfg(target_os = "macos")]
fn open(target: &str, choose: bool) -> Result<()> {
    let mut cmd = Command::new("/usr/bin/open");
    if choose {
        let result = Command::new("/usr/bin/osascript")
            .args([
                "-e",
                r#"try
return POSIX path of (choose application as alias)
on error number -128
return ""
end try"#,
            ])
            .output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let app = String::from_utf8(result.stdout)?;
        if app.trim().is_empty() {
            return Ok(());
        }
        cmd.arg("-a").arg(app.trim_end());
    }
    run(cmd.arg("--").arg(target))
}

#[cfg(not(target_os = "macos"))]
fn open(target: &str, choose: bool) -> Result<()> {
    if choose {
        let dialog = rfd::FileDialog::new().set_title("Open With — Choose an application");
        #[cfg(windows)]
        let dialog = dialog.add_filter("Applications", &["exe"]);
        #[cfg(unix)]
        let dialog = dialog.set_directory("/usr/bin");
        if let Some(app) = dialog.pick_file() {
            #[cfg(windows)]
            ensure!(
                app.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe")),
                "Choose an .exe application"
            );
            run(Command::new(app).arg(target))?;
        }
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        run(Command::new("xdg-open").arg(target))
    }
    #[cfg(windows)]
    {
        use std::ptr::null;
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let wide: Vec<_> = target.encode_utf16().chain([0]).collect();
        // SAFETY: wide is NUL-terminated and alive for the call. Null verb selects the default.
        let code = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                null(),
                wide.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        ensure!(code > 32, "Windows could not open this link (code {code})");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_copy_and_resolves_local_paths() {
        let cwd = std::env::temp_dir();
        let path = cwd.join("file name.txt");
        let uri = Url::from_file_path(&path).unwrap();
        let link = Link::parse(uri.as_str(), "").unwrap();
        assert_eq!(link.text, uri.as_str());
        assert_eq!(Path::new(&link.target), path);
        let relative = Link::parse("src/main.rs", cwd.to_str().unwrap()).unwrap();
        assert_eq!(Path::new(&relative.target), cwd.join("src/main.rs"));
        assert_eq!(relative.text, "src/main.rs");
    }

    #[test]
    fn recognizes_web_and_email_and_rejects_unknown_schemes() {
        for bad in [
            "javascript:alert(1)",
            "data:text/plain,hello",
            "file://remote/a",
            "https://example.org/\n",
            "plain",
        ] {
            assert!(Link::parse(bad, "").is_none(), "{bad}");
        }
        assert_eq!(
            Link::parse("www.example.org", "").unwrap().target,
            "https://www.example.org"
        );
        assert_eq!(
            Link::parse("me@example.org", "").unwrap().target,
            "mailto:me@example.org"
        );
    }
}
