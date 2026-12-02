//! Modern dark color themes, system monospace font loading, and sleek widget helpers.

use crate::prefs::ThemeId;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText,
    Stroke, Vec2,
};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub bg: Color32,
    pub panel: Color32,
    pub panel_elevated: Color32,
    pub panel_active: Color32,
    pub hairline: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub term_bg: Color32,
    pub term_fg: Color32,
    pub accent: Color32,
    pub cursor: Color32,
    pub selection_bg: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

impl ThemePalette {
    pub fn for_id(id: ThemeId) -> Self {
        match id {
            ThemeId::Obsidian => Self {
                bg: Color32::from_rgb(9, 12, 18),
                panel: Color32::from_rgb(15, 20, 29),
                panel_elevated: Color32::from_rgb(22, 29, 41),
                panel_active: Color32::from_rgb(26, 38, 56),
                hairline: Color32::from_rgb(38, 48, 66),
                text: Color32::from_rgb(230, 237, 245),
                muted: Color32::from_rgb(132, 145, 165),
                term_bg: Color32::from_rgb(7, 10, 15),
                term_fg: Color32::from_rgb(214, 222, 235),
                accent: Color32::from_rgb(76, 178, 255),
                cursor: Color32::from_rgb(125, 207, 255),
                selection_bg: Color32::from_rgba_unmultiplied(76, 178, 255, 72),
                ok: Color32::from_rgb(63, 185, 80),
                warn: Color32::from_rgb(224, 175, 104),
                bad: Color32::from_rgb(247, 118, 142),
            },
            ThemeId::TokyoNight => Self {
                bg: Color32::from_rgb(22, 22, 30),
                panel: Color32::from_rgb(26, 27, 38),
                panel_elevated: Color32::from_rgb(36, 40, 59),
                panel_active: Color32::from_rgb(41, 46, 66),
                hairline: Color32::from_rgb(59, 66, 97),
                text: Color32::from_rgb(192, 202, 245),
                muted: Color32::from_rgb(120, 127, 162),
                term_bg: Color32::from_rgb(19, 20, 28),
                term_fg: Color32::from_rgb(192, 202, 245),
                accent: Color32::from_rgb(122, 162, 247),
                cursor: Color32::from_rgb(125, 207, 255),
                selection_bg: Color32::from_rgba_unmultiplied(51, 70, 124, 150),
                ok: Color32::from_rgb(158, 206, 106),
                warn: Color32::from_rgb(224, 175, 104),
                bad: Color32::from_rgb(247, 118, 142),
            },
            ThemeId::Catppuccin => Self {
                bg: Color32::from_rgb(24, 24, 37),
                panel: Color32::from_rgb(30, 30, 46),
                panel_elevated: Color32::from_rgb(49, 50, 68),
                panel_active: Color32::from_rgb(58, 60, 82),
                hairline: Color32::from_rgb(69, 71, 90),
                text: Color32::from_rgb(205, 214, 244),
                muted: Color32::from_rgb(147, 153, 178),
                term_bg: Color32::from_rgb(17, 17, 27),
                term_fg: Color32::from_rgb(205, 214, 244),
                accent: Color32::from_rgb(137, 180, 250),
                cursor: Color32::from_rgb(245, 224, 220),
                selection_bg: Color32::from_rgba_unmultiplied(88, 91, 112, 130),
                ok: Color32::from_rgb(166, 227, 161),
                warn: Color32::from_rgb(249, 226, 175),
                bad: Color32::from_rgb(243, 139, 168),
            },
            ThemeId::GitHubDark => Self {
                bg: Color32::from_rgb(13, 17, 23),
                panel: Color32::from_rgb(22, 27, 34),
                panel_elevated: Color32::from_rgb(33, 38, 45),
                panel_active: Color32::from_rgb(31, 45, 65),
                hairline: Color32::from_rgb(48, 54, 61),
                text: Color32::from_rgb(230, 237, 243),
                muted: Color32::from_rgb(139, 148, 158),
                term_bg: Color32::from_rgb(1, 4, 9),
                term_fg: Color32::from_rgb(201, 209, 217),
                accent: Color32::from_rgb(88, 166, 255),
                cursor: Color32::from_rgb(240, 246, 252),
                selection_bg: Color32::from_rgba_unmultiplied(56, 139, 253, 80),
                ok: Color32::from_rgb(63, 185, 80),
                warn: Color32::from_rgb(210, 153, 34),
                bad: Color32::from_rgb(248, 81, 73),
            },
            ThemeId::Nord => Self {
                bg: Color32::from_rgb(36, 41, 51),
                panel: Color32::from_rgb(46, 52, 64),
                panel_elevated: Color32::from_rgb(59, 66, 82),
                panel_active: Color32::from_rgb(67, 76, 94),
                hairline: Color32::from_rgb(76, 86, 106),
                text: Color32::from_rgb(236, 239, 244),
                muted: Color32::from_rgb(159, 170, 190),
                term_bg: Color32::from_rgb(30, 34, 42),
                term_fg: Color32::from_rgb(216, 222, 233),
                accent: Color32::from_rgb(136, 192, 208),
                cursor: Color32::from_rgb(236, 239, 244),
                selection_bg: Color32::from_rgba_unmultiplied(136, 192, 208, 72),
                ok: Color32::from_rgb(163, 190, 140),
                warn: Color32::from_rgb(235, 203, 139),
                bad: Color32::from_rgb(191, 97, 106),
            },
        }
    }
}

pub fn apply_theme(ctx: &egui::Context, t: &ThemePalette, font_size: f32) {
    let mut v = egui::Visuals::dark();
    v.window_fill = t.panel;
    v.panel_fill = t.panel;
    v.extreme_bg_color = t.term_bg;
    v.faint_bg_color = t.panel_elevated;
    v.widgets.noninteractive.bg_fill = t.panel;
    v.widgets.inactive.bg_fill = t.panel_elevated;
    v.widgets.hovered.bg_fill = t.panel_active;
    v.widgets.active.bg_fill = t.panel_active;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, t.hairline);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, t.accent);
    v.widgets.active.bg_stroke = Stroke::new(1.0, t.accent);
    v.selection.bg_fill = t.selection_bg;
    v.override_text_color = Some(t.text);
    v.window_stroke = Stroke::new(1.0, t.hairline);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    ctx.set_visuals(v);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = Margin::same(14);
    style.text_styles.insert(
        egui::TextStyle::Body,
        FontId::new(13.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        FontId::new(font_size, FontFamily::Monospace),
    );
    ctx.set_style(style);
}

pub fn install_system_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let home = std::env::var_os("HOME").map(PathBuf::from);

    let mut mono_candidates: Vec<PathBuf> = vec![
        PathBuf::from("/System/Library/Fonts/SFNSMono.ttf"),
        PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"),
        PathBuf::from("/usr/share/fonts/TTF/JetBrainsMono-Regular.ttf"),
    ];
    let mut nerd_candidates: Vec<PathBuf> = Vec::new();
    if let Some(h) = home {
        let user_fonts = h.join("Library/Fonts");
        for name in [
            "JetBrainsMono-Regular.ttf",
            "JetBrainsMonoNerdFontMono-Regular.ttf",
            "MesloLGS NF Regular.ttf",
            "FiraCode-Regular.ttf",
            "AnnotationMNerdFontMono-Regular.ttf",
            "3270-Regular.ttf",
        ] {
            let p = user_fonts.join(name);
            mono_candidates.push(p.clone());
            nerd_candidates.push(p);
        }
        if let Ok(entries) = std::fs::read_dir(&user_fonts) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                    if fname.ends_with(".ttf")
                        && (fname.contains("NerdFontMono") || fname.contains("NerdFont"))
                        && (fname.contains("Regular") || fname.contains("Medium"))
                    {
                        nerd_candidates.push(p);
                    }
                }
            }
        }
    }

    if let Some((idx, bytes)) = mono_candidates
        .iter()
        .enumerate()
        .find_map(|(i, p)| std::fs::read(p).ok().map(|b| (i, b)))
    {
        let key = format!("aibterm_mono_{idx}");
        fonts
            .font_data
            .insert(key.clone(), Arc::new(FontData::from_owned(bytes)));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Monospace) {
            list.insert(0, key);
        }
    }

    if let Some((idx, bytes)) = nerd_candidates
        .iter()
        .enumerate()
        .find_map(|(i, p)| std::fs::read(p).ok().map(|b| (i, b)))
    {
        let key = format!("aibterm_nerd_{idx}");
        fonts
            .font_data
            .insert(key.clone(), Arc::new(FontData::from_owned(bytes)));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Monospace) {
            list.push(key);
        }
    }

    ctx.set_fonts(fonts);
}

pub fn primary_btn(label: &str, t: &ThemePalette) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(label.to_owned())
            .color(Color32::WHITE)
            .size(12.5),
    )
    .fill(t.accent)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(7))
}

pub fn ghost_btn(label: &str, t: &ThemePalette) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label.to_owned()).color(t.text).size(12.5))
        .fill(t.panel_elevated)
        .stroke(Stroke::new(1.0, t.hairline))
        .corner_radius(CornerRadius::same(7))
}

pub fn subtle_icon_btn(label: &str, t: &ThemePalette) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label.to_owned()).color(t.muted).size(12.0))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(5))
}

pub fn tab_pill(label: &str, selected: bool, t: &ThemePalette) -> egui::Button<'static> {
    let (fill, stroke, color) = if selected {
        (t.panel_active, Stroke::new(1.0, t.accent), t.text)
    } else {
        (t.panel_elevated, Stroke::new(1.0, t.hairline), t.muted)
    };
    egui::Button::new(RichText::new(label.to_owned()).color(color).size(12.0))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(7))
}
