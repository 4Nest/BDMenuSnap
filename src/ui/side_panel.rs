//! 右侧统一可折叠辅助工作台（296px）：
//! 顶部 2px 进度条 + 三标签切换「画廊」/「原盘」/「BDInfo」，零嵌套卡片与克制高信噪比布局。

use crate::bdinfo::{fmt_hms_ms, fmt_thousands, StreamKind};
use crate::disc::format_bytes;
use crate::icons::{icon_button, icon_text_button, paint_icon, Icon};
use crate::theme::Palette;
use crate::ui::{
    copy_image_file_async, fmt_secs, open_default_viewer, open_in_explorer, ActiveModal,
    DiscSnapApp, SideTab,
};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, Rounding, Sense,
    Stroke, Ui,
};
use std::fs;

pub fn show(app: &mut DiscSnapApp, ctx: &egui::Context) {
    let p = app.palette;

    egui::SidePanel::right("aux_panel")
        .exact_width(296.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::none()
                .fill(p.side_bg)
                .inner_margin(egui::Margin::same(0.0)),
        )
        .show(ctx, |ui| {
            let panel_rect = ui.max_rect();
            // 仅左缘 1px 细线
            ui.painter().line_segment(
                [
                    pos2(panel_rect.min.x, panel_rect.min.y),
                    pos2(panel_rect.min.x, panel_rect.max.y),
                ],
                Stroke::new(1.0, p.hairline),
            );

            // 顶部 2px 导出进度条
            if let Some(ref task) = app.export_task {
                let frac = (task.current as f32 / task.total.max(1) as f32).clamp(0.05, 1.0);
                let prog_rect = Rect::from_min_max(
                    panel_rect.min,
                    pos2(panel_rect.min.x + panel_rect.width() * frac, panel_rect.min.y + 2.0),
                );
                ui.painter().rect_filled(prog_rect, Rounding::ZERO, p.accent);
            }

            // 顶栏双标签头（36px）
            let header_rect = Rect::from_min_size(panel_rect.min, vec2(panel_rect.width(), 36.0));
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(header_rect), |ui| {
                ui.painter().line_segment(
                    [
                        pos2(header_rect.min.x, header_rect.max.y),
                        pos2(header_rect.max.x, header_rect.max.y),
                    ],
                    Stroke::new(1.0, p.hairline),
                );
                egui::Frame::none()
                    .inner_margin(egui::Margin::symmetric(10.0, 0.0))
                    .show(ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.set_height(36.0);
                            ui.spacing_mut().item_spacing.x = 10.0;

                            let gal_lbl = if app.gallery.is_empty() {
                                "画廊".to_string()
                            } else {
                                format!("画廊 ({})", app.gallery.len())
                            };
                            if tab_button(ui, &p, &gal_lbl, app.side_tab == SideTab::Gallery).clicked() {
                                app.side_tab = SideTab::Gallery;
                            }
                            let disc_lbl = if app.disc_count() > 1 {
                                format!("原盘 ({})", app.disc_count())
                            } else {
                                "原盘".to_string()
                            };
                            if tab_button(ui, &p, &disc_lbl, app.side_tab == SideTab::Disc).clicked() {
                                app.side_tab = SideTab::Disc;
                            }
                            if tab_button(ui, &p, "BDInfo", app.side_tab == SideTab::BdInfo).clicked() {
                                app.side_tab = SideTab::BdInfo;
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if icon_button(
                                    ui,
                                    &p,
                                    Icon::FolderLocate,
                                    vec2(24.0, 24.0),
                                    14.0,
                                    true,
                                    false,
                                    "打开当前截图目录",
                                )
                                .clicked()
                                {
                                    let d = if app.active_disc().is_some() {
                                        app.current_shot_dir()
                                    } else {
                                        std::path::PathBuf::from(&app.cfg.shots_dir)
                                    };
                                    let _ = fs::create_dir_all(&d);
                                    open_in_explorer(&d);
                                }
                                if app.side_tab == SideTab::Gallery && !app.gallery.is_empty() {
                                    let tip = if app.batch_uploading {
                                        "正在批量上传图床..."
                                    } else {
                                        "一键上传全部画廊截图并复制链接"
                                    };
                                    if icon_button(
                                        ui,
                                        &p,
                                        Icon::CloudUpload,
                                        vec2(24.0, 24.0),
                                        14.0,
                                        !app.batch_uploading,
                                        app.batch_uploading,
                                        tip,
                                    )
                                    .clicked()
                                    {
                                        app.upload_all_shots();
                                    }
                                }
                            });
                        });
                    });
            });

            // 内容区
            let body_rect = Rect::from_min_max(
                pos2(panel_rect.min.x, header_rect.max.y + 1.0),
                panel_rect.max,
            );
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(body_rect), |ui| {
                egui::Frame::none()
                    .inner_margin(egui::Margin::symmetric(10.0, 10.0))
                    .show(ui, |ui| match app.side_tab {
                        SideTab::Gallery => show_gallery_tab(app, ui, &p),
                        SideTab::Disc => show_disc_tab(app, ctx, ui, &p),
                        SideTab::BdInfo => show_bdinfo_tab(app, ui, &p),
                    });
            });
        });
}

fn tab_button(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> egui::Response {
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), p.text_primary);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 4.0, 36.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fg = if active {
            p.text_primary
        } else if resp.hovered() {
            p.text_secondary
        } else {
            p.text_muted
        };
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
        if active {
            ui.painter().rect_filled(
                Rect::from_min_max(
                    pos2(rect.min.x, rect.max.y - 2.0),
                    pos2(rect.max.x, rect.max.y),
                ),
                Rounding::same(1.0),
                p.accent,
            );
        }
    }
    if resp.clicked() {
        ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
    }
    resp
}

fn show_gallery_tab(app: &mut DiscSnapApp, ui: &mut Ui, p: &Palette) {
    if app.gallery.is_empty() {
        ui.allocate_ui_with_layout(
            ui.available_size(),
            Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.vertical_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                    paint_icon(ui.painter(), ir, Icon::Camera, p.text_muted);
                    ui.add_space(8.0);
                    ui.label(RichText::new("暂无截图").size(13.0).color(p.text_secondary));
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("画面右键菜单或按 F12 无损截取")
                            .size(11.5)
                            .color(p.text_muted),
                    );
                });
            },
        );
        return;
    }

    let mut open_lightbox: Option<usize> = None;
    let mut open_external: Option<std::path::PathBuf> = None;
    let mut copy_path: Option<std::path::PathBuf> = None;
    let mut upload_req: Option<(std::path::PathBuf, bool)> = None;
    let mut locate_path: Option<std::path::PathBuf> = None;
    let mut delete_idx: Option<usize> = None;

    egui::ScrollArea::vertical()
        .id_salt("gallery_side_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            let item_w = ui.available_width();
            for (idx, shot) in app.gallery.iter().enumerate() {
                // 无嵌套轻盈流：顶部高清缩略图 + 底部单行信息与图标按钮 + 极细底线分隔
                let aspect = shot.texture.size()[1] as f32 / shot.texture.size()[0].max(1) as f32;
                let img_h = (item_w * aspect).clamp(90.0, 148.0);

                let img_resp = ui.add(
                    egui::Image::new((shot.texture.id(), vec2(item_w, img_h)))
                        .rounding(Rounding::same(6.0))
                        .sense(Sense::click()),
                );
                if img_resp.hovered() {
                    ui.painter().rect_stroke(
                        img_resp.rect,
                        Rounding::same(6.0),
                        Stroke::new(1.5, p.accent),
                    );
                }
                if img_resp.double_clicked() {
                    open_external = Some(shot.path.clone());
                } else if img_resp.clicked() {
                    open_lightbox = Some(idx);
                }
                crate::tooltip::hover_tip(
                    &img_resp,
                    &format!("{}\n单击灯箱放大 · 双击系统看图", shot.title),
                );

                ui.add_space(4.0);

                ui.allocate_ui_with_layout(
                    vec2(item_w, 24.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let meta_str = format!(
                            "{}×{} · {}",
                            shot.width,
                            shot.height,
                            format_bytes(shot.file_bytes)
                        );
                        ui.label(
                            RichText::new(meta_str)
                                .monospace()
                                .size(11.0)
                                .color(p.text_secondary),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if icon_button(
                            ui,
                            p,
                            Icon::Trash,
                            vec2(22.0, 22.0),
                            13.0,
                            true,
                            false,
                            "移入回收站",
                        )
                        .clicked()
                        {
                            delete_idx = Some(idx);
                        }
                        if icon_button(
                            ui,
                            p,
                            Icon::FolderLocate,
                            vec2(22.0, 22.0),
                            13.0,
                            true,
                            false,
                            "在资源管理器定位",
                        )
                        .clicked()
                        {
                            locate_path = Some(shot.path.clone());
                        }
                        if icon_button(
                            ui,
                            p,
                            Icon::ExternalLink,
                            vec2(22.0, 22.0),
                            13.0,
                            true,
                            false,
                            "系统看图打开",
                        )
                        .clicked()
                        {
                            open_external = Some(shot.path.clone());
                        }
                        if icon_button(
                            ui,
                            p,
                            Icon::Copy,
                            vec2(22.0, 22.0),
                            13.0,
                            true,
                            false,
                            "复制无损图到剪贴板",
                        )
                        .clicked()
                        {
                            copy_path = Some(shot.path.clone());
                        }
                        let is_uploading = app.uploading_shots.contains(&shot.path);
                        let uploaded_info = app.uploaded_shots.get(&shot.path);
                        let (up_icon, up_tip) = if is_uploading {
                            (Icon::CloudUpload, "正在上传至图床...".to_string())
                        } else if let Some(u) = uploaded_info {
                            (
                                Icon::Link,
                                format!(
                                    "已上传 ({}) · 点击复制链接\nShift+点击重新上传\n{}",
                                    u.provider.label(),
                                    u.direct_url
                                ),
                            )
                        } else {
                            (
                                Icon::CloudUpload,
                                format!(
                                    "一键上传图床 ({})",
                                    app.cfg.image_host_provider.label()
                                ),
                            )
                        };
                        let up_resp = icon_button(
                            ui,
                            p,
                            up_icon,
                            vec2(22.0, 22.0),
                            13.0,
                            !is_uploading,
                            uploaded_info.is_some(),
                            &up_tip,
                        );
                        if up_resp.clicked() {
                            let force = ui.input(|i| i.modifiers.shift);
                            upload_req = Some((shot.path.clone(), force));
                        }
                    });
                });

                ui.add_space(6.0);
                draw_hsep(ui, p.hairline);
                ui.add_space(8.0);
            }
        });

    if let Some(idx) = open_lightbox {
        app.open_modal(ActiveModal::Lightbox(idx));
    }
    if let Some(path) = open_external {
        open_default_viewer(&path);
    }
    if let Some(path) = copy_path {
        copy_image_file_async(path);
        app.set_toast("已复制到剪贴板", false, 2);
    }
    if let Some((path, force)) = upload_req {
        app.upload_shot(path, force);
    }
    if let Some(path) = locate_path {
        open_in_explorer(&path);
    }
    if let Some(idx) = delete_idx {
        app.delete_gallery_shot(idx);
    }
}

fn show_disc_tab(app: &mut DiscSnapApp, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
    let Some(disc) = app.active_disc().cloned() else {
        ui.allocate_ui_with_layout(
            ui.available_size(),
            Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.vertical_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                    paint_icon(ui.painter(), ir, Icon::Disc, p.text_muted);
                    ui.add_space(8.0);
                    ui.label(RichText::new("尚未加载原盘").size(13.0).color(p.text_secondary));
                });
            },
        );
        return;
    };

    let mut switch_to: Option<usize> = None;
    let mut trigger_export: Option<Option<std::collections::HashSet<String>>> = None;

    egui::ScrollArea::vertical()
        .id_salt("disc_side_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            // 1. 多盘合集切换列表
            if let Some(ref col) = app.collection {
                if col.discs.len() > 1 {
                    section_heading(ui, p, &format!("合集碟片 ({})", col.discs.len()));
                    ui.add_space(4.0);
                    for (i, d) in col.discs.iter().enumerate() {
                        let is_cur = i == app.active_disc_idx;
                        let row_w = ui.available_width();
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(row_w, 28.0), Sense::click());
                        if ui.is_rect_visible(rect) {
                            let bg = if is_cur {
                                p.accent_soft
                            } else if resp.hovered() {
                                p.surface_hover
                            } else {
                                Color32::TRANSPARENT
                            };
                            if bg != Color32::TRANSPARENT {
                                ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
                            }
                            let dot_c = pos2(rect.min.x + 10.0, rect.center().y);
                            ui.painter().circle_filled(
                                dot_c,
                                3.0,
                                if is_cur { p.accent } else { p.text_muted },
                            );
                            let badge = if d.is_uhd { "UHD" } else { d.kind.badge_label() };
                            let b_w = ui
                                .painter()
                                .layout_no_wrap(
                                    badge.to_string(),
                                    FontId::monospace(10.0),
                                    p.text_muted,
                                )
                                .size()
                                .x
                                .ceil();
                            ui.painter().text(
                                pos2(rect.max.x - 6.0, rect.center().y),
                                Align2::RIGHT_CENTER,
                                badge,
                                FontId::monospace(10.0),
                                if d.is_uhd { p.uhd } else { p.text_muted },
                            );
                            let text_clip = Rect::from_min_max(
                                pos2(rect.min.x + 18.0, rect.min.y),
                                pos2((rect.max.x - b_w - 12.0).max(rect.min.x + 28.0), rect.max.y),
                            );
                            ui.painter().with_clip_rect(text_clip).text(
                                pos2(rect.min.x + 20.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                &d.short_label,
                                FontId::proportional(12.0),
                                if is_cur {
                                    p.accent_text
                                } else {
                                    p.text_primary
                                },
                            );
                        }
                        if resp.clicked() && !is_cur {
                            switch_to = Some(i);
                        }
                        crate::tooltip::hover_tip(&resp, &d.root_path.display().to_string());
                    }
                    ui.add_space(12.0);
                    draw_hsep(ui, p.hairline);
                    ui.add_space(10.0);
                }
            }

            // 2. 原盘技术规格速览
            section_heading(ui, p, "原盘规格");
            ui.add_space(6.0);
            kv_row(ui, p, "类型", disc.kind.badge_label());
            if let Some(ref meta) = disc.bdmv_meta {
                if !meta.index_version.is_empty() {
                    let std_str = if meta.is_uhd {
                        format!("{} (UHD 4K)", meta.index_version)
                    } else {
                        meta.index_version.clone()
                    };
                    kv_row(ui, p, "规范", &std_str);
                }
                if !meta.video_codec.is_empty() {
                    kv_row(ui, p, "视频编码", &meta.video_codec);
                }
                if meta.main_duration_secs > 0.0 {
                    kv_row(ui, p, "主片时长", &fmt_secs(meta.main_duration_secs));
                }
                if meta.total_stream_bytes > 0 {
                    kv_row(ui, p, "流总大小", &format_bytes(meta.total_stream_bytes));
                }
                kv_row(ui, p, "播放列表", &format!("{} 个 MPLS", meta.playlist_count));
                if !meta.jars.is_empty() {
                    kv_row(
                        ui,
                        p,
                        "BD-J JAR",
                        &format!("{} ({})", meta.jars.len(), if app.bdj_ready { "JRE 就绪" } else { "缺 JRE" }),
                    );
                    let mouse_txt = match meta.bdj_mouse_capable {
                        Some(true) if !meta.bdj_engine_hint.is_empty() => {
                            format!("原生支持 ({})", meta.bdj_engine_hint)
                        }
                        Some(true) => "原生支持".to_string(),
                        Some(false) if !meta.bdj_engine_hint.is_empty() => {
                            format!("仅遥控键 ({})", meta.bdj_engine_hint)
                        }
                        Some(false) => "仅遥控键 (↑↓←→ + Enter)".to_string(),
                        None => "取决于原盘 Xlet 实现".to_string(),
                    };
                    kv_row(ui, p, "鼠标交互", &mouse_txt);
                }
                if let Some(lock_txt) = meta.region_lock.summary_label() {
                    let detail = if meta.region_lock.source.is_empty() {
                        lock_txt
                    } else {
                        format!("{lock_txt} ({})", meta.region_lock.source)
                    };
                    kv_row(ui, p, "区域限制", &detail);
                }
                if meta.has_aacs {
                    kv_row(ui, p, "AACS", "存在 AACS 目录");
                }
            }
            kv_row(
                ui,
                p,
                "解码 / 区域",
                &format!("{} · {} 区", app.cfg.hw_decode.label(), app.active_region),
            );

            // 3. HDMV IGS 菜单流清单（支持针对 350-IGS 盘勾选按需导出）
            if !app.igs_summary.is_empty() {
                ui.add_space(12.0);
                draw_hsep(ui, p.hairline);
                ui.add_space(10.0);

                let total_igs = app.igs_summary.len();
                section_heading(ui, p, &format!("HDMV IGS 菜单流 ({total_igs})"));
                ui.add_space(6.0);

                let busy = app.export_task.is_some();
                ui.horizontal(|ui| {
                    let sel_cnt = app.igs_selected.len();
                    if sel_cnt > 0 {
                        if icon_text_button(
                            ui,
                            p,
                            Some(Icon::Layers),
                            &format!("导出所选 ({sel_cnt})"),
                            false,
                            !busy,
                            true,
                            false,
                            "仅离线导出已勾选的 IGS 流",
                        )
                        .clicked()
                        {
                            trigger_export = Some(Some(app.igs_selected.clone()));
                        }
                    } else if icon_text_button(
                        ui,
                        p,
                        Some(Icon::Layers),
                        "导出全部",
                        false,
                        !busy,
                        false,
                        false,
                        "离线无损导出所有 IGS 菜单页",
                    )
                    .clicked()
                    {
                        trigger_export = Some(None);
                    }

                    if !app.igs_selected.is_empty() {
                        if icon_text_button(ui, p, None, "清空", false, true, false, true, "")
                            .clicked()
                        {
                            app.igs_selected.clear();
                        }
                    }
                });

                ui.add_space(6.0);
                for item in app.igs_summary.iter().take(80) {
                    let mut checked = app.igs_selected.contains(&item.clip_id);
                    let mode_tag = if item.is_in_mux { "in-mux" } else { "out" };
                    let bg_str = item
                        .bg_clip
                        .as_ref()
                        .map(|b| format!(" → {b}"))
                        .unwrap_or_default();
                    let label = format!(
                        "{}.m2ts{bg_str}  ({mode_tag}, {})",
                        item.clip_id,
                        format_bytes(item.file_size)
                    );
                    if ui
                        .checkbox(&mut checked, RichText::new(label).monospace().size(11.0))
                        .changed()
                    {
                        if checked {
                            app.igs_selected.insert(item.clip_id.clone());
                        } else {
                            app.igs_selected.remove(&item.clip_id);
                        }
                    }
                }
                if total_igs > 80 {
                    ui.label(
                        RichText::new(format!("… 其余 {} 个流已折叠", total_igs - 80))
                            .size(11.0)
                            .color(p.text_muted),
                    );
                }
            }
        });

    if let Some(idx) = switch_to {
        app.activate_disc_index(idx);
    }
    if let Some(only) = trigger_export {
        app.start_hdmv_export(ctx, only);
    }
}

fn show_bdinfo_tab(app: &mut DiscSnapApp, ui: &mut Ui, p: &Palette) {
    if app.active_disc().is_none() {
        ui.allocate_ui_with_layout(
            ui.available_size(),
            Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.vertical_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                    paint_icon(ui.painter(), ir, Icon::Info, p.text_muted);
                    ui.add_space(8.0);
                    ui.label(RichText::new("尚未加载蓝光原盘").size(13.0).color(p.text_secondary));
                });
            },
        );
        return;
    }

    if app.bdinfo_loading {
        ui.allocate_ui_with_layout(
            ui.available_size(),
            Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.add_space(8.0);
                    ui.label(RichText::new("正在解析 BDMV 轨道与码率...").size(12.0).color(p.text_secondary));
                });
            },
        );
        return;
    }

    let Some(report) = app.bdinfo_report.clone() else {
        let msg = app
            .bdinfo_err
            .as_deref()
            .unwrap_or("当前媒体不含 BDMV 目录结构（ISO 挂载或 DVD 暂不适用）");
        ui.allocate_ui_with_layout(
            ui.available_size(),
            Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.vertical_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                    paint_icon(ui.painter(), ir, Icon::Info, p.text_muted);
                    ui.add_space(8.0);
                    ui.label(RichText::new(msg).size(12.0).color(p.text_muted));
                });
            },
        );
        return;
    };

    if app.bdinfo_selected_pl >= report.playlists.len() {
        app.bdinfo_selected_pl = 0;
    }
    let sel_idx = app.bdinfo_selected_pl;

    let mut copy_job: Option<(String, &'static str)> = None;
    let mut open_detail_modal = false;

    // 顶部紧凑操作栏：详细视图（大窗）+ 一键复制摘要 / 完整报告 / OGM 章节
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if icon_text_button(
            ui,
            p,
            Some(Icon::Fullscreen),
            "详细视图",
            false,
            true,
            false,
            false,
            "打开专业 BDInfo 三栏工作台（播放列表 / 流文件 / 完整轨道规格表）",
        )
        .clicked()
        {
            open_detail_modal = true;
        }
        if icon_text_button(
            ui,
            p,
            Some(Icon::Copy),
            "摘要",
            false,
            true,
            false,
            true,
            "复制标准 PT 站 BDInfo Quick Summary 报告",
        )
        .clicked()
        {
            copy_job = Some((report.format_quick_summary(sel_idx), "已复制 BDInfo 摘要报告"));
        }
        if icon_text_button(
            ui,
            p,
            None,
            "完整",
            false,
            true,
            false,
            true,
            "复制含章节与 IG 流的完整 BDInfo 报告",
        )
        .clicked()
        {
            copy_job = Some((report.format_full_report(sel_idx), "已复制完整 BDInfo 报告"));
        }
        let has_ch = report
            .playlists
            .get(sel_idx)
            .map(|pl| !pl.chapters.is_empty())
            .unwrap_or(false);
        if icon_text_button(
            ui,
            p,
            None,
            "章节",
            false,
            has_ch,
            false,
            true,
            "复制 OGM 章节文本（MKVToolNix 兼容）",
        )
        .clicked()
        {
            copy_job = Some((report.format_ogm_chapters(sel_idx), "已复制 OGM 章节列表"));
        }
    });

    ui.add_space(8.0);
    draw_hsep(ui, p.hairline);
    ui.add_space(8.0);

    egui::ScrollArea::vertical()
        .id_salt("bdinfo_side_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            // 1. 光盘概览 + 原子流式特性徽章
            section_heading(ui, p, "光盘总览");
            ui.add_space(5.0);
            kv_row(ui, p, "片名", &report.disc_title);
            let exact_bytes_tip = format!(
                "{} bytes · {} 个 M2TS 流文件",
                fmt_thousands(report.disc_size_bytes),
                report.stream_count
            );
            kv_row_with_tip(
                ui,
                p,
                "光盘体积",
                &format!(
                    "{} ({} 流)",
                    format_bytes(report.disc_size_bytes),
                    report.stream_count
                ),
                Some(&exact_bytes_tip),
            );
            kv_row(
                ui,
                p,
                "规范 / 保护",
                &format!(
                    "{} · {}",
                    if report.index_version.is_empty() {
                        "BDMV"
                    } else {
                        &report.index_version
                    },
                    report.protection
                ),
            );
            if !report.region_hint.is_empty() {
                kv_row(ui, p, "区域检测", &report.region_hint);
            }

            if !report.extras_tags.is_empty() {
                ui.add_space(6.0);
                let badges: Vec<BadgeSpec<'_>> = report
                    .extras_tags
                    .iter()
                    .map(|tag| {
                        let (bg, fg) = extras_tag_colors(p, tag);
                        BadgeSpec {
                            text: tag.as_str(),
                            bg,
                            fg,
                        }
                    })
                    .collect();
                draw_badge_flow(ui, &badges, 10.5, 6.0, 2.5, 5.0, 5.0);
            }

            ui.add_space(10.0);
            draw_hsep(ui, p.hairline);
            ui.add_space(8.0);

            // 2. 播放列表（支持精简/全部切换，双击直达专业详细视图）
            let visible_indices: Vec<usize> = report
                .playlists
                .iter()
                .enumerate()
                .filter(|(idx, pl)| {
                    !app.bdinfo_hide_short
                        || *idx == sel_idx
                        || pl.is_main
                        || (!pl.is_loop_menu && pl.duration_secs >= 10.0)
                })
                .map(|(idx, _)| idx)
                .collect();

            ui.horizontal(|ui| {
                section_heading(
                    ui,
                    p,
                    &format!("播放列表 ({})", report.playlists.len()),
                );
                if report.playlists.len() > 10 {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let lbl = if app.bdinfo_hide_short { "显示全部" } else { "隐藏短片" };
                        if small_pill_toggle(ui, p, lbl, app.bdinfo_hide_short).clicked() {
                            app.bdinfo_hide_short = !app.bdinfo_hide_short;
                        }
                    });
                }
            });
            ui.add_space(4.0);

            let show_pl_count = visible_indices.len().min(16);
            for &i in visible_indices.iter().take(show_pl_count) {
                let pl = &report.playlists[i];
                let is_sel = i == sel_idx;
                let row_w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(vec2(row_w, 24.0), Sense::click());
                if ui.is_rect_visible(rect) {
                    let bg = if is_sel {
                        p.accent_soft
                    } else if resp.hovered() {
                        p.surface_hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(rect, Rounding::same(5.0), bg);
                    }
                    if is_sel {
                        let bar = Rect::from_min_max(
                            pos2(rect.min.x, rect.min.y + 4.0),
                            pos2(rect.min.x + 2.5, rect.max.y - 4.0),
                        );
                        ui.painter().rect_filled(bar, Rounding::same(1.5), p.accent);
                    }
                    let right_meta = if pl.total_bitrate_kbps > 0 {
                        format!(
                            "{} · {:.1}M",
                            fmt_secs(pl.duration_secs),
                            pl.total_bitrate_kbps as f64 / 1000.0
                        )
                    } else {
                        fmt_secs(pl.duration_secs)
                    };
                    let rm_font = FontId::monospace(10.5);
                    let rm_w = ui
                        .painter()
                        .layout_no_wrap(right_meta.clone(), rm_font.clone(), p.text_muted)
                        .size()
                        .x
                        .ceil();
                    ui.painter().text(
                        pos2(rect.max.x - 6.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        right_meta,
                        rm_font,
                        p.text_muted,
                    );

                    let name_font = FontId::monospace(11.0);
                    let name_galley = ui.painter().layout_no_wrap(
                        pl.name.clone(),
                        name_font.clone(),
                        if is_sel { p.accent_text } else { p.text_primary },
                    );
                    let name_x = rect.min.x + 8.0;
                    let max_left_x = (rect.max.x - rm_w - 10.0).max(name_x + 40.0);
                    let name_clip = Rect::from_min_max(
                        pos2(name_x, rect.min.y),
                        pos2(max_left_x, rect.max.y),
                    );
                    ui.painter().with_clip_rect(name_clip).galley(
                        pos2(name_x, rect.center().y - name_galley.size().y * 0.5),
                        name_galley.clone(),
                        Color32::TRANSPARENT,
                    );

                    // 主片胶囊徽标
                    if pl.is_main {
                        let pill_x = name_x + name_galley.size().x + 5.0;
                        let pill_w = 28.0;
                        if pill_x + pill_w <= max_left_x {
                            let pill_r = Rect::from_center_size(
                                pos2(pill_x + pill_w * 0.5, rect.center().y),
                                vec2(pill_w, 15.0),
                            );
                            ui.painter().rect_filled(
                                pill_r,
                                Rounding::same(3.0),
                                if is_sel { p.accent } else { p.accent_soft },
                            );
                            ui.painter().text(
                                pill_r.center(),
                                Align2::CENTER_CENTER,
                                "主片",
                                FontId::proportional(9.5),
                                if is_sel { Color32::WHITE } else { p.accent_text },
                            );
                        }
                    }
                }
                if resp.clicked() {
                    app.bdinfo_selected_pl = i;
                }
                if resp.double_clicked() {
                    app.bdinfo_selected_pl = i;
                    open_detail_modal = true;
                }
                crate::tooltip::hover_tip(
                    &resp,
                    &format!(
                        "{} (Group {}) · {} · {} 段 · {:.2} Mbps · 双击展开详细视图",
                        pl.name,
                        pl.group,
                        format_bytes(pl.total_bytes),
                        pl.segments.len(),
                        pl.total_bitrate_kbps as f64 / 1000.0
                    ),
                );
            }
            if visible_indices.len() > show_pl_count {
                ui.add_space(2.0);
                let more = ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "… 其余 {} 个播放列表（点击在详细视图查看全部）",
                            visible_indices.len() - show_pl_count
                        ))
                        .size(10.5)
                        .color(p.accent_text),
                    )
                    .sense(Sense::click()),
                );
                if more.clicked() {
                    open_detail_modal = true;
                }
            }

            // 3. 选中播放列表的轨道明细
            if let Some(pl) = report.playlists.get(sel_idx) {
                ui.add_space(10.0);
                draw_hsep(ui, p.hairline);
                ui.add_space(8.0);

                section_heading(
                    ui,
                    p,
                    &format!(
                        "{} · {} · {:.2} Mbps",
                        pl.name,
                        format_bytes(pl.total_bytes),
                        pl.total_bitrate_kbps as f64 / 1000.0
                    ),
                );
                ui.add_space(6.0);

                if !pl.videos.is_empty() {
                    sub_label(ui, p, &format!("视频 ({})", pl.videos.len()));
                    for v in &pl.videos {
                        let (bar_col, title_col) =
                            if v.kind == StreamKind::DolbyVisionEl || !v.hdr_tags.is_empty() {
                                (p.uhd, p.uhd)
                            } else {
                                (p.accent, p.text_primary)
                            };
                        stream_row(
                            ui,
                            p,
                            &v.codec,
                            &format!("0x{:04X}", v.pid),
                            &v.description,
                            bar_col,
                            title_col,
                        );
                    }
                    ui.add_space(4.0);
                }

                if !pl.audios.is_empty() {
                    sub_label(ui, p, &format!("音轨 ({})", pl.audios.len()));
                    for a in &pl.audios {
                        let title = format!("{} · {}", a.language_name, a.codec);
                        let (bar_col, title_col) = if a.is_atmos || a.is_dtsx {
                            (p.success, p.success)
                        } else {
                            (p.accent_text, p.text_primary)
                        };
                        stream_row(
                            ui,
                            p,
                            &title,
                            &format!("0x{:04X}", a.pid),
                            &a.description,
                            bar_col,
                            title_col,
                        );
                    }
                    ui.add_space(4.0);
                }

                if !pl.subtitles.is_empty() {
                    sub_label(ui, p, &format!("字幕 ({})", pl.subtitles.len()));
                    let labels: Vec<String> = pl
                        .subtitles
                        .iter()
                        .map(|s| format!("{} (0x{:04X})", s.language_name, s.pid))
                        .collect();
                    let badges: Vec<BadgeSpec<'_>> = labels
                        .iter()
                        .map(|lbl| BadgeSpec {
                            text: lbl.as_str(),
                            bg: p.surface,
                            fg: p.text_secondary,
                        })
                        .collect();
                    draw_badge_flow(ui, &badges, 10.5, 5.5, 2.0, 4.0, 4.0);
                    ui.add_space(6.0);
                }

                if !pl.ig_streams.is_empty() {
                    sub_label(ui, p, &format!("IG 菜单流 ({})", pl.ig_streams.len()));
                    for ig in &pl.ig_streams {
                        let lbl = format!("{} · 0x{:04X}", ig.language_name, ig.pid);
                        ui.label(
                            RichText::new(lbl)
                                .monospace()
                                .size(11.0)
                                .color(p.text_secondary),
                        );
                    }
                    ui.add_space(6.0);
                }

                if !pl.segments.is_empty() {
                    sub_label(ui, p, &format!("片段文件 ({} M2TS)", pl.segments.len()));
                    let seg_show = pl.segments.len().min(12);
                    for seg in pl.segments.iter().take(seg_show) {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{}.m2ts", seg.clip_id))
                                    .monospace()
                                    .size(11.0)
                                    .color(p.text_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {}",
                                        fmt_secs(seg.duration_secs),
                                        format_bytes(seg.file_bytes)
                                    ))
                                    .monospace()
                                    .size(10.5)
                                    .color(p.text_muted),
                                );
                            });
                        });
                    }
                    if pl.segments.len() > seg_show {
                        ui.label(
                            RichText::new(format!(
                                "… 其余 {} 个分段已折叠",
                                pl.segments.len() - seg_show
                            ))
                            .size(10.5)
                            .color(p.text_muted),
                        );
                    }
                    ui.add_space(6.0);
                }

                if !pl.chapters.is_empty() {
                    let ch_icon = if app.bdinfo_show_chapters {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    };
                    if icon_text_button(
                        ui,
                        p,
                        Some(ch_icon),
                        &format!("章节 ({})", pl.chapters.len()),
                        false,
                        true,
                        false,
                        true,
                        "展开或折叠精确章节时间码",
                    )
                    .clicked()
                    {
                        app.bdinfo_show_chapters = !app.bdinfo_show_chapters;
                    }
                    if app.bdinfo_show_chapters {
                        ui.add_space(3.0);
                        for ch in &pl.chapters {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("#{:02}", ch.index))
                                        .monospace()
                                        .size(10.5)
                                        .color(p.text_muted),
                                );
                                ui.label(
                                    RichText::new(fmt_hms_ms(ch.time_secs))
                                        .monospace()
                                        .size(11.0)
                                        .color(p.text_primary),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(fmt_secs(ch.duration_secs))
                                            .monospace()
                                            .size(10.5)
                                            .color(p.text_muted),
                                    );
                                });
                            });
                        }
                    }
                }
            }
        });

    if open_detail_modal {
        app.open_modal(ActiveModal::BdInfo);
    }
    if let Some((text, toast)) = copy_job {
        app.copy_text_to_clipboard(text, toast);
    }
}

pub(crate) struct BadgeSpec<'a> {
    pub text: &'a str,
    pub bg: Color32,
    pub fg: Color32,
}

/// 特性徽章语义配色（视频 HDR 紫、对象全景声青绿、BD-J / 3D 电蓝）。
pub(crate) fn extras_tag_colors(p: &Palette, tag: &str) -> (Color32, Color32) {
    match tag {
        "Ultra HD" | "Dolby Vision" | "HDR10+" | "HDR10" => (p.uhd_bg, p.uhd),
        "Dolby Atmos" | "DTS:X" => (p.success_bg, p.success),
        "BD-Java" | "Blu-ray 3D" => (p.bdj_bg, p.bdj),
        _ => (p.surface, p.text_secondary),
    }
}

/// 确定性流式徽章分行算法：每枚徽章作为不可拆分原子块，放不下时整枚换到下一行。
pub(crate) fn plan_badge_rows(widths: &[f32], max_width: f32, gap_x: f32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut cur_row: Vec<usize> = Vec::new();
    let mut cur_w = 0.0f32;
    for (idx, &w) in widths.iter().enumerate() {
        let next_w = if cur_row.is_empty() {
            w
        } else {
            cur_w + gap_x + w
        };
        if !cur_row.is_empty() && next_w > max_width + 0.5 {
            rows.push(std::mem::take(&mut cur_row));
            cur_row.push(idx);
            cur_w = w;
        } else {
            cur_row.push(idx);
            cur_w = next_w;
        }
    }
    if !cur_row.is_empty() {
        rows.push(cur_row);
    }
    rows
}

/// 原子流式单行徽章排版：彻底杜绝 egui `horizontal_wrapped` 内嵌 `Frame` 导致的折字与竖排塌陷。
pub(crate) fn draw_badge_flow(
    ui: &mut Ui,
    items: &[BadgeSpec<'_>],
    font_size: f32,
    pad_x: f32,
    pad_y: f32,
    gap_x: f32,
    gap_y: f32,
) {
    if items.is_empty() {
        return;
    }
    let max_w = ui.available_width().max(64.0);
    let font = FontId::monospace(font_size);

    let mut galleys = Vec::with_capacity(items.len());
    let mut widths = Vec::with_capacity(items.len());
    let mut max_text_h = 12.0f32;
    for item in items {
        let g = ui
            .painter()
            .layout_no_wrap(item.text.to_string(), font.clone(), item.fg);
        max_text_h = max_text_h.max(g.size().y);
        let pill_w = (g.size().x + pad_x * 2.0).ceil().min(max_w);
        widths.push(pill_w);
        galleys.push(g);
    }

    let row_h = (max_text_h + pad_y * 2.0).ceil();
    let rows = plan_badge_rows(&widths, max_w, gap_x);
    let total_h =
        rows.len() as f32 * row_h + rows.len().saturating_sub(1) as f32 * gap_y;

    let (area_rect, _) = ui.allocate_exact_size(vec2(max_w, total_h), Sense::hover());
    if !ui.is_rect_visible(area_rect) {
        return;
    }

    let painter = ui.painter();
    for (r_idx, row) in rows.iter().enumerate() {
        let y = area_rect.min.y + r_idx as f32 * (row_h + gap_y);
        let mut x = area_rect.min.x;
        for &idx in row {
            let w = widths[idx];
            let rect = Rect::from_min_size(pos2(x, y), vec2(w, row_h));
            painter.rect_filled(rect, Rounding::same(4.0), items[idx].bg);
            let g = &galleys[idx];
            let text_pos = pos2(
                rect.min.x + pad_x,
                rect.center().y - g.size().y * 0.5,
            );
            painter
                .with_clip_rect(rect.shrink2(vec2(pad_x * 0.5, 0.0)))
                .galley(text_pos, g.clone(), Color32::TRANSPARENT);
            x += w + gap_x;
        }
    }
}

/// 按像素宽度精确截断文本并追加省略号 `…`（UTF-8 字符边界安全），返回 `(结果, 是否发生截断)`。
pub(crate) fn truncate_with_ellipsis(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
    max_w: f32,
) -> (String, bool) {
    let full_w = painter
        .layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
        .size()
        .x;
    if full_w <= max_w {
        return (text.to_string(), false);
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (String::new(), false);
    }
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        let cw = painter
            .layout_no_wrap(cand, font.clone(), Color32::WHITE)
            .size()
            .x;
        if cw <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let out: String = chars[..lo].iter().collect::<String>() + "…";
    (out, true)
}

fn small_pill_toggle(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> egui::Response {
    let font = FontId::proportional(10.5);
    let g = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), p.text_secondary);
    let size = vec2(g.size().x + 12.0, 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let (bg, fg) = if active {
            (p.accent_soft, p.accent_text)
        } else if resp.hovered() {
            (p.surface_hover, p.text_primary)
        } else {
            (p.surface, p.text_muted)
        };
        ui.painter().rect_filled(rect, Rounding::same(4.0), bg);
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    }
    if resp.clicked() {
        ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
    }
    resp
}

fn sub_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).size(11.0).color(p.text_muted).strong());
    ui.add_space(3.0);
}

fn stream_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    pid: &str,
    detail: &str,
    bar_col: Color32,
    title_col: Color32,
) {
    let row_w = ui.available_width().max(120.0);
    let start_y = ui.cursor().min.y;
    let start_x = ui.cursor().min.x;

    // 标题行：精确左对齐 + 右对齐等宽 PID（绝不使用会意外居中的 add_sized）
    let (hdr_rect, hdr_resp) = ui.allocate_exact_size(vec2(row_w, 17.0), Sense::hover());
    let pid_font = FontId::monospace(10.0);
    let pid_w = ui
        .painter()
        .layout_no_wrap(pid.to_string(), pid_font.clone(), p.text_muted)
        .size()
        .x
        .ceil();
    let title_font = FontId::proportional(11.5);
    let title_max_w = (row_w - pid_w - 16.0).max(56.0);
    let (title_shown, title_trunc) =
        truncate_with_ellipsis(ui.painter(), title, &title_font, title_max_w);

    if ui.is_rect_visible(hdr_rect) {
        ui.painter().text(
            pos2(hdr_rect.min.x + 8.0, hdr_rect.center().y),
            Align2::LEFT_CENTER,
            title_shown,
            title_font,
            title_col,
        );
        ui.painter().text(
            pos2(hdr_rect.max.x - 2.0, hdr_rect.center().y),
            Align2::RIGHT_CENTER,
            pid,
            pid_font,
            p.text_muted,
        );
    }
    if title_trunc {
        crate::tooltip::hover_tip(&hdr_resp, title);
    }

    // 规格描述行：左缩进 8px 与标题垂直对齐
    let mut detail_end_y = hdr_rect.max.y;
    if !detail.is_empty() {
        let resp = ui
            .horizontal(|ui| {
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(detail)
                            .monospace()
                            .size(10.5)
                            .color(p.text_secondary),
                    )
                    .wrap(),
                )
            })
            .response;
        detail_end_y = resp.rect.max.y;
    }

    // 左侧 2.5px 语义色分类竖标，清晰界定每条流边界
    let bar_rect = Rect::from_min_max(
        pos2(start_x, start_y + 2.0),
        pos2(start_x + 2.5, (detail_end_y - 1.0).max(start_y + 14.0)),
    );
    ui.painter().rect_filled(bar_rect, Rounding::same(1.2), bar_col);
    ui.add_space(5.0);
}

fn section_heading(ui: &mut Ui, p: &Palette, title: &str) {
    ui.label(
        RichText::new(title)
            .size(11.5)
            .color(p.text_secondary)
            .strong(),
    );
}

fn kv_row(ui: &mut Ui, p: &Palette, k: &str, v: &str) {
    kv_row_with_tip(ui, p, k, v, None);
}

fn kv_row_with_tip(ui: &mut Ui, p: &Palette, k: &str, v: &str, custom_tip: Option<&str>) {
    let row_w = ui.available_width().max(120.0);
    let key_w = 66.0;
    let val_x_off = key_w + 6.0;
    let val_max_w = (row_w - val_x_off).max(48.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(row_w, 19.0), Sense::hover());

    let val_font = FontId::monospace(11.5);
    let (val_shown, truncated) =
        truncate_with_ellipsis(ui.painter(), v, &val_font, val_max_w);

    if ui.is_rect_visible(rect) {
        ui.painter().text(
            pos2(rect.min.x, rect.center().y),
            Align2::LEFT_CENTER,
            k,
            FontId::proportional(11.5),
            p.text_muted,
        );
        ui.painter().text(
            pos2(rect.min.x + val_x_off, rect.center().y),
            Align2::LEFT_CENTER,
            val_shown,
            val_font,
            p.text_primary,
        );
    }
    if let Some(tip) = custom_tip {
        crate::tooltip::hover_tip(&resp, tip);
    } else if truncated {
        crate::tooltip::hover_tip(&resp, v);
    }
}

pub(crate) fn draw_hsep(ui: &mut Ui, color: Color32) {
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let y = rect.center().y.round();
        ui.painter().line_segment(
            [pos2(rect.min.x, y), pos2(rect.max.x, y)],
            Stroke::new(1.0, color),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::plan_badge_rows;

    #[test]
    fn badge_rows_wrap_without_crushing_items() {
        // 模拟 276px 侧栏下 5 个徽章（Ultra HD / Dolby Vision / HDR10 / Dolby Atmos / BD-Java）
        let widths = [64.0, 92.0, 48.0, 86.0, 62.0];
        let rows = plan_badge_rows(&widths, 260.0, 5.0);
        // 第 1 行: 64 + 5 + 92 + 5 + 48 = 214 <= 260，加入 86 后 305 > 260 -> 换行
        // 第 2 行: 86 + 5 + 62 = 153 <= 260
        assert_eq!(rows, vec![vec![0, 1, 2], vec![3, 4]]);
    }

    #[test]
    fn badge_rows_single_oversized_item_gets_own_row() {
        let rows = plan_badge_rows(&[40.0, 320.0, 50.0], 200.0, 4.0);
        assert_eq!(rows, vec![vec![0], vec![1], vec![2]]);
        assert!(plan_badge_rows(&[], 200.0, 4.0).is_empty());
    }
}
