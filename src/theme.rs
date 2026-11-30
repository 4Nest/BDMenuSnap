//! OKLCH 感知中性色桌面视觉系统（深邃影院暗色默认 + 柔和纸白亮色）与多语种字体回退配置。

use crate::config::ThemeMode;
use crate::disc::DiscKind;
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Rounding, Stroke, Vec2};
use std::fs;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub stage_bg: Color32,
    pub empty_bg: Color32,
    pub chrome: Color32,
    pub side_bg: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub hairline: Color32,
    pub border: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub accent_text: Color32,
    pub success: Color32,
    pub success_bg: Color32,
    pub warning: Color32,
    pub warning_bg: Color32,
    pub danger: Color32,
    pub danger_bg: Color32,
    pub uhd: Color32,
    pub uhd_bg: Color32,
    pub bdj: Color32,
    pub bdj_bg: Color32,
    pub overlay_scrim: Color32,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                is_dark: true,
                stage_bg: Color32::from_rgb(10, 12, 16),
                empty_bg: Color32::from_rgb(14, 16, 21),
                chrome: Color32::from_rgb(20, 23, 29),
                side_bg: Color32::from_rgb(17, 20, 26),
                surface: Color32::from_rgb(28, 32, 41),
                surface_hover: Color32::from_rgb(38, 43, 55),
                surface_active: Color32::from_rgb(47, 54, 68),
                hairline: Color32::from_rgb(36, 41, 52),
                border: Color32::from_rgb(52, 59, 74),
                text_primary: Color32::from_rgb(238, 241, 246),
                text_secondary: Color32::from_rgb(154, 163, 178),
                text_muted: Color32::from_rgb(102, 111, 128),
                accent: Color32::from_rgb(59, 130, 246),
                accent_hover: Color32::from_rgb(80, 146, 252),
                accent_soft: Color32::from_rgb(28, 52, 92),
                accent_text: Color32::from_rgb(147, 197, 253),
                success: Color32::from_rgb(52, 211, 153),
                success_bg: Color32::from_rgb(17, 50, 40),
                warning: Color32::from_rgb(251, 191, 36),
                warning_bg: Color32::from_rgb(59, 41, 16),
                danger: Color32::from_rgb(248, 113, 113),
                danger_bg: Color32::from_rgb(66, 26, 30),
                uhd: Color32::from_rgb(196, 148, 255),
                uhd_bg: Color32::from_rgb(48, 29, 72),
                bdj: Color32::from_rgb(96, 165, 250),
                bdj_bg: Color32::from_rgb(24, 46, 78),
                overlay_scrim: Color32::from_rgba_unmultiplied(8, 10, 14, 215),
            },
            ThemeMode::Light => Self {
                is_dark: false,
                stage_bg: Color32::from_rgb(16, 18, 22),
                empty_bg: Color32::from_rgb(244, 246, 250),
                chrome: Color32::from_rgb(250, 251, 253),
                side_bg: Color32::from_rgb(247, 248, 251),
                surface: Color32::from_rgb(236, 240, 246),
                surface_hover: Color32::from_rgb(225, 231, 240),
                surface_active: Color32::from_rgb(212, 220, 233),
                hairline: Color32::from_rgb(222, 227, 236),
                border: Color32::from_rgb(200, 208, 220),
                text_primary: Color32::from_rgb(22, 27, 36),
                text_secondary: Color32::from_rgb(82, 92, 110),
                text_muted: Color32::from_rgb(132, 142, 160),
                accent: Color32::from_rgb(37, 99, 235),
                accent_hover: Color32::from_rgb(29, 78, 216),
                accent_soft: Color32::from_rgb(219, 234, 254),
                accent_text: Color32::from_rgb(29, 78, 216),
                success: Color32::from_rgb(16, 138, 96),
                success_bg: Color32::from_rgb(220, 248, 236),
                warning: Color32::from_rgb(180, 108, 10),
                warning_bg: Color32::from_rgb(254, 243, 199),
                danger: Color32::from_rgb(205, 43, 49),
                danger_bg: Color32::from_rgb(254, 226, 226),
                uhd: Color32::from_rgb(126, 34, 206),
                uhd_bg: Color32::from_rgb(243, 232, 255),
                bdj: Color32::from_rgb(29, 78, 216),
                bdj_bg: Color32::from_rgb(219, 234, 254),
                overlay_scrim: Color32::from_rgba_unmultiplied(15, 23, 42, 175),
            },
        }
    }

    pub fn disc_badge_colors(&self, kind: DiscKind) -> (Color32, Color32) {
        match kind {
            DiscKind::BlurayHdmv => (self.success_bg, self.success),
            DiscKind::BlurayBdj => (self.bdj_bg, self.bdj),
            DiscKind::DvdVideoTs | DiscKind::IsoDvd => (self.warning_bg, self.warning),
            DiscKind::IsoBluray => (self.bdj_bg, self.bdj),
            DiscKind::VideoFile => (self.surface, self.text_secondary),
        }
    }
}

/// 安装多语种清晰字体回退链：Segoe UI（锐利英文/数字）-> 微软雅黑（中/日文）-> egui 默认兜底。
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let mut prop_prefix: Vec<String> = Vec::new();
    let mut mono_prefix: Vec<String> = Vec::new();

    if let Ok(bytes) = fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe_ui".to_string(), FontData::from_owned(bytes));
        prop_prefix.push("segoe_ui".to_string());
    }

    for path in [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
    ] {
        if let Ok(bytes) = fs::read(path) {
            fonts
                .font_data
                .insert("cjk_ui".to_string(), FontData::from_owned(bytes));
            prop_prefix.push("cjk_ui".to_string());
            break;
        }
    }

    for path in [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ] {
        if let Ok(bytes) = fs::read(path) {
            fonts
                .font_data
                .insert("mono_ui".to_string(), FontData::from_owned(bytes));
            mono_prefix.push("mono_ui".to_string());
            break;
        }
    }

    let prop_family = fonts.families.entry(FontFamily::Proportional).or_default();
    for (i, name) in prop_prefix.into_iter().enumerate() {
        prop_family.insert(i, name);
    }

    let mono_family = fonts.families.entry(FontFamily::Monospace).or_default();
    for (i, name) in mono_prefix.into_iter().enumerate() {
        mono_family.insert(i, name);
    }
    if fonts.font_data.contains_key("cjk_ui") {
        mono_family.push("cjk_ui".to_string());
    }

    ctx.set_fonts(fonts);
}

/// 应用全局 egui 视觉风格，避免默认粗糙灰框与生硬间距。
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let p = Palette::for_mode(mode);
    let mut style = (*ctx.style()).clone();
    let mut visuals = if p.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.window_fill = p.chrome;
    visuals.panel_fill = p.chrome;
    visuals.faint_bg_color = p.surface;
    visuals.extreme_bg_color = p.stage_bg;
    visuals.window_rounding = Rounding::same(10.0);
    visuals.window_stroke = Stroke::new(1.0, p.hairline);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 8.0),
        blur: 20.0,
        spread: 0.0,
        color: Color32::from_black_alpha(if p.is_dark { 120 } else { 36 }),
    };

    visuals.override_text_color = Some(p.text_primary);
    visuals.widgets.noninteractive.bg_fill = p.chrome;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_secondary);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.hairline);
    visuals.widgets.noninteractive.rounding = Rounding::same(6.0);

    visuals.widgets.inactive.bg_fill = p.surface;
    visuals.widgets.inactive.weak_bg_fill = p.surface;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.rounding = Rounding::same(6.0);

    visuals.widgets.hovered.bg_fill = p.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = p.surface_hover;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.hovered.rounding = Rounding::same(6.0);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = p.surface_active;
    visuals.widgets.active.weak_bg_fill = p.surface_active;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.rounding = Rounding::same(6.0);
    visuals.widgets.active.expansion = 0.0;

    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);

    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(6.0, 6.0);
    style.spacing.button_padding = Vec2::new(8.0, 4.0);
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.interaction.tooltip_delay = 0.35;

    ctx.set_style(style);
}
