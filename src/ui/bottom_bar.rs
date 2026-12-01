//! 影院级双层自适应播控栏（78px）：
//! - 上层：自绘高精度时间轴（含章节刻度点 + 悬停预览时间码/章节名）或菜单静帧状态标 + 分辨率与 Toast 反馈
//! - 下层：自适应宽度播控行（播控簇 + 遥控器簇 + 防误触锁 + 带数量指示的原生暗色音轨/字幕/章节/标题菜单 + 音量 + 全屏）

use crate::config::save_config;
use crate::icons::{icon_button, icon_text_button, Icon};
use crate::theme::Palette;
use crate::ui::{fmt_ms, DiscSnapApp};
use crate::vlc::{
    PlayerState, VlcCmd, NAV_ACTIVATE, NAV_DOWN, NAV_LEFT, NAV_POPUP, NAV_RIGHT, NAV_UP,
};
use eframe::egui::{
    self, pos2, vec2, Align, Color32, Layout, Rect, RichText, Rounding, Sense, Stroke, Ui,
};

pub fn show(app: &mut DiscSnapApp, ctx: &egui::Context) {
    let p = app.palette;

    egui::TopBottomPanel::bottom("bottom_bar")
        .exact_height(78.0)
        .show_separator_line(false)
        .frame(
            egui::Frame::none()
                .fill(p.chrome)
                .inner_margin(egui::Margin::symmetric(12.0, 6.0)),
        )
        .show(ctx, |ui| {
            // 仅绘顶边 1px 细线
            let bar_rect = ui.max_rect().expand2(vec2(12.0, 6.0));
            ui.painter().line_segment(
                [
                    pos2(bar_rect.min.x, bar_rect.min.y),
                    pos2(bar_rect.max.x, bar_rect.min.y),
                ],
                Stroke::new(1.0, p.hairline),
            );

            // ---- Row 1: 精密时间轴 / 菜单态指示 + 状态反馈 + 分辨率 ----
            show_timeline_row(app, ui, &p);

            ui.add_space(5.0);

            // ---- Row 2: 自适应播控 + 遥控器 + 轨道选择器 + 音量 + 全屏 ----
            show_controls_row(app, ctx, ui, &p);
        });
}

fn show_timeline_row(app: &mut DiscSnapApp, ui: &mut Ui, p: &Palette) {
    let has_disc = app.active_disc().is_some();
    // 小于 2 秒的时长通常是 DVD/BD 静止菜单帧，归为菜单交互态，避免显示 00:00:00 — 00:00:00
    let has_length = has_disc && app.snap.length_ms >= 2000;
    let row_w = ui.available_width();

    // 预先精确测量右侧「HDR 徽标 + 分辨率」与 Toast 实际像素宽，彻底杜绝与左侧总时长/状态文字重叠
    let hdr_sig = crate::d3d11_spu_fix::current_hdr_kind();
    let res_text = if app.snap.video_size.0 > 0 {
        if hdr_sig.is_hdr() {
            format!(
                "{} · {}×{}",
                hdr_sig.short_label(),
                app.snap.video_size.0,
                app.snap.video_size.1
            )
        } else {
            format!("{}×{}", app.snap.video_size.0, app.snap.video_size.1)
        }
    } else {
        "--".to_string()
    };
    let mono_font = egui::FontId::monospace(11.5);
    let res_w = ui
        .painter()
        .layout_no_wrap(res_text.clone(), mono_font.clone(), p.text_muted)
        .size()
        .x
        .ceil();

    let toast_max_w = (row_w * 0.30).clamp(120.0, 260.0);
    let toast_w = if let Some((ref msg, _, _)) = app.toast {
        let raw_w = ui
            .painter()
            .layout_no_wrap(msg.clone(), egui::FontId::proportional(11.5), p.text_primary)
            .size()
            .x
            + 16.0;
        raw_w.min(toast_max_w) + 10.0
    } else {
        0.0
    };
    let right_reserved = res_w + toast_w + 14.0;
    let left_budget = (row_w - right_reserved).max(160.0);

    ui.allocate_ui_with_layout(
        vec2(row_w, 24.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            // 左半区严格限定在 left_budget 内，从几何上杜绝撞击右侧分辨率与 Toast
            ui.allocate_ui_with_layout(
                vec2(left_budget, 24.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if has_length {
                        let display_pos = app.dragging_pos.unwrap_or(app.snap.position);
                        let display_ms = if app.dragging_pos.is_some() {
                            (display_pos as f64 * app.snap.length_ms as f64) as i64
                        } else {
                            app.snap.time_ms
                        };
                        let cur_str = fmt_ms(display_ms);
                        let len_str = fmt_ms(app.snap.length_ms);
                        let time_w = ui
                            .painter()
                            .layout_no_wrap(len_str.clone(), mono_font.clone(), p.text_muted)
                            .size()
                            .x
                            .ceil()
                            .max(58.0);

                        let (cur_rect, _) =
                            ui.allocate_exact_size(vec2(time_w, 20.0), Sense::hover());
                        if ui.is_rect_visible(cur_rect) {
                            ui.painter().text(
                                pos2(cur_rect.min.x, cur_rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                cur_str,
                                mono_font.clone(),
                                p.text_primary,
                            );
                        }

                        let bar_w = (left_budget - time_w * 2.0 - 20.0).max(80.0);
                        if let Some(seek_pos) = draw_timeline_scrubber(
                            ui,
                            p,
                            bar_w,
                            display_pos,
                            app.snap.length_ms,
                            &app.snap.chapters,
                            &mut app.dragging_pos,
                        ) {
                            app.send_cmd(VlcCmd::SetPosition(seek_pos));
                        }

                        let (len_rect, _) =
                            ui.allocate_exact_size(vec2(time_w, 20.0), Sense::hover());
                        if ui.is_rect_visible(len_rect) {
                            ui.painter().text(
                                pos2(len_rect.max.x, len_rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                len_str,
                                mono_font.clone(),
                                p.text_muted,
                            );
                        }
                    } else {
                        // 菜单态 / 加载态 / 空闲态：单行截断，绝不越界
                        let (dot_col, status_txt) = if !has_disc {
                            (p.text_muted, "就绪 · 拖入原盘目录或 ISO 开始")
                        } else if app.snap.state == PlayerState::Error {
                            (p.danger, "读取失败 · 请检查区域码或切换软件解码")
                        } else if app.snap.state.is_loading() && app.snap.video_size.0 == 0 {
                            (p.accent, "正在加载原盘与菜单...")
                        } else {
                            (p.success, "菜单交互中 · 画面左键点击按钮 / 方向键导航")
                        };

                        let (dot_r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                        ui.painter().circle_filled(dot_r.center(), 3.2, dot_col);
                        ui.add(
                            egui::Label::new(
                                RichText::new(status_txt).size(11.5).color(p.text_secondary),
                            )
                            .truncate(),
                        );
                    }
                },
            );

            // 右侧：HDR 徽标 + 分辨率 + 实时 Toast（限宽截断）
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(&res_text)
                        .monospace()
                        .size(11.5)
                        .color(if hdr_sig.is_hdr() { p.uhd } else { p.text_muted }),
                );

                if let Some((ref msg, warn, _)) = app.toast {
                    let (bg, fg) = if warn {
                        (p.warning_bg, p.warning)
                    } else {
                        (p.success_bg, p.success)
                    };
                    egui::Frame::none()
                        .fill(bg)
                        .rounding(Rounding::same(4.0))
                        .inner_margin(egui::Margin::symmetric(7.0, 2.0))
                        .show(ui, |ui| {
                            ui.set_max_width(toast_max_w - 14.0);
                            ui.add(
                                egui::Label::new(RichText::new(msg).size(11.5).color(fg).strong())
                                    .truncate(),
                            );
                        });
                }
            });
        },
    );
}

/// 自绘高精度影院进度条：含章节刻度标记与鼠标悬停预览时间码/章节名。
fn draw_timeline_scrubber(
    ui: &mut Ui,
    p: &Palette,
    width: f32,
    pos: f32,
    length_ms: i64,
    chapters: &[crate::vlc::ChapterItem],
    dragging_pos: &mut Option<f32>,
) -> Option<f32> {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 20.0), Sense::click_and_drag());
    let cy = rect.center().y;
    let track_h = if resp.hovered() || resp.dragged() { 5.0 } else { 3.5 };
    let track = Rect::from_min_max(
        pos2(rect.min.x, cy - track_h * 0.5),
        pos2(rect.max.x, cy + track_h * 0.5),
    );

    let mut commit: Option<f32> = None;
    let pointer_ratio = resp
        .interact_pointer_pos()
        .or_else(|| resp.hover_pos())
        .map(|pt| ((pt.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0));

    if resp.dragged() {
        if let Some(r) = pointer_ratio {
            *dragging_pos = Some(r);
        }
    } else if resp.drag_stopped() {
        let final_r = dragging_pos.take().or(pointer_ratio).unwrap_or(pos);
        commit = Some(final_r);
    } else if resp.clicked() {
        if let Some(r) = pointer_ratio {
            *dragging_pos = None;
            commit = Some(r);
        }
    }

    if ui.is_rect_visible(rect) {
        let cur = dragging_pos.unwrap_or(pos).clamp(0.0, 1.0);
        // 底轨
        ui.painter()
            .rect_filled(track, Rounding::same(track_h * 0.5), p.surface_hover);

        // 悬停预览微高亮
        if let Some(hr) = pointer_ratio {
            if resp.hovered() {
                let hover_x = rect.min.x + rect.width() * hr;
                let hover_rect = Rect::from_min_max(track.min, pos2(hover_x, track.max.y));
                ui.painter().rect_filled(
                    hover_rect,
                    Rounding::same(track_h * 0.5),
                    p.border,
                );
            }
        }

        // 已播放进度
        let fill_x = rect.min.x + rect.width() * cur;
        let fill_rect = Rect::from_min_max(track.min, pos2(fill_x, track.max.y));
        ui.painter()
            .rect_filled(fill_rect, Rounding::same(track_h * 0.5), p.accent);

        // 章节刻度点：与进度轨等高的细腻半透明微标，不将进度条切割出黑色断口
        if length_ms > 0 && chapters.len() > 1 {
            let tick_alpha = if resp.hovered() || resp.dragged() { 135 } else { 75 };
            let tick_col = Color32::from_rgba_unmultiplied(
                p.chrome.r(),
                p.chrome.g(),
                p.chrome.b(),
                tick_alpha,
            );
            for ch in chapters.iter().skip(1) {
                let r = (ch.time_offset_ms as f64 / length_ms as f64).clamp(0.0, 1.0) as f32;
                if r <= 0.02 || r >= 0.96 {
                    continue;
                }
                let mx = rect.min.x + rect.width() * r;
                ui.painter().rect_filled(
                    Rect::from_center_size(pos2(mx, cy), vec2(1.0, track_h)),
                    Rounding::ZERO,
                    tick_col,
                );
            }
        }

        // 悬停或拖动时呈现圆润滑钮
        if resp.hovered() || resp.dragged() {
            ui.painter().circle_filled(pos2(fill_x, cy), 6.0, Color32::WHITE);
            ui.painter()
                .circle_stroke(pos2(fill_x, cy), 6.0, Stroke::new(1.5, p.accent));
        }

        // 悬停/拖动气泡通过独立顶层 Win32 DWM 圆角浮层绘制，彻底浮于视频之上、永不被 Airspace 裁切
        if let Some(hr) = pointer_ratio {
            if length_ms > 0 && (resp.hovered() || resp.dragged()) {
                let target_ms = (hr as f64 * length_ms as f64) as i64;
                let ch_name = chapters
                    .iter()
                    .rev()
                    .find(|c| c.time_offset_ms <= target_ms)
                    .map(|c| format!(" · {}", c.name))
                    .unwrap_or_default();
                let tip = format!("{}{ch_name}", fmt_ms(target_ms));
                let cx = rect.min.x + rect.width() * hr;
                let anchor = Rect::from_center_size(pos2(cx, rect.min.y), vec2(2.0, 4.0));
                crate::tooltip::request_immediate(
                    anchor,
                    tip,
                    crate::tooltip::TipPrefer::Above,
                    true,
                );
            }
        }
    }

    commit
}

fn show_controls_row(app: &mut DiscSnapApp, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
    let has_disc = app.active_disc().is_some();
    let row_w = ui.available_width();
    // 三档自适应紧凑：
    // - row_w >= 1340: 全文字展开
    // - 1060 <= row_w < 1340: 跳过片头/主菜单/弹窗/HDR 收敛为紧凑形式，保留轨道文字
    // - row_w < 1060: 标题/章节/音轨/字幕亦收敛为图标+下拉，支持低至 960px 最小窗宽零重叠
    let compact_actions = row_w < 1340.0;
    let compact_tracks = row_w < 1060.0;
    // 右侧固定音量与全屏簇占用：28(全屏) + 5 + 68(音量条) + 5 + 28(静音) + 12(余量) = 146px
    const RIGHT_CLUSTER_W: f32 = 146.0;
    let left_budget = (row_w - RIGHT_CLUSTER_W - 6.0).max(160.0);

    ui.allocate_ui_with_layout(
        vec2(row_w, 32.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            // 左侧全部播控簇隔离在固定左半区 + 裁剪护栏内，几何上绝不与右侧音量簇重叠
            ui.allocate_ui_with_layout(
                vec2(left_budget, 32.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let clip = ui.clip_rect().intersect(ui.max_rect());
                    ui.set_clip_rect(clip);
                    ui.spacing_mut().item_spacing.x = 3.0;

        // ---- 左簇：核心播放控制 ----
        let play_icon = if app.snap.playing {
            Icon::Pause
        } else {
            Icon::Play
        };
        if icon_button(
            ui,
            p,
            play_icon,
            vec2(30.0, 28.0),
            16.0,
            has_disc,
            false,
            if app.snap.playing {
                "暂停 (Space)"
            } else {
                "播放 (Space)"
            },
        )
        .clicked()
        {
            app.send_cmd(VlcCmd::TogglePause);
        }

        if icon_button(
            ui,
            p,
            Icon::SkipBack,
            vec2(28.0, 28.0),
            15.0,
            has_disc,
            false,
            "后退 10 秒 ([ 或 Shift+←)",
        )
        .clicked()
        {
            app.send_cmd(VlcCmd::SeekDeltaMs(-10_000));
        }

        if icon_button(
            ui,
            p,
            Icon::SkipForward,
            vec2(28.0, 28.0),
            15.0,
            has_disc,
            false,
            "前进 10 秒 (] 或 Shift+→)",
        )
        .clicked()
        {
            app.send_cmd(VlcCmd::SeekDeltaMs(10_000));
        }

        if icon_button(
            ui,
            p,
            Icon::StepFrame,
            vec2(28.0, 28.0),
            15.0,
            has_disc,
            false,
            "步进下一帧 (E)",
        )
        .clicked()
        {
            app.send_cmd(VlcCmd::NextFrame);
        }

        // 倍速菜单按钮
        let rate_lbl = if (app.local_rate - 1.0).abs() < 0.05 {
            "1×".to_string()
        } else if (app.local_rate.fract()).abs() < 0.05 {
            format!("{:.0}×", app.local_rate)
        } else {
            format!("{:.1}×", app.local_rate)
        };
        let speed_resp = icon_text_button(
            ui,
            p,
            None,
            &rate_lbl,
            true,
            has_disc,
            app.local_rate > 1.2 || app.local_rate < 0.8,
            true,
            "播放倍速（按 F 快速切换 1× / 8× 跳过片头）",
        );
        if speed_resp.clicked() {
            app.popup_speed_menu(ctx, speed_resp.rect);
        }

        // 一键跳过片头（静音高速越过警告/Logo/预告直达主菜单，再点随时取消）
        let skipping = app.is_intro_skipping();
        let skip_tip = if skipping {
            "正在极速跳过片头，点击或按 N 立即停止并恢复 1×"
        } else {
            "一键跳过片头警告 / 工作室 Logo / 预告片直达主菜单 (N)"
        };
        let skip_clicked = if compact_actions {
            icon_button(
                ui,
                p,
                Icon::SkipIntro,
                vec2(28.0, 28.0),
                15.0,
                has_disc,
                skipping,
                skip_tip,
            )
            .clicked()
        } else {
            icon_text_button(
                ui,
                p,
                Some(Icon::SkipIntro),
                if skipping { "跳过中" } else { "跳过片头" },
                false,
                has_disc,
                skipping,
                true,
                skip_tip,
            )
            .clicked()
        };
        if skip_clicked {
            app.toggle_skip_intro();
        }

        draw_sep(ui, p.hairline);

        // ---- 中簇：原盘遥控器 ----
        for (ic, nav, tip) in [
            (Icon::ArrowLeft, NAV_LEFT, "左移焦点 (←)"),
            (Icon::ArrowUp, NAV_UP, "上移焦点 (↑)"),
            (Icon::OkCircle, NAV_ACTIVATE, "确认 / 激活菜单按钮 (Enter)"),
            (Icon::ArrowDown, NAV_DOWN, "下移焦点 (↓)"),
            (Icon::ArrowRight, NAV_RIGHT, "右移焦点 (→)"),
        ] {
            if icon_button(ui, p, ic, vec2(26.0, 28.0), 15.0, has_disc, false, tip).clicked() {
                app.stop_skip_intro(false);
                app.send_cmd(VlcCmd::Navigate(nav));
            }
        }

        ui.add_space(2.0);
        if compact_actions {
            if icon_button(
                ui,
                p,
                Icon::Home,
                vec2(28.0, 28.0),
                15.0,
                has_disc,
                false,
                "主菜单 Top Menu (M)",
            )
            .clicked()
            {
                app.send_cmd(VlcCmd::GotoTopMenu);
            }
            if icon_button(
                ui,
                p,
                Icon::PopupMenu,
                vec2(28.0, 28.0),
                15.0,
                has_disc,
                false,
                "弹窗菜单 Pop-up Menu (P)",
            )
            .clicked()
            {
                app.send_cmd(VlcCmd::Navigate(NAV_POPUP));
            }
        } else {
            if icon_text_button(
                ui,
                p,
                Some(Icon::Home),
                "主菜单",
                false,
                has_disc,
                false,
                true,
                "跳转顶部主菜单 (M)",
            )
            .clicked()
            {
                app.send_cmd(VlcCmd::GotoTopMenu);
            }
            if icon_text_button(
                ui,
                p,
                Some(Icon::PopupMenu),
                "弹窗",
                false,
                has_disc,
                false,
                true,
                "唤起正片弹窗菜单 (P)",
            )
            .clicked()
            {
                app.send_cmd(VlcCmd::Navigate(NAV_POPUP));
            }
        }

        // 防 auto_action 鼠标悬停误触快捷锁
        let hover_locked = app.cfg.disable_menu_mouse_hover;
        if icon_button(
            ui,
            p,
            Icon::ShieldLock,
            vec2(28.0, 28.0),
            15.0,
            has_disc,
            hover_locked,
            if hover_locked {
                "已锁定菜单鼠标悬停（防止 auto_action 按钮误跳页），点击恢复"
            } else {
                "锁定菜单鼠标悬停（遇到移入即跳回上一页的蓝光菜单时开启）"
            },
        )
        .clicked()
        {
            app.cfg.disable_menu_mouse_hover = !app.cfg.disable_menu_mouse_hover;
            save_config(&app.cfg);
            if let Some(ref h) = app.host {
                h.set_suppress_hover(app.cfg.disable_menu_mouse_hover);
            }
            app.set_toast(
                if app.cfg.disable_menu_mouse_hover {
                    "已开启防悬停误触（键盘遥控稳态模式）"
                } else {
                    "已恢复菜单鼠标悬停响应"
                },
                false,
                2,
            );
        }

        draw_sep(ui, p.hairline);

        // ---- 轨道与结构选择器（带数量指示） ----
        let t_cnt = app.snap.titles.len();
        let c_cnt = app.snap.chapters.len();
        let a_cnt = app.snap.audio_tracks.len();
        let s_cnt = app.snap.spu_tracks.len();

        let title_txt = if !compact_tracks && t_cnt > 0 {
            format!("标题 {}/{t_cnt}", (app.snap.cur_title + 1).max(1))
        } else {
            "标题".to_string()
        };
        let title_resp = icon_text_button(
            ui,
            p,
            if compact_tracks { Some(Icon::Titles) } else { None },
            if compact_tracks { "" } else { &title_txt },
            true,
            has_disc && t_cnt > 0,
            false,
            true,
            &format!("切换标题 ({t_cnt} 个)"),
        );
        if title_resp.clicked() {
            app.popup_titles(ctx, title_resp.rect);
        }

        let chap_txt = if !compact_tracks && c_cnt > 0 {
            format!("章节 {c_cnt}")
        } else {
            "章节".to_string()
        };
        let chap_resp = icon_text_button(
            ui,
            p,
            if compact_tracks { Some(Icon::Chapters) } else { None },
            if compact_tracks { "" } else { &chap_txt },
            true,
            has_disc && c_cnt > 0,
            false,
            true,
            &format!("切换章节 ({c_cnt} 个)"),
        );
        if chap_resp.clicked() {
            app.popup_chapters(ctx, chap_resp.rect);
        }

        let audio_txt = if !compact_tracks && a_cnt > 0 {
            format!("音轨 {a_cnt}")
        } else {
            "音轨".to_string()
        };
        let audio_resp = icon_text_button(
            ui,
            p,
            if compact_tracks { Some(Icon::Audio) } else { None },
            if compact_tracks { "" } else { &audio_txt },
            true,
            has_disc && a_cnt > 0,
            false,
            true,
            &format!("切换音轨 ({a_cnt} 条)"),
        );
        if audio_resp.clicked() {
            app.popup_audio_tracks(ctx, audio_resp.rect);
        }

        let sub_txt = if !compact_tracks && s_cnt > 0 {
            format!("字幕 {s_cnt}")
        } else {
            "字幕".to_string()
        };
        let sub_resp = icon_text_button(
            ui,
            p,
            if compact_tracks { Some(Icon::Subtitles) } else { None },
            if compact_tracks { "" } else { &sub_txt },
            true,
            has_disc && s_cnt > 0,
            false,
            true,
            &format!("切换字幕轨 ({s_cnt} 条)"),
        );
        if sub_resp.clicked() {
            app.popup_sub_tracks(ctx, sub_resp.rect);
        }

        // 蓝光原盘专属：极简区域码与菜单语言一键热切（支持 A/B/C 区与中/日/英/德/意/法菜单语言）
        if let Some(disc) = app.active_disc().cloned() {
            let disc_is_uhd = disc.is_uhd;
            if matches!(
                disc.kind,
                crate::disc::DiscKind::BlurayHdmv
                    | crate::disc::DiscKind::BlurayBdj
                    | crate::disc::DiscKind::IsoBluray
            ) {
                let lock = disc.bdmv_meta.as_ref().map(|m| &m.region_lock);
                let is_conflict = lock
                    .map(|l| l.is_locked() && !l.allows_region(&app.active_region))
                    .unwrap_or(false);
                let is_auto_locked = lock.map(|l| l.is_locked()).unwrap_or(false);
                let reg_label = format!("{}区", app.active_region);
                let mut tip = format!(
                    "蓝光区域码与菜单语言（当前 {} 区{}）",
                    app.active_region,
                    if app.cfg.menu_language.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", app.cfg.menu_language)
                    }
                );
                if let Some(s) = lock.and_then(|l| l.summary_label()) {
                    tip.push_str(&format!("\n原盘检测: {s}"));
                }
                let reg_resp = icon_text_button(
                    ui,
                    p,
                    None,
                    &reg_label,
                    true,
                    true,
                    is_conflict || is_auto_locked,
                    true,
                    &tip,
                );
                if reg_resp.clicked() {
                    app.popup_region_lang_menu(ctx, reg_resp.rect);
                }
            }

            // UHD 原盘或检测到 HDR10/HLG 实时流时展示 HDR 亮度映射快捷切换按钮
            let hdr_sig = crate::d3d11_spu_fix::current_hdr_kind();
            if disc_is_uhd || hdr_sig.is_hdr() {
                let algo = app.cfg.hdr_tonemap_algo;
                let hdr_active = hdr_sig.is_hdr() && algo != crate::config::HdrToneMapAlgo::Off;
                let lbl = if compact_actions {
                    "HDR".to_string()
                } else {
                    format!("HDR · {}", algo.short_label())
                };
                let tip = format!(
                    "HDR 亮度映射（{}）\n算法: {} · 目标 {} nits · 峰值 {} nits\n点击 0ms 实时切换",
                    hdr_sig.label(),
                    algo.label(),
                    app.cfg.hdr_target_nits,
                    app.cfg.hdr_source_peak
                );
                let hdr_resp = icon_text_button(
                    ui,
                    p,
                    Some(Icon::Sun),
                    &lbl,
                    true,
                    true,
                    hdr_active,
                    true,
                    &tip,
                );
                if hdr_resp.clicked() {
                    app.popup_hdr_menu(ctx, hdr_resp.rect);
                }
            }
        }
                },
            );

        // ---- 右簇：音量与全屏（独占最右区） ----
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;

            if icon_button(
                ui,
                p,
                if app.fullscreen {
                    Icon::ExitFullscreen
                } else {
                    Icon::Fullscreen
                },
                vec2(28.0, 28.0),
                15.0,
                true,
                app.fullscreen,
                if app.fullscreen {
                    "退出全屏 (F11 / Esc)"
                } else {
                    "全屏影院模式 (F11)"
                },
            )
            .clicked()
            {
                app.toggle_fullscreen(ctx);
            }

            // 精致自绘音量滑块
            if let Some(new_vol) = draw_volume_bar(ui, p, app.cfg.volume, app.cfg.muted) {
                app.cfg.volume = new_vol;
                if app.cfg.muted && new_vol > 0 {
                    app.cfg.muted = false;
                    app.send_cmd(VlcCmd::SetMute(false));
                }
                app.send_cmd(VlcCmd::SetVolume(new_vol));
                save_config(&app.cfg);
            }

            let vol_icon = if app.cfg.muted || app.cfg.volume == 0 {
                Icon::VolumeMute
            } else {
                Icon::VolumeHigh
            };
            if icon_button(
                ui,
                p,
                vol_icon,
                vec2(28.0, 28.0),
                15.0,
                true,
                app.cfg.muted,
                &format!(
                    "{} ({}%) · 快捷键 X / 画面滚轮",
                    if app.cfg.muted { "取消静音" } else { "静音" },
                    app.cfg.volume
                ),
            )
            .clicked()
            {
                app.cfg.muted = !app.cfg.muted;
                save_config(&app.cfg);
                app.send_cmd(VlcCmd::SetMute(app.cfg.muted));
            }
        });
    });
}

fn draw_volume_bar(ui: &mut Ui, p: &Palette, volume: i32, muted: bool) -> Option<i32> {
    let (rect, resp) = ui.allocate_exact_size(vec2(68.0, 20.0), Sense::click_and_drag());
    let mut changed = None;
    if resp.clicked() || resp.dragged() {
        if let Some(pt) = resp.interact_pointer_pos() {
            let ratio = ((pt.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0);
            changed = Some((ratio * 100.0).round() as i32);
        }
    }
    if ui.is_rect_visible(rect) {
        let cy = rect.center().y;
        let track = Rect::from_min_max(pos2(rect.min.x, cy - 2.0), pos2(rect.max.x, cy + 2.0));
        ui.painter().rect_filled(track, Rounding::same(2.0), p.surface_hover);
        let ratio = if muted { 0.0 } else { (volume as f32 / 100.0).clamp(0.0, 1.0) };
        let fx = rect.min.x + rect.width() * ratio;
        let fill = Rect::from_min_max(track.min, pos2(fx, track.max.y));
        ui.painter().rect_filled(
            fill,
            Rounding::same(2.0),
            if muted { p.text_muted } else { p.text_secondary },
        );
        if resp.hovered() || resp.dragged() {
            ui.painter().circle_filled(pos2(fx, cy), 4.5, p.text_primary);
        }
    }
    crate::tooltip::hover_tip(&resp, &format!("音量 {}%", volume));
    changed
}

fn draw_sep(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(6.0, 20.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let x = rect.center().x;
        ui.painter().line_segment(
            [pos2(x, rect.min.y + 3.0), pos2(x, rect.max.y - 3.0)],
            Stroke::new(1.0, color),
        );
    }
}
