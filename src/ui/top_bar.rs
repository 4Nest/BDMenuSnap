//! 极简去框化一体化工作台顶栏（46px）：
//! - 反容器化原则：次级动作采用纯 Ghost 透明按键（悬停柔显底色），彻底消灭硬边框盒子堆砌与蓝框泛滥
//! - 左区：Nano Banana 品牌徽标 + Ghost 打开 + 细分隔 + 无边框语义微徽标 + 弹性截断盘名 + 中性切盘药丸
//! - 右区：精致微型滑动开关「右键直截」+ Ghost 导出 IGS + 全局唯一主色主按钮「截图」+ 细分隔 + 3 枚纯 Ghost 图标

use crate::icons::{icon_button, icon_text_button, primary_action_button, Icon};
use crate::theme::Palette;
use crate::ui::{ActiveModal, DiscSnapApp};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, Rounding, Sense,
    Stroke,
};

pub fn show(app: &mut DiscSnapApp, ctx: &egui::Context) {
    let p = app.palette;
    let screen = ctx.screen_rect();

    egui::TopBottomPanel::top("top_bar")
        .exact_height(46.0)
        .show_separator_line(false)
        .frame(
            egui::Frame::none()
                .fill(p.chrome)
                .inner_margin(egui::Margin::symmetric(12.0, 6.0)),
        )
        .show(ctx, |ui| {
            // 仅绘底边 1px 极细分隔线
            let bar_rect = ui.max_rect().expand2(vec2(12.0, 6.0));
            ui.painter().line_segment(
                [
                    pos2(bar_rect.min.x, bar_rect.max.y),
                    pos2(bar_rect.max.x, bar_rect.max.y),
                ],
                Stroke::new(1.0, p.hairline),
            );

            let row_w = ui.available_width();
            ui.allocate_ui_with_layout(
                vec2(row_w, 34.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // 品牌极简图标（22×22）
                    if let Some(ref logo) = app.brand_logo {
                        ui.add(
                            egui::Image::new((logo.id(), vec2(22.0, 22.0)))
                                .rounding(Rounding::same(5.0)),
                        );
                        ui.add_space(2.0);
                    }

                    // 纯 Ghost 风格「打开」下拉按钮（无硬边框）
                    let open_resp = icon_text_button(
                        ui,
                        &p,
                        Some(Icon::FolderOpen),
                        "打开",
                        true,
                        true,
                        false,
                        true,
                        "打开原盘文件夹、ISO 或最近记录 (Ctrl+O / Ctrl+Shift+O)",
                    );
                    if open_resp.clicked() {
                        app.popup_open_menu(ctx, open_resp.rect);
                    }

                    // 中间弹性区：自动按右侧实际宽度预留空间，绝不溢出挤压
                    let right_reserved = calculate_right_width(app);
                    let left_avail = (ui.available_width() - right_reserved - 8.0).max(80.0);

                    ui.allocate_ui_with_layout(
                        vec2(left_avail, 30.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let clip = ui.clip_rect().intersect(ui.max_rect());
                            ui.set_clip_rect(clip);
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if let Some(disc) = app.active_disc().cloned() {
                                draw_vsep(ui, p.hairline);

                                let (bg, fg) = p.disc_badge_colors(disc.kind);
                                draw_soft_tag(ui, disc.kind.badge_label(), bg, fg);
                                if disc.is_uhd {
                                    draw_soft_tag(ui, "UHD", p.uhd_bg, p.uhd);
                                }

                                // 多盘合集切换：温润中性胶囊（绝不滥用蓝框）
                                let total_discs = app.disc_count();
                                if total_discs > 1 {
                                    let label =
                                        format!("Disc {}/{}", app.active_disc_idx + 1, total_discs);
                                    let col_resp = draw_neutral_dropdown_chip(
                                        ui,
                                        &p,
                                        &label,
                                        "多盘合集，点击切换碟片",
                                    );
                                    if col_resp.clicked() {
                                        app.popup_collection_menu(ctx, col_resp.rect);
                                    }
                                }

                                // 弹性单行截断盘名（严格左对齐紧贴标签，不居中漂浮）
                                let name_w = (ui.available_width() - 26.0).max(40.0);
                                let (name_rect, name_resp) =
                                    ui.allocate_exact_size(vec2(name_w, 24.0), Sense::hover());
                                if ui.is_rect_visible(name_rect) {
                                    let name_font = FontId::proportional(13.0);
                                    let (shown, _) = crate::ui::side_panel::truncate_with_ellipsis(
                                        ui.painter(),
                                        &disc.name,
                                        &name_font,
                                        (name_w - 4.0).max(20.0),
                                    );
                                    ui.painter().text(
                                        pos2(name_rect.min.x + 2.0, name_rect.center().y),
                                        Align2::LEFT_CENTER,
                                        shown,
                                        name_font,
                                        p.text_primary,
                                    );
                                }
                                crate::tooltip::hover_tip(
                                    &name_resp,
                                    &format!("{}\n{}", disc.name, disc.root_path.display()),
                                );

                                if icon_button(
                                    ui,
                                    &p,
                                    Icon::Close,
                                    vec2(22.0, 22.0),
                                    11.5,
                                    true,
                                    false,
                                    "卸载当前原盘",
                                )
                                .clicked()
                                {
                                    app.close_disc();
                                }
                            } else if let Some(ref err) = app.init_err {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(err).size(12.0).color(p.danger),
                                    )
                                    .truncate(),
                                );
                            } else {
                                draw_vsep(ui, p.hairline);
                                ui.label(
                                    RichText::new("BDMenuSnap")
                                        .size(13.0)
                                        .color(p.text_secondary),
                                );
                            }
                        },
                    );

                    // 右侧动作区（从右向左排布）
                    let _ = screen;
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;

                        if icon_button(
                            ui,
                            &p,
                            Icon::Settings,
                            vec2(28.0, 28.0),
                            15.5,
                            true,
                            app.modal == ActiveModal::Settings,
                            "设置（区域码、解码、截图与路径）",
                        )
                        .clicked()
                        {
                            if app.modal == ActiveModal::Settings {
                                app.close_modal();
                            } else {
                                app.open_modal(ActiveModal::Settings);
                            }
                        }

                        if icon_button(
                            ui,
                            &p,
                            Icon::SidebarToggle,
                            vec2(28.0, 28.0),
                            15.5,
                            true,
                            app.cfg.show_side_panel,
                            "展开 / 折叠右侧工作台（画廊与原盘信息）",
                        )
                        .clicked()
                        {
                            app.cfg.show_side_panel = !app.cfg.show_side_panel;
                            crate::config::save_config(&app.cfg);
                        }

                        if icon_button(
                            ui,
                            &p,
                            Icon::Search,
                            vec2(28.0, 28.0),
                            15.0,
                            true,
                            app.modal == ActiveModal::CommandPalette,
                            "命令面板 (Ctrl+K)",
                        )
                        .clicked()
                        {
                            if app.modal == ActiveModal::CommandPalette {
                                app.close_modal();
                            } else {
                                app.open_modal(ActiveModal::CommandPalette);
                            }
                        }

                        draw_vsep(ui, p.hairline);

                        // 全局唯一主色焦点按钮：截图
                        let has_disc = app.active_disc().is_some();
                        if primary_action_button(
                            ui,
                            &p,
                            Icon::Camera,
                            "截图",
                            has_disc,
                            "截取当前原分辨率无损 PNG 并复制剪贴板 (F12 / S)",
                        )
                        .clicked()
                        {
                            app.request_snapshot(true);
                        }

                        // Ghost 风格导出 IGS 按钮 / 导出中进度胶囊
                        if let Some((cur, total, msg)) = app
                            .export_task
                            .as_ref()
                            .map(|t| (t.current, t.total, t.message.clone()))
                        {
                            if icon_button(
                                ui,
                                &p,
                                Icon::Close,
                                vec2(24.0, 24.0),
                                12.0,
                                true,
                                false,
                                "取消 HDMV 导出",
                            )
                            .clicked()
                            {
                                app.cancel_hdmv_export();
                            }
                            let pill_txt = format!("导出 {cur}/{total}");
                            let pill_resp = draw_soft_tag(ui, &pill_txt, p.accent_soft, p.accent_text);
                            crate::tooltip::hover_tip(&pill_resp, &msg);
                        } else {
                            let has_igs = app
                                .active_disc()
                                .map(|d| d.has_hdmv_igs())
                                .unwrap_or(false);
                            let igs_cnt = app.igs_summary.len();
                            let tip = if igs_cnt > 12 {
                                format!(
                                    "检测到 {igs_cnt} 个 IGS 流，点击导出全部或前往右侧「原盘」面板勾选导出"
                                )
                            } else {
                                "离线无损导出全盘 HDMV IGS 菜单页（自动 HDR10 转 SDR）".to_string()
                            };
                            if icon_text_button(
                                ui,
                                &p,
                                Some(Icon::Layers),
                                "导出 IGS",
                                false,
                                has_igs,
                                false,
                                true,
                                &tip,
                            )
                            .clicked()
                            {
                                app.start_hdmv_export(ctx, None);
                            }
                        }
                    });
                },
            );
        });
}

fn calculate_right_width(app: &DiscSnapApp) -> f32 {
    let export_w = if app.export_task.is_some() { 122.0 } else { 102.0 };
    // 导出(102) + 截图(80) + 分隔(10) + 3图标(96) + 间距(34)
    export_w + 80.0 + 10.0 + 96.0 + 34.0
}

fn draw_soft_tag(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) -> egui::Response {
    let font = FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), fg);
    let sz = vec2(galley.size().x + 11.0, 19.0);
    let (rect, resp) = ui.allocate_exact_size(sz, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, Rounding::same(4.0), bg);
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, text, font, fg);
    }
    resp
}

fn draw_neutral_dropdown_chip(
    ui: &mut egui::Ui,
    p: &Palette,
    text: &str,
    tooltip: &str,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), p.text_primary);
    let sz = vec2(galley.size().x + 26.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(sz, Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() {
            p.surface_hover
        } else {
            p.surface
        };
        ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
        ui.painter().text(
            pos2(rect.min.x + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            font,
            p.text_primary,
        );
        let cr = Rect::from_center_size(pos2(rect.max.x - 10.0, rect.center().y), vec2(11.0, 11.0));
        crate::icons::paint_icon(ui.painter(), cr, Icon::ChevronDown, p.text_secondary);
    }
    if resp.clicked() {
        ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
    }
    crate::tooltip::hover_tip(&resp, tooltip);
    resp
}

fn draw_vsep(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(6.0, 18.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let x = rect.center().x;
        ui.painter().line_segment(
            [pos2(x, rect.min.y + 2.0), pos2(x, rect.max.y - 2.0)],
            Stroke::new(1.0, color),
        );
    }
}
