use std::path::PathBuf;

/// Resolve aibterm data directory (`$AIBTERM_HOME` or `~/.aibterm`).
pub fn data_dir() -> PathBuf {
    if let Ok(home) = std::env::var("AIBTERM_HOME") {
        return PathBuf::from(home);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".aibterm")
}

pub fn socket_path() -> PathBuf {
    if let Ok(p) = std::env::var("AIBTERM_SOCK") {
        return PathBuf::from(p);
    }
    data_dir().join("aibtermd.sock")
}

pub fn layouts_dir() -> PathBuf {
    data_dir().join("layouts")
}

pub fn checkpoints_dir() -> PathBuf {
    data_dir().join("checkpoints")
}

pub fn mail_dir() -> PathBuf {
    data_dir().join("mail")
}

pub fn auth_token_path() -> PathBuf {
    data_dir().join("auth.token")
}

pub fn gui_prefs_path() -> PathBuf {
    data_dir().join("gui-prefs.json")
}

pub fn ensure_data_dirs() -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir())?;
    std::fs::create_dir_all(layouts_dir())?;
    std::fs::create_dir_all(checkpoints_dir())?;
    std::fs::create_dir_all(mail_dir())?;
    Ok(())
}
