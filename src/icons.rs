//! 24×24 标准化精密矢量图标库（零 Unicode 豆腐块，任意 DPI 绝对锐利）与统一防焦点残留控件。

use crate::theme::Palette;
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, IconData, Painter, Pos2, Rect, Response, Rounding,
    Sense, Stroke, Ui, Vec2,
};

/// 嵌入 64×64 高清品牌图标，用于窗口左上角与任务栏。
pub fn load_app_icon_data() -> Option<IconData> {
    const ICON_PNG: &[u8] = include_bytes!("../assets/icon_64.png");
    let img = image::load_from_memory(ICON_PNG).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

/// 嵌入 256×256 品牌图标用于欢迎页或顶栏微型徽标纹理加载。
pub fn load_brand_logo_color_image() -> Option<egui::ColorImage> {
    const LOGO_PNG: &[u8] = include_bytes!("../assets/icon_256.png");
    let img = image::load_from_memory(LOGO_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        img.as_raw(),
    ))
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Disc,
    FolderOpen,
    Film,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    Camera,
    Layers,
    Play,
    Pause,
    SkipBack,
    SkipForward,
    SkipIntro,
    StepFrame,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    OkCircle,
    Home,
    PopupMenu,
    Titles,
    Chapters,
    Audio,
    Subtitles,
    Speed,
    VolumeHigh,
    VolumeMute,
    Gallery,
    Info,
    Settings,
    Copy,
    ExternalLink,
    FolderLocate,
    Trash,
    Fullscreen,
    ExitFullscreen,
    Close,
    Search,
    Refresh,
    ShieldLock,
    Clipboard,
    Sun,
    Moon,
    Keyboard,
    SidebarToggle,
    Stop,
    CloudUpload,
    Link,
}

/// 基于 24×24 网格在给定矩形内绘制抗锯齿矢量图标。
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    let ox = rect.center().x - s * 0.5;
    let oy = rect.center().y - s * 0.5;
    let pt = |x: f32, y: f32| -> Pos2 { pos2(ox + x / 24.0 * s, oy + y / 24.0 * s) };
    let sw = (s / 24.0 * 1.85).max(1.25);
    let st = Stroke::new(sw, color);
    let thin = Stroke::new((sw * 0.85).max(1.1), color);

    let poly = |pts: &[(f32, f32)]| {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| pt(x, y)).collect();
        painter.add(egui::Shape::line(v, st));
    };
    let line = |x1: f32, y1: f32, x2: f32, y2: f32| {
        painter.line_segment([pt(x1, y1), pt(x2, y2)], st);
    };

    match icon {
        Icon::Disc => {
            painter.circle_stroke(pt(12.0, 12.0), s * 0.375, st);
            painter.circle_stroke(pt(12.0, 12.0), s * 0.125, thin);
            painter.circle_filled(pt(12.0, 12.0), (s * 0.045).max(1.0), color);
        }
        Icon::FolderOpen => {
            poly(&[
                (3.0, 7.0),
                (3.0, 18.5),
                (21.0, 18.5),
                (21.0, 9.0),
                (12.0, 9.0),
                (9.8, 6.2),
                (4.0, 6.2),
                (3.0, 7.0),
            ]);
        }
        Icon::Film => {
            painter.rect_stroke(Rect::from_min_max(pt(3.5, 4.5), pt(20.5, 19.5)), 2.0, st);
            line(7.5, 4.5, 7.5, 19.5);
            line(16.5, 4.5, 16.5, 19.5);
            line(3.5, 12.0, 20.5, 12.0);
        }
        Icon::ChevronDown => {
            poly(&[(6.5, 9.2), (12.0, 14.8), (17.5, 9.2)]);
        }
        Icon::ChevronLeft => {
            poly(&[(14.8, 6.5), (9.2, 12.0), (14.8, 17.5)]);
        }
        Icon::ChevronRight => {
            poly(&[(9.2, 6.5), (14.8, 12.0), (9.2, 17.5)]);
        }
        Icon::Camera => {
            poly(&[
                (3.0, 8.2),
                (7.2, 8.2),
                (8.8, 5.8),
                (15.2, 5.8),
                (16.8, 8.2),
                (21.0, 8.2),
                (21.0, 18.5),
                (3.0, 18.5),
                (3.0, 8.2),
            ]);
            painter.circle_stroke(pt(12.0, 13.2), s * 0.145, st);
        }
        Icon::Layers => {
            poly(&[(12.0, 4.0), (20.5, 8.5), (12.0, 13.0), (3.5, 8.5), (12.0, 4.0)]);
            poly(&[(3.5, 12.8), (12.0, 17.3), (20.5, 12.8)]);
            poly(&[(3.5, 16.6), (12.0, 20.8), (20.5, 16.6)]);
        }
        Icon::Play => {
            let v = vec![pt(7.2, 5.0), pt(19.2, 12.0), pt(7.2, 19.0)];
            painter.add(egui::Shape::convex_polygon(v, color, Stroke::NONE));
        }
        Icon::Pause => {
            painter.rect_filled(Rect::from_min_max(pt(6.2, 5.2), pt(10.0, 18.8)), 1.2, color);
            painter.rect_filled(Rect::from_min_max(pt(14.0, 5.2), pt(17.8, 18.8)), 1.2, color);
        }
        Icon::Stop => {
            painter.rect_filled(Rect::from_min_max(pt(6.5, 6.5), pt(17.5, 17.5)), 1.8, color);
        }
        Icon::SkipBack => {
            poly(&[(11.2, 6.2), (4.6, 12.0), (11.2, 17.8)]);
            poly(&[(18.6, 6.2), (12.0, 12.0), (18.6, 17.8)]);
        }
        Icon::SkipForward => {
            poly(&[(5.4, 6.2), (12.0, 12.0), (5.4, 17.8)]);
            poly(&[(12.8, 6.2), (19.4, 12.0), (12.8, 17.8)]);
        }
        Icon::SkipIntro => {
            poly(&[(3.6, 6.4), (9.6, 12.0), (3.6, 17.6)]);
            poly(&[(10.2, 6.4), (16.2, 12.0), (10.2, 17.6)]);
            line(19.2, 6.2, 19.2, 17.8);
        }
        Icon::StepFrame => {
            let v = vec![pt(5.5, 6.0), pt(14.2, 12.0), pt(5.5, 18.0)];
            painter.add(egui::Shape::convex_polygon(v, color, Stroke::NONE));
            painter.rect_filled(Rect::from_min_max(pt(16.2, 6.0), pt(18.6, 18.0)), 1.0, color);
        }
        Icon::ArrowUp => {
            poly(&[(6.5, 14.2), (12.0, 8.2), (17.5, 14.2)]);
        }
        Icon::ArrowDown => {
            poly(&[(6.5, 9.8), (12.0, 15.8), (17.5, 9.8)]);
        }
        Icon::ArrowLeft => {
            poly(&[(14.2, 6.5), (8.2, 12.0), (14.2, 17.5)]);
        }
        Icon::ArrowRight => {
            poly(&[(9.8, 6.5), (15.8, 12.0), (9.8, 17.5)]);
        }
        Icon::OkCircle => {
            painter.circle_stroke(pt(12.0, 12.0), s * 0.36, st);
            painter.circle_filled(pt(12.0, 12.0), s * 0.13, color);
        }
        Icon::Home => {
            poly(&[(3.8, 11.2), (12.0, 4.4), (20.2, 11.2)]);
            poly(&[(6.2, 10.2), (6.2, 19.2), (17.8, 19.2), (17.8, 10.2)]);
        }
        Icon::PopupMenu => {
            painter.rect_stroke(Rect::from_min_max(pt(3.8, 5.0), pt(20.2, 16.5)), 2.2, st);
            line(7.5, 9.2, 16.5, 9.2);
            line(7.5, 12.8, 13.5, 12.8);
            line(8.0, 19.5, 16.0, 19.5);
        }
        Icon::Titles => {
            line(4.5, 7.0, 19.5, 7.0);
            line(4.5, 12.0, 19.5, 12.0);
            line(4.5, 17.0, 14.5, 17.0);
        }
        Icon::Chapters => {
            poly(&[(6.5, 4.5), (17.5, 4.5), (17.5, 19.5), (12.0, 15.5), (6.5, 19.5), (6.5, 4.5)]);
        }
        Icon::Audio => {
            poly(&[(9.5, 17.0), (9.5, 6.8), (18.8, 4.8), (18.8, 15.0)]);
            painter.circle_filled(pt(7.4, 17.2), s * 0.10, color);
            painter.circle_filled(pt(16.7, 15.2), s * 0.10, color);
        }
        Icon::Subtitles => {
            painter.rect_stroke(Rect::from_min_max(pt(3.2, 5.5), pt(20.8, 18.5)), 2.2, st);
            line(6.5, 12.8, 11.5, 12.8);
            line(13.8, 12.8, 17.5, 12.8);
            line(6.5, 15.8, 15.0, 15.8);
        }
        Icon::Speed => {
            poly(&[(4.5, 17.5), (4.5, 12.0), (8.0, 7.2), (12.0, 5.5), (16.0, 7.2), (19.5, 12.0), (19.5, 17.5)]);
            line(12.0, 15.5, 16.5, 10.0);
            painter.circle_filled(pt(12.0, 15.5), s * 0.08, color);
        }
        Icon::VolumeHigh => {
            poly(&[(4.0, 9.6), (8.2, 9.6), (13.0, 5.6), (13.0, 18.4), (8.2, 14.4), (4.0, 14.4), (4.0, 9.6)]);
            poly(&[(16.2, 9.0), (17.5, 12.0), (16.2, 15.0)]);
            poly(&[(18.8, 6.8), (20.6, 12.0), (18.8, 17.2)]);
        }
        Icon::VolumeMute => {
            poly(&[(4.0, 9.6), (8.2, 9.6), (13.0, 5.6), (13.0, 18.4), (8.2, 14.4), (4.0, 14.4), (4.0, 9.6)]);
            line(16.2, 9.2, 20.8, 14.8);
            line(20.8, 9.2, 16.2, 14.8);
        }
        Icon::Gallery => {
            painter.rect_stroke(Rect::from_min_max(pt(3.5, 4.5), pt(20.5, 19.5)), 2.2, st);
            painter.circle_filled(pt(8.5, 9.2), s * 0.07, color);
            poly(&[(4.5, 18.0), (9.5, 12.5), (13.0, 15.5), (16.2, 11.8), (20.0, 17.8)]);
        }
        Icon::Info => {
            painter.circle_stroke(pt(12.0, 12.0), s * 0.37, st);
            line(12.0, 10.8, 12.0, 16.4);
            painter.circle_filled(pt(12.0, 7.8), (s * 0.05).max(1.0), color);
        }
        Icon::Settings => {
            painter.circle_stroke(pt(12.0, 12.0), s * 0.145, st);
            painter.circle_stroke(pt(12.0, 12.0), s * 0.31, thin);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (ca, sa) = (a.cos(), a.sin());
                line(12.0 + ca * 7.2, 12.0 + sa * 7.2, 12.0 + ca * 9.8, 12.0 + sa * 9.8);
            }
        }
        Icon::Copy => {
            painter.rect_stroke(Rect::from_min_max(pt(8.5, 8.5), pt(19.2, 19.2)), 1.8, st);
            poly(&[(15.5, 8.5), (15.5, 5.0), (5.0, 5.0), (5.0, 15.5), (8.5, 15.5)]);
        }
        Icon::ExternalLink => {
            poly(&[(14.2, 5.0), (19.0, 5.0), (19.0, 9.8)]);
            line(11.0, 13.0, 18.8, 5.2);
            poly(&[(11.0, 6.5), (5.2, 6.5), (5.2, 18.8), (17.5, 18.8), (17.5, 13.0)]);
        }
        Icon::FolderLocate => {
            poly(&[(3.2, 7.2), (3.2, 18.2), (20.8, 18.2), (20.8, 9.0), (12.2, 9.0), (10.0, 6.5), (4.2, 6.5), (3.2, 7.2)]);
            painter.circle_filled(pt(12.0, 13.5), s * 0.08, color);
        }
        Icon::Trash => {
            line(4.5, 7.0, 19.5, 7.0);
            poly(&[(9.2, 7.0), (9.8, 4.5), (14.2, 4.5), (14.8, 7.0)]);
            poly(&[(6.5, 7.0), (7.4, 19.2), (16.6, 19.2), (17.5, 7.0)]);
            line(10.2, 10.5, 10.5, 16.0);
            line(13.8, 10.5, 13.5, 16.0);
        }
        Icon::Fullscreen => {
            poly(&[(4.5, 9.2), (4.5, 4.5), (9.2, 4.5)]);
            poly(&[(14.8, 4.5), (19.5, 4.5), (19.5, 9.2)]);
            poly(&[(4.5, 14.8), (4.5, 19.5), (9.2, 19.5)]);
            poly(&[(14.8, 19.5), (19.5, 19.5), (19.5, 14.8)]);
        }
        Icon::ExitFullscreen => {
            poly(&[(9.2, 4.5), (9.2, 9.2), (4.5, 9.2)]);
            poly(&[(19.5, 9.2), (14.8, 9.2), (14.8, 4.5)]);
            poly(&[(4.5, 14.8), (9.2, 14.8), (9.2, 19.5)]);
            poly(&[(14.8, 19.5), (14.8, 14.8), (19.5, 14.8)]);
        }
        Icon::Close => {
            line(6.2, 6.2, 17.8, 17.8);
            line(17.8, 6.2, 6.2, 17.8);
        }
        Icon::Search => {
            painter.circle_stroke(pt(10.6, 10.6), s * 0.25, st);
            line(15.2, 15.2, 19.5, 19.5);
        }
        Icon::Refresh => {
            poly(&[(18.5, 10.5), (17.2, 6.8), (13.5, 5.2), (8.8, 6.0), (5.8, 9.5), (5.8, 14.5), (8.8, 18.0), (14.0, 18.8), (17.8, 16.2)]);
            poly(&[(14.5, 10.2), (19.0, 10.8), (19.2, 6.2)]);
        }
        Icon::ShieldLock => {
            poly(&[(12.0, 3.8), (19.0, 6.6), (18.5, 13.5), (12.0, 19.8), (5.5, 13.5), (5.0, 6.6), (12.0, 3.8)]);
            poly(&[(9.2, 11.8), (11.2, 13.8), (15.2, 9.5)]);
        }
        Icon::Clipboard => {
            painter.rect_stroke(Rect::from_min_max(pt(5.5, 5.5), pt(18.5, 19.8)), 2.0, st);
            painter.rect_filled(Rect::from_min_max(pt(9.0, 3.8), pt(15.0, 7.2)), 1.5, color);
        }
        Icon::Sun => {
            painter.circle_stroke(pt(12.0, 12.0), s * 0.18, st);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (ca, sa) = (a.cos(), a.sin());
                line(12.0 + ca * 7.4, 12.0 + sa * 7.4, 12.0 + ca * 9.8, 12.0 + sa * 9.8);
            }
        }
        Icon::Moon => {
            poly(&[(16.8, 15.6), (13.2, 17.5), (8.8, 16.5), (6.4, 12.8), (7.2, 8.2), (10.5, 5.6), (10.0, 9.8), (12.6, 13.6), (16.8, 15.6)]);
        }
        Icon::Keyboard => {
            painter.rect_stroke(Rect::from_min_max(pt(3.0, 6.2), pt(21.0, 17.8)), 2.2, st);
            for x in [6.5, 10.0, 13.5, 17.0] {
                painter.circle_filled(pt(x, 10.0), (s * 0.045).max(1.0), color);
            }
            line(7.5, 14.2, 16.5, 14.2);
        }
        Icon::SidebarToggle => {
            painter.rect_stroke(Rect::from_min_max(pt(3.5, 4.8), pt(20.5, 19.2)), 2.2, st);
            line(14.8, 4.8, 14.8, 19.2);
        }
        Icon::CloudUpload => {
            // 极简云朵外轮廓 + 中心上传箭头
            poly(&[
                (7.2, 17.5),
                (5.2, 17.5),
                (3.4, 15.8),
                (3.4, 13.0),
                (5.4, 11.2),
                (7.0, 11.0),
                (8.6, 7.6),
                (12.2, 6.4),
                (16.0, 7.8),
                (17.4, 11.2),
                (19.4, 11.8),
                (20.8, 13.8),
                (20.6, 16.2),
                (18.8, 17.5),
                (16.8, 17.5),
            ]);
            line(12.0, 19.5, 12.0, 12.2);
            poly(&[(9.2, 14.8), (12.0, 12.0), (14.8, 14.8)]);
        }
        Icon::Link => {
            poly(&[
                (10.0, 14.0),
                (8.2, 15.8),
                (5.4, 15.8),
                (4.2, 14.6),
                (4.2, 11.8),
                (6.8, 9.2),
                (9.6, 9.2),
                (10.8, 10.4),
            ]);
            poly(&[
                (14.0, 10.0),
                (15.8, 8.2),
                (18.6, 8.2),
                (19.8, 9.4),
                (19.8, 12.2),
                (17.2, 14.8),
                (14.4, 14.8),
                (13.2, 13.6),
            ]);
            line(9.5, 14.5, 14.5, 9.5);
        }
    }
}

/// 纯图标按钮（默认温润无蓝框；激活态仅用柔和中性亮底+高对比图标，避免蓝框泛滥）。
pub fn icon_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    size: Vec2,
    icon_px: f32,
    enabled: bool,
    active: bool,
    tooltip: &str,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let (bg, fg) = if !enabled {
            (Color32::TRANSPARENT, p.text_muted)
        } else if active {
            (p.surface_hover, p.text_primary)
        } else if resp.is_pointer_button_down_on() {
            (p.surface_active, p.text_primary)
        } else if resp.hovered() {
            (p.surface_hover, p.text_primary)
        } else {
            (Color32::TRANSPARENT, p.text_secondary)
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
        }
        let icon_rect = Rect::from_center_size(rect.center(), vec2(icon_px, icon_px));
        paint_icon(ui.painter(), icon_rect, icon, fg);
    }
    if resp.clicked() {
        ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
    }
    crate::tooltip::hover_tip(&resp, tooltip);
    resp
}

/// 图标 + 文字紧凑按钮（可选右侧下拉箭头，绝不使用 Unicode `▾`）。
#[allow(clippy::too_many_arguments)]
pub fn icon_text_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Option<Icon>,
    text: &str,
    dropdown: bool,
    enabled: bool,
    active: bool,
    subtle: bool,
    tooltip: &str,
) -> Response {
    let font = FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, p.text_primary);
    let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
    let gap_l = if icon.is_some() && !text.is_empty() { 5.0 } else { 0.0 };
    let chev_w = if dropdown { 12.0 } else { 0.0 };
    let gap_r = if dropdown { 3.0 } else { 0.0 };
    let pad_x = 9.0;
    let total_w = pad_x * 2.0 + icon_w + gap_l + galley.size().x + gap_r + chev_w;
    let h = 28.0;

    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, h), sense);
    if ui.is_rect_visible(rect) {
        let (bg, fg, stroke) = if !enabled {
            (
                if subtle { Color32::TRANSPARENT } else { p.surface.linear_multiply(0.55) },
                p.text_muted,
                if subtle { Stroke::NONE } else { Stroke::new(1.0, p.hairline) },
            )
        } else if active {
            (p.accent_soft, p.accent_text, Stroke::new(1.0, p.accent))
        } else if resp.is_pointer_button_down_on() {
            (p.surface_active, p.text_primary, Stroke::new(1.0, p.border))
        } else if resp.hovered() {
            (p.surface_hover, p.text_primary, Stroke::new(1.0, p.border))
        } else if subtle {
            (Color32::TRANSPARENT, p.text_secondary, Stroke::NONE)
        } else {
            (p.surface, p.text_primary, Stroke::new(1.0, p.hairline))
        };

        if bg != Color32::TRANSPARENT || stroke != Stroke::NONE {
            ui.painter().rect(rect, Rounding::same(6.0), bg, stroke);
        }

        let mut x = rect.min.x + pad_x;
        let cy = rect.center().y;
        if let Some(ic) = icon {
            let ir = Rect::from_center_size(pos2(x + icon_w * 0.5, cy), vec2(15.0, 15.0));
            paint_icon(ui.painter(), ir, ic, fg);
            x += icon_w + gap_l;
        }
        if !text.is_empty() {
            ui.painter().text(
                pos2(x, cy),
                Align2::LEFT_CENTER,
                text,
                FontId::proportional(12.5),
                fg,
            );
            x += galley.size().x + gap_r;
        }
        if dropdown {
            let cr = Rect::from_center_size(pos2(x + chev_w * 0.5, cy), vec2(12.0, 12.0));
            paint_icon(ui.painter(), cr, Icon::ChevronDown, if enabled { p.text_secondary } else { p.text_muted });
        }
    }
    if resp.clicked() {
        ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
    }
    crate::tooltip::hover_tip(&resp, tooltip);
    resp
}

/// 全局唯一主色 Accent 主操作按钮（精致胶囊 + 顶部微高光边，用于顶栏「截图」）。
pub fn primary_action_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    text: &str,
    enabled: bool,
    tooltip: &str,
) -> Response {
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE);
    let total_w = 11.0 * 2.0 + 14.5 + 6.0 + galley.size().x;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, 28.0), sense);
    if ui.is_rect_visible(rect) {
        let (bg, fg) = if !enabled {
            (p.surface, p.text_muted)
        } else if resp.is_pointer_button_down_on() {
            (p.accent.linear_multiply(0.86), Color32::WHITE)
        } else if resp.hovered() {
            (p.accent_hover, Color32::WHITE)
        } else {
            (p.accent, Color32::WHITE)
        };
        ui.painter().rect_filled(rect, Rounding::same(7.0), bg);
        let cy = rect.center().y;
        let ir = Rect::from_center_size(pos2(rect.min.x + 11.0 + 7.25, cy), vec2(14.5, 14.5));
        paint_icon(ui.painter(), ir, icon, fg);
        ui.painter().text(
            pos2(rect.min.x + 11.0 + 14.5 + 6.0, cy),
            Align2::LEFT_CENTER,
            text,
            font,
            fg,
        );
    }
    if resp.clicked() {
        ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
    }
    crate::tooltip::hover_tip(&resp, tooltip);
    resp
}
