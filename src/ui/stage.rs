//! 中心影院舞台：
//! - 播放态：精确同步 Win32 VideoHost 物理像素矩形；错误态展示可操作恢复入口
//! - 空状态：品牌徽标、快捷打开三入口、最近打开历史列表（无废话堆砌）
//! - 拖拽悬停：全舞台柔蓝响应边框提示

use crate::config::{save_config, HwDecodeMode};
use crate::icons::{icon_button, icon_text_button, paint_icon, Icon};
use crate::theme::Palette;
use crate::ui::{truncate_chars, ActiveModal, DiscSnapApp};
use crate::vlc::PlayerState;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, Rounding, Sense,
    Stroke, Ui,
};
use std::path::PathBuf;

pub fn show(app: &mut DiscSnapApp, ctx: &egui::Context) {
    let p = app.palette;
    let has_disc = app.active_disc().is_some();
    let is_error = has_disc && app.snap.state == PlayerState::Error;
    let is_hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());

    egui::CentralPanel::default()
        .frame(egui::Frame::none().fill(if has_disc && !is_error {
            p.stage_bg
        } else {
            p.empty_bg
        }))
        .show(ctx, |ui| {
            let rect = ui.max_rect();

            if has_disc && !is_error {
                if let Some(ref mut host) = app.host {
                    let screen = ctx.screen_rect();
                    let (cw, ch) = host.client_size();
                    let sx = cw as f32 / screen.width().max(1.0);
                    let sy = ch as f32 / screen.height().max(1.0);
                    let x = ((rect.min.x * sx).round() as i32).clamp(0, cw.saturating_sub(1));
                    let y = ((rect.min.y * sy).round() as i32).clamp(0, ch.saturating_sub(1));
                    let w = ((rect.width() * sx).round() as i32).clamp(1, (cw - x).max(1));
                    let h = ((rect.height() * sy).round() as i32).clamp(1, (ch - y).max(1));
                    host.set_disc_active(!is_hovering_files);
                    host.set_modal_occluded(app.modal != ActiveModal::None);
                    host.sync_rect(x, y, w, h);
                }
            } else {
                if let Some(ref mut host) = app.host {
                    host.set_disc_active(false);
                }
                if is_error {
                    show_error_stage(app, ctx, ui, &p);
                } else {
                    show_empty_stage(app, ui, &p);
                }
            }

            // 拖入文件/文件夹悬停高亮遮罩
            if is_hovering_files {
                let inner = rect.shrink(14.0);
                ui.painter()
                    .rect_filled(rect, Rounding::ZERO, p.overlay_scrim);
                ui.painter().rect_stroke(
                    inner,
                    Rounding::same(12.0),
                    Stroke::new(2.0, p.accent),
                );
                let c = rect.center();
                let icon_r = Rect::from_center_size(pos2(c.x, c.y - 20.0), vec2(38.0, 38.0));
                paint_icon(ui.painter(), icon_r, Icon::Disc, p.accent);
                ui.painter().text(
                    pos2(c.x, c.y + 18.0),
                    Align2::CENTER_CENTER,
                    "松开以加载原盘目录、多盘合集或 ISO 镜像",
                    FontId::proportional(14.0),
                    Color32::WHITE,
                );
            }
        });
}

fn show_error_stage(app: &mut DiscSnapApp, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
    let disc_name = app
        .active_disc()
        .map(|d| d.name.clone())
        .unwrap_or_default();

    ui.allocate_ui_with_layout(
        ui.available_size(),
        Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            ui.vertical_centered(|ui| {
                let (ir, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                paint_icon(ui.painter(), ir, Icon::Disc, p.danger);
                ui.add_space(10.0);
                ui.label(
                    RichText::new("原盘播放失败")
                        .size(16.0)
                        .color(p.text_primary)
                        .strong(),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(truncate_chars(&disc_name, 56))
                        .size(12.5)
                        .color(p.text_secondary),
                );
                ui.add_space(16.0);

                ui.horizontal(|ui| {
                    let next_reg = match app.cfg.bluray_region.as_str() {
                        "A" => "B",
                        "B" => "C",
                        _ => "A",
                    };
                    if icon_text_button(
                        ui,
                        p,
                        Some(Icon::Refresh),
                        "重试",
                        false,
                        true,
                        false,
                        false,
                        "重新加载当前原盘",
                    )
                    .clicked()
                    {
                        app.activate_disc_index(app.active_disc_idx);
                    }
                    if icon_text_button(
                        ui,
                        p,
                        Some(Icon::Disc),
                        &format!("切换区域 {next_reg}"),
                        false,
                        true,
                        false,
                        false,
                        "欧版/德版/意版原盘请尝试 B 区",
                    )
                    .clicked()
                    {
                        let mut c = app.cfg.clone();
                        c.bluray_region = next_reg.to_string();
                        app.reload_engine_with_cfg(c, ctx);
                    }
                    if app.cfg.hw_decode != HwDecodeMode::Software
                        && icon_text_button(
                            ui,
                            p,
                            Some(Icon::Settings),
                            "切换软件解码",
                            false,
                            true,
                            false,
                            false,
                            "关闭硬件加速以提高特殊原盘兼容性",
                        )
                        .clicked()
                    {
                        let mut c = app.cfg.clone();
                        c.hw_decode = HwDecodeMode::Software;
                        app.reload_engine_with_cfg(c, ctx);
                    }
                });
            });
        },
    );
}

fn show_empty_stage(app: &mut DiscSnapApp, ui: &mut Ui, p: &Palette) {
    let mut open_recent: Option<PathBuf> = None;
    let mut remove_recent: Option<usize> = None;
    let avail = ui.available_size();
    let content_w = avail.x.min(540.0).max(320.0);

    ui.vertical_centered(|ui| {
        let top_pad = ((avail.y - 360.0) * 0.38).clamp(28.0, 140.0);
        ui.add_space(top_pad);

        // 品牌 Logo + 简洁标题
        if let Some(ref logo) = app.brand_logo {
            ui.add(
                egui::Image::new((logo.id(), vec2(60.0, 60.0))).rounding(Rounding::same(14.0)),
            );
            ui.add_space(12.0);
        }

        ui.label(
            RichText::new("BDMenuSnap")
                .size(22.0)
                .color(p.text_primary)
                .strong(),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("拖入 BDMV / VIDEO_TS / 多盘合集 / ISO")
                .size(12.5)
                .color(p.text_secondary),
        );

        ui.add_space(18.0);

        // 快捷入口三件套（测量三按钮总宽精确水平居中）
        let btn_font = FontId::proportional(12.5);
        let btn_labels = ["打开原盘文件夹", "打开 ISO / 视频", "剪贴板路径"];
        let group_w: f32 = btn_labels
            .iter()
            .map(|lbl| {
                let gw = ui
                    .painter()
                    .layout_no_wrap((*lbl).to_string(), btn_font.clone(), p.text_primary)
                    .size()
                    .x;
                // 与 icon_text_button 内部宽度公式对齐：pad_x*2(18) + icon_w(15) + gap(5) + text
                18.0 + 15.0 + 5.0 + gw
            })
            .sum::<f32>()
            + 8.0 * 2.0;
        let pad_left = ((content_w - group_w) * 0.5).max(0.0);
        ui.allocate_ui_with_layout(
            vec2(content_w, 30.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                if pad_left > 0.5 {
                    ui.add_space(pad_left);
                }
                ui.spacing_mut().item_spacing.x = 8.0;
                if icon_text_button(
                    ui,
                    p,
                    Some(Icon::FolderOpen),
                    "打开原盘文件夹",
                    false,
                    true,
                    false,
                    false,
                    "支持单盘、嵌套 BDROM / DVD_VIDEO 与多盘合集 (Ctrl+Shift+O)",
                )
                .clicked()
                {
                    app.pick_open_folder();
                }
                if icon_text_button(
                    ui,
                    p,
                    Some(Icon::Disc),
                    "打开 ISO / 视频",
                    false,
                    true,
                    false,
                    false,
                    "自动识别 BD-ISO 与 DVD-ISO (Ctrl+O)",
                )
                .clicked()
                {
                    app.pick_open_file(None);
                }
                if icon_text_button(
                    ui,
                    p,
                    Some(Icon::Clipboard),
                    "剪贴板路径",
                    false,
                    true,
                    false,
                    false,
                    "从剪贴板路径直接打开 (Ctrl+V)",
                )
                .clicked()
                {
                    app.open_from_clipboard_path();
                }
            },
        );

        // 最近打开列表（无外框套娃，纯清爽行）
        if !app.cfg.recent_discs.is_empty() {
            ui.add_space(26.0);
            ui.allocate_ui(vec2(content_w, 220.0), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("最近打开")
                            .size(11.5)
                            .color(p.text_muted)
                            .strong(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let eng = format!(
                            "VLC {} · {}",
                            app.engine_version,
                            if app.bdj_ready { "BD-J 就绪" } else { "无 JRE" }
                        );
                        ui.label(RichText::new(eng).monospace().size(11.0).color(p.text_muted));
                    });
                });
                ui.add_space(4.0);
                crate::ui::side_panel::draw_hsep(ui, p.hairline);
                ui.add_space(4.0);

                for (idx, item) in app.cfg.recent_discs.iter().take(6).enumerate() {
                    let row_w = ui.available_width();
                    ui.allocate_ui_with_layout(
                        vec2(row_w, 30.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let (rect, resp) =
                                ui.allocate_exact_size(vec2((row_w - 28.0).max(80.0), 30.0), Sense::click());
                        if ui.is_rect_visible(rect) {
                            if resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    Rounding::same(6.0),
                                    p.surface_hover,
                                );
                            }
                            let badge = if item.is_uhd {
                                format!("{} · UHD", item.badge)
                            } else {
                                item.badge.clone()
                            };
                            let b_galley = ui.painter().layout_no_wrap(
                                badge.clone(),
                                FontId::monospace(10.0),
                                p.text_secondary,
                            );
                            let bw = b_galley.size().x + 10.0;
                            let b_rect = Rect::from_min_size(
                                pos2(rect.min.x + 6.0, rect.center().y - 9.0),
                                vec2(bw, 18.0),
                            );
                            ui.painter()
                                .rect_filled(b_rect, Rounding::same(4.0), p.surface);
                            ui.painter().text(
                                b_rect.center(),
                                Align2::CENTER_CENTER,
                                badge,
                                FontId::monospace(10.0),
                                p.text_secondary,
                            );

                            let count_tag = if item.disc_count > 1 {
                                format!(" ({}盘)", item.disc_count)
                            } else {
                                String::new()
                            };
                            let title = format!("{}{count_tag}", item.name);
                            let title_clip = Rect::from_min_max(
                                pos2(b_rect.max.x + 6.0, rect.min.y),
                                pos2((rect.max.x - 6.0).max(b_rect.max.x + 24.0), rect.max.y),
                            );
                            ui.painter().with_clip_rect(title_clip).text(
                                pos2(b_rect.max.x + 8.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                title,
                                FontId::proportional(12.5),
                                p.text_primary,
                            );
                        }
                        if resp.clicked() {
                            open_recent = Some(PathBuf::from(&item.path));
                        }
                        crate::tooltip::hover_tip(&resp, &item.path);

                        if icon_button(
                            ui,
                            p,
                            Icon::Close,
                            vec2(22.0, 22.0),
                            11.0,
                            true,
                            false,
                            "从最近列表移除",
                        )
                        .clicked()
                        {
                            remove_recent = Some(idx);
                        }
                    });
                }
            });
        }
    });

    if let Some(p_open) = open_recent {
        app.open_path(&p_open, None);
    }
    if let Some(idx) = remove_recent {
        if idx < app.cfg.recent_discs.len() {
            app.cfg.recent_discs.remove(idx);
            save_config(&app.cfg);
        }
    }
}
