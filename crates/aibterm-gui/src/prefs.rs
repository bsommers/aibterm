//! Persistent GUI preferences (`~/.aibterm/gui-prefs.json`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CursorStyle {
    Auto,
    Block,
    #[default]
    BlinkBlock,
    Bar,
    BlinkBar,
    Underline,
    HollowBlock,
    Spinner,
}

impl CursorStyle {
    pub fn all() -> &'static [CursorStyle] {
        &[
            Self::Auto,
            Self::Block,
            Self::BlinkBlock,
            Self::Bar,
            Self::BlinkBar,
            Self::Underline,
            Self::HollowBlock,
            Self::Spinner,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (VT)",
            Self::Block => "Block",
            Self::BlinkBlock => "Blink block",
            Self::Bar => "Bar",
            Self::BlinkBar => "Blink bar",
            Self::Underline => "Underline",
            Self::HollowBlock => "Hollow block",
            Self::Spinner => "Spinner",
        }
    }

    pub fn blinks(self) -> bool {
        matches!(self, Self::BlinkBlock | Self::BlinkBar | Self::Spinner)
    }
}

/// How keyboard input is presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMode {
    /// Click the terminal and type — keys go straight to the PTY.
    #[default]
    Terminal,
    /// Separate command line (shows what you type) + output pane. Enter sends the line.
    CommandSplit,
}

impl InteractionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal (direct)",
            Self::CommandSplit => "Command line + output",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeId {
    #[default]
    Obsidian,
    TokyoNight,
    Catppuccin,
    GitHubDark,
    Nord,
}

impl ThemeId {
    pub fn all() -> &'static [ThemeId] {
        &[
            Self::Obsidian,
            Self::TokyoNight,
            Self::Catppuccin,
            Self::GitHubDark,
            Self::Nord,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Obsidian => "Obsidian",
            Self::TokyoNight => "Tokyo Night",
            Self::Catppuccin => "Catppuccin Mocha",
            Self::GitHubDark => "GitHub Dark",
            Self::Nord => "Nord",
        }
    }
}

fn default_blink_hz() -> f64 {
    1.8
}

fn default_font_size() -> f32 {
    14.0
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuiPrefs {
    #[serde(default)]
    pub cursor_style: CursorStyle,
    #[serde(default = "default_blink_hz")]
    pub blink_hz: f64,
    #[serde(default)]
    pub interaction: InteractionMode,
    #[serde(default)]
    pub theme: ThemeId,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default = "default_true")]
    pub option_as_alt: bool,
    #[serde(default = "default_true")]
    pub show_status_bar: bool,
}

impl Default for GuiPrefs {
    fn default() -> Self {
        Self {
            cursor_style: CursorStyle::BlinkBlock,
            blink_hz: 1.8,
            interaction: InteractionMode::Terminal,
            theme: ThemeId::Obsidian,
            font_size: 14.0,
            option_as_alt: true,
            show_status_bar: true,
        }
    }
}

impl GuiPrefs {
    pub fn load() -> Self {
        let path = aibterm_core::gui_prefs_path();
        let mut prefs: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        prefs.font_size = prefs.font_size.clamp(10.0, 28.0);
        prefs
    }

    pub fn save(&self) {
        let path = aibterm_core::gui_prefs_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, s);
        }
    }
}
