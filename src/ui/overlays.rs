//! Airspace 安全模态层（弹出期间自动隐藏 Win32 VideoHost，关闭瞬间无缝恢复）：
//! 1. 设置模态窗（常规与截图 / 蓝光与菜单 / 引擎与解码 / 外观）
//! 2. 无损大图灯箱（原画缩放、像素与体积信息、左右切换、复制/外部打开/定位/回收站）
//! 3. Ctrl+K 命令面板（模糊搜索直达合集切盘、标题/章节、动作）
//! 4. 快捷键速查弹窗（F1）

use crate::bdinfo::{fmt_hms_ms, fmt_thousands, BdInfoReport, BdPlaylistInfo, StreamKind};
use crate::config::{
    CaptureMode, HdrOutputMode, HdrToneMapAlgo, HwDecodeMode, ImageHostProvider, ImageLinkFormat,
    ShotNaming, ThemeMode,
};
use crate::disc::{format_bytes, sanitize_filename};
use crate::icons::{icon_button, icon_text_button, primary_action_button, Icon};
use crate::theme::Palette;
use crate::ui::side_panel::{extras_tag_colors, truncate_with_ellipsis};
use crate::ui::{
    copy_image_file_async, fmt_ms, fmt_secs, open_default_viewer, open_in_explorer, ActiveModal,
    BdInfoModalTab, BdInfoReportKind, DiscSnapApp, SettingsTab, SideTab,
};
use crate::vlc::VlcCmd;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontId, Layout, Order, Rect, RichText, Rounding,
    Sense, Stroke, Ui,
};
use std::path::PathBuf;

pub fn show(app: &mut DiscSnapApp, ctx: &egui::Context) {
    let p = app.palette;
    let screen = ctx.screen_rect();

    // 暗幕背景（点击暗幕外部关闭模态）
    egui::Area::new(egui::Id::new("modal_scrim"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(r, Rounding::ZERO, p.overlay_scrim);
            if resp.clicked() {
                app.close_modal();
            }
        });

    match app.modal {
        ActiveModal::None => {}
        ActiveModal::Settings => show_settings_modal(app, ctx, &p),
        ActiveModal::Lightbox(idx) => show_lightbox_modal(app, ctx, &p, idx),
        ActiveModal::CommandPalette => show_command_palette(app, ctx, &p),
        ActiveModal::Shortcuts => show_shortcuts_modal(app, ctx, &p),
        ActiveModal::BdInfo => show_bdinfo_modal(app, ctx, &p),
    }
}

fn show_settings_modal(app: &mut DiscSnapApp, ctx: &egui::Context, p: &Palette) {
    let mut should_close = false;
    let mut should_apply = false;
    let mut verify_slowpics_cfg: Option<crate::image_host::ImageHostConfig> = None;
    let slowpics_verifying = app.slowpics_verify_rx.is_some();
    let slowpics_status = app.slowpics_verify_status.clone();

    egui::Area::new(egui::Id::new("settings_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(p.chrome)
                .stroke(Stroke::new(1.0, p.border))
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::same(0.0))
                .show(ui, |ui| {
                    ui.set_width(660.0);
                    ui.set_height(486.0);

                    // 顶栏
                    egui::Frame::none()
                        .inner_margin(egui::Margin::symmetric(16.0, 12.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("设置")
                                        .size(15.0)
                                        .color(p.text_primary)
                                        .strong(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if icon_button(
                                        ui,
                                        p,
                                        Icon::Close,
                                        vec2(26.0, 26.0),
                                        14.0,
                                        true,
                                        false,
                                        "关闭 (Esc)",
                                    )
                                    .clicked()
                                    {
                                        should_close = true;
                                    }
                                });
                            });
                        });

                    draw_line(ui, p.hairline);

                    // 主体：左分类导航 + 右内容（显式重置子容器为 top_down 竖向排版）
                    let body_h = 382.0;
                    ui.allocate_ui_with_layout(
                        vec2(660.0, body_h),
                        Layout::left_to_right(Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            // 左侧导航（146px）
                            ui.allocate_ui_with_layout(
                                vec2(146.0, body_h),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    egui::Frame::none()
                                        .fill(p.side_bg)
                                        .inner_margin(egui::Margin::same(8.0))
                                        .show(ui, |ui| {
                                            ui.set_min_width(130.0);
                                            ui.set_min_height(body_h - 16.0);
                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing.y = 4.0;
                                                for (tab, ic, lbl) in [
                                                    (SettingsTab::General, Icon::Camera, "常规与截图"),
                                                    (SettingsTab::Disc, Icon::Disc, "蓝光与菜单"),
                                                    (SettingsTab::Hdr, Icon::Sun, "亮度映射"),
                                                    (SettingsTab::ImageHost, Icon::CloudUpload, "图床上传"),
                                                    (SettingsTab::Engine, Icon::Settings, "引擎与解码"),
                                                    (SettingsTab::Shortcuts, Icon::Keyboard, "外观与快捷键"),
                                                ] {
                                                    let active = app.settings_tab == tab;
                                                    let (r, resp) = ui.allocate_exact_size(
                                                        vec2(130.0, 32.0),
                                                        Sense::click(),
                                                    );
                                                    if ui.is_rect_visible(r) {
                                                        let bg = if active {
                                                            p.accent_soft
                                                        } else if resp.hovered() {
                                                            p.surface_hover
                                                        } else {
                                                            Color32::TRANSPARENT
                                                        };
                                                        if bg != Color32::TRANSPARENT {
                                                            ui.painter().rect_filled(
                                                                r,
                                                                Rounding::same(6.0),
                                                                bg,
                                                            );
                                                        }
                                                        let fg = if active {
                                                            p.accent_text
                                                        } else {
                                                            p.text_primary
                                                        };
                                                        crate::icons::paint_icon(
                                                            ui.painter(),
                                                            Rect::from_center_size(
                                                                pos2(r.min.x + 16.0, r.center().y),
                                                                vec2(15.0, 15.0),
                                                            ),
                                                            ic,
                                                            fg,
                                                        );
                                                        ui.painter().text(
                                                            pos2(r.min.x + 30.0, r.center().y),
                                                            Align2::LEFT_CENTER,
                                                            lbl,
                                                            FontId::proportional(12.5),
                                                            fg,
                                                        );
                                                    }
                                                    if resp.clicked() {
                                                        app.settings_tab = tab;
                                                    }
                                                }
                                            });
                                        });
                                },
                            );

                            // 竖分隔线
                            let sx = ui.cursor().min.x;
                            ui.painter().line_segment(
                                [pos2(sx, ui.cursor().min.y), pos2(sx, ui.cursor().min.y + body_h)],
                                Stroke::new(1.0, p.hairline),
                            );

                            // 右侧设置项表单（显式 top_down）
                            ui.allocate_ui_with_layout(
                                vec2(512.0, body_h),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    egui::Frame::none()
                                        .inner_margin(egui::Margin::symmetric(18.0, 14.0))
                                        .show(ui, |ui| {
                                            ui.set_min_width(476.0);
                                            if let Some(ref mut draft) = app.draft_cfg {
                                                egui::ScrollArea::vertical()
                                                    .auto_shrink([false; 2])
                                                    .show(ui, |ui| {
                                                        ui.vertical(|ui| {
                                                match app.settings_tab {
                                                    SettingsTab::General => {
                                                        setting_row(ui, p, "截图根目录", None, |ui| {
                                                            ui.horizontal(|ui| {
                                                                ui.add(
                                                                    egui::TextEdit::singleline(
                                                                        &mut draft.shots_dir,
                                                                    )
                                                                    .desired_width(250.0),
                                                                );
                                                                if icon_text_button(
                                                                    ui,
                                                                    p,
                                                                    None,
                                                                    "浏览",
                                                                    false,
                                                                    true,
                                                                    false,
                                                                    false,
                                                                    "",
                                                                )
                                                                .clicked()
                                                                {
                                                                    if let Some(d) = rfd::FileDialog::new()
                                                                        .set_directory(&draft.shots_dir)
                                                                        .pick_folder()
                                                                    {
                                                                        draft.shots_dir = crate::config::normalize_path(&d)
                                                                            .to_string_lossy()
                                                                            .to_string();
                                                                    }
                                                                }
                                                            });
                                                        });
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "截图模式",
                                                            Some("智能模式：菜单页自动捕获含 HDMV/BD-J 按钮完整画面；正片走原生片源分辨率无损截帧"),
                                                            |ui| {
                                                                ui.horizontal(|ui| {
                                                                    for mode in [
                                                                        CaptureMode::Smart,
                                                                        CaptureMode::Composite,
                                                                        CaptureMode::NativeVideo,
                                                                    ] {
                                                                        ui.selectable_value(
                                                                            &mut draft.capture_mode,
                                                                            mode,
                                                                            mode.label(),
                                                                        );
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        setting_row(ui, p, "截图命名", None, |ui| {
                                                            ui.horizontal(|ui| {
                                                                for mode in [
                                                                    ShotNaming::DiscTimestamp,
                                                                    ShotNaming::DiscTitleTimecode,
                                                                ] {
                                                                    ui.selectable_value(
                                                                        &mut draft.shot_naming,
                                                                        mode,
                                                                        mode.label(),
                                                                    );
                                                                }
                                                            });
                                                        });
                                                        let opt_ver = crate::png_opt::detect_optipng_version_cached(&draft.optipng_path);
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "PNG 无损压缩",
                                                            Some("截图后在后台静默调用 OptiPNG（optipng.sourceforge.net）纯无损压缩降体积，零画质损失；未检测到 optipng 时自动回退内置无损编码"),
                                                            |ui| {
                                                                ui.vertical(|ui| {
                                                                    ui.horizontal(|ui| {
                                                                        clean_checkbox(
                                                                            ui,
                                                                            p,
                                                                            &mut draft.png_optipng_enabled,
                                                                            "使用 OptiPNG 自动无损降体积",
                                                                        );
                                                                        let (badge_txt, bg, fg) = if let Some(ref v) = opt_ver {
                                                                            (v.as_str(), p.success_bg, p.success)
                                                                        } else {
                                                                            ("内置无损兜底", p.surface, p.text_muted)
                                                                        };
                                                                        draw_inline_pill(ui, badge_txt, 10.0, bg, fg, 5.5, 2.0);
                                                                    });
                                                                    if draft.png_optipng_enabled {
                                                                        ui.add_space(4.0);
                                                                        ui.horizontal(|ui| {
                                                                            ui.label(
                                                                                RichText::new("压缩级别")
                                                                                    .size(11.0)
                                                                                    .color(p.text_muted),
                                                                            );
                                                                            for (lv, lbl) in [
                                                                                (1u8, "O1 极速"),
                                                                                (2u8, "O2 推荐"),
                                                                                (3u8, "O3 高压"),
                                                                                (4u8, "O4"),
                                                                                (5u8, "O5"),
                                                                            ] {
                                                                                ui.selectable_value(
                                                                                    &mut draft.png_optipng_level,
                                                                                    lv,
                                                                                    lbl,
                                                                                );
                                                                            }
                                                                        });
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "HDMV 导出",
                                                            Some("4K HDR10 背景帧优先通过本机 ffmpeg libplacebo（不可用时自动回退 zscale）转为 BT.709 SDR"),
                                                            |ui| {
                                                                ui.vertical(|ui| {
                                                                    clean_checkbox(
                                                                        ui,
                                                                        p,
                                                                        &mut draft.hdmv_hdr_tonemap,
                                                                        "4K UHD HDR10 背景自动色调映射",
                                                                    );
                                                                    clean_checkbox(
                                                                        ui,
                                                                        p,
                                                                        &mut draft.hdmv_export_overlay_only,
                                                                        "同时导出纯透明 IGS 覆盖层 (*_overlay.png)",
                                                                    );
                                                                });
                                                            },
                                                        );
                                                    }
                                                    SettingsTab::Disc => {
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "蓝光区域码",
                                                            Some("日/美/港版选 A 区；欧/德/意版选 B 区；修改后自动重载引擎"),
                                                            |ui| {
                                                                ui.horizontal(|ui| {
                                                                    for (code, lbl) in [
                                                                        ("A", "A 区 (日/美/港)"),
                                                                        ("B", "B 区 (欧/德/意)"),
                                                                        ("C", "C 区 (中/俄)"),
                                                                    ] {
                                                                        if ui
                                                                            .selectable_label(
                                                                                draft.bluray_region == code,
                                                                                lbl,
                                                                            )
                                                                            .clicked()
                                                                        {
                                                                            draft.bluray_region =
                                                                                code.to_string();
                                                                        }
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "自动匹配区码",
                                                            Some("检测到德/意/欧 B 区或美/日 A 区锁区原盘时，自动以兼容区域重载，零手动干预"),
                                                            |ui| {
                                                                clean_checkbox(
                                                                    ui,
                                                                    p,
                                                                    &mut draft.auto_match_region,
                                                                    "打开锁区原盘时自动匹配兼容区域",
                                                                );
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "首选菜单语言",
                                                            Some("留空沿用原盘默认；支持中/日/英/德/意/法"),
                                                            |ui| {
                                                                ui.horizontal_wrapped(|ui| {
                                                                    for (code, lbl) in [
                                                                        ("", "原盘默认"),
                                                                        ("zh", "中文"),
                                                                        ("ja", "日本語"),
                                                                        ("en", "English"),
                                                                        ("de", "Deutsch"),
                                                                        ("it", "Italiano"),
                                                                        ("fr", "Français"),
                                                                    ] {
                                                                        if ui
                                                                            .selectable_label(
                                                                                draft.menu_language == code,
                                                                                lbl,
                                                                            )
                                                                            .clicked()
                                                                        {
                                                                            draft.menu_language =
                                                                                code.to_string();
                                                                        }
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "自动跳过片头",
                                                            Some("打开原盘时自动静音极速跳过 FBI 警告、工作室 Logo 等片头片段直达主菜单"),
                                                            |ui| {
                                                                clean_checkbox(
                                                                    ui,
                                                                    p,
                                                                    &mut draft.auto_skip_intro,
                                                                    "打开原盘时自动跳过片头直达主菜单",
                                                                );
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "防悬停误触",
                                                            Some("部分日版菜单存在 auto_action 按钮，光标经过会误跳回上一页"),
                                                            |ui| {
                                                                clean_checkbox(
                                                                    ui,
                                                                    p,
                                                                    &mut draft.disable_menu_mouse_hover,
                                                                    "锁定视频区鼠标悬停（仅响应点击与键盘遥控）",
                                                                );
                                                            },
                                                        );
                                                    }
                                                    SettingsTab::Hdr => {
                                                        let mut gpu_dirty = false;
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "映射算法",
                                                            Some("直接注入 D3D11 GPU 着色器实时生效（零重启）：BT.2390 与 libplacebo 同源，肤色与高光最均衡"),
                                                            |ui| {
                                                                ui.horizontal_wrapped(|ui| {
                                                                    for algo in HdrToneMapAlgo::ALL {
                                                                        if ui
                                                                            .selectable_value(
                                                                                &mut draft.hdr_tonemap_algo,
                                                                                algo,
                                                                                algo.short_label(),
                                                                            )
                                                                            .changed()
                                                                        {
                                                                            gpu_dirty = true;
                                                                        }
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "目标亮度",
                                                            Some("SDR 显示器目标白点：数值越小画面越明亮通透（推荐 100–150 nits，默认 120 nits）"),
                                                            |ui| {
                                                                ui.vertical(|ui| {
                                                                    if ui
                                                                        .add(
                                                                            egui::Slider::new(
                                                                                &mut draft.hdr_target_nits,
                                                                                60..=350,
                                                                            )
                                                                            .step_by(5.0)
                                                                            .suffix(" nits"),
                                                                        )
                                                                        .changed()
                                                                    {
                                                                        gpu_dirty = true;
                                                                    }
                                                                    ui.horizontal(|ui| {
                                                                        for nits in [100u32, 120, 150, 203, 260] {
                                                                            if ui
                                                                                .selectable_label(
                                                                                    draft.hdr_target_nits.abs_diff(nits) <= 3,
                                                                                    format!("{nits}"),
                                                                                )
                                                                                .clicked()
                                                                            {
                                                                                draft.hdr_target_nits = nits;
                                                                                gpu_dirty = true;
                                                                            }
                                                                        }
                                                                    });
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "源峰值基准",
                                                            Some("HDR10 母版峰值假设：大多数 UHD 蓝光为 1000 nits，极少数高光母版为 4000 nits"),
                                                            |ui| {
                                                                ui.vertical(|ui| {
                                                                    if ui
                                                                        .add(
                                                                            egui::Slider::new(
                                                                                &mut draft.hdr_source_peak,
                                                                                400..=10000,
                                                                            )
                                                                            .step_by(100.0)
                                                                            .suffix(" nits"),
                                                                        )
                                                                        .changed()
                                                                    {
                                                                        gpu_dirty = true;
                                                                    }
                                                                    ui.horizontal(|ui| {
                                                                        for pk in [1000u32, 2000, 4000] {
                                                                            if ui
                                                                                .selectable_label(
                                                                                    draft.hdr_source_peak.abs_diff(pk) <= 50,
                                                                                    format!("{pk}"),
                                                                                )
                                                                                .clicked()
                                                                            {
                                                                                draft.hdr_source_peak = pk;
                                                                                gpu_dirty = true;
                                                                            }
                                                                        }
                                                                    });
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "显示输出策略",
                                                            Some("「强制映射 SDR」适合普通 SDR 屏且可实时调亮；「直通 HDR」适合已开 Windows HDR 的显示器（切换需重载引擎）"),
                                                            |ui| {
                                                                ui.horizontal(|ui| {
                                                                    for m in [
                                                                        HdrOutputMode::ForceSdr,
                                                                        HdrOutputMode::Auto,
                                                                        HdrOutputMode::Passthrough,
                                                                    ] {
                                                                        ui.selectable_value(
                                                                            &mut draft.hdr_output_mode,
                                                                            m,
                                                                            m.label(),
                                                                        );
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "菜单图形映射",
                                                            Some("4K HDR10 原盘的 BD-J 按钮、章节缩略图与 PGS 字幕多采用 PQ+BT.2020 编码，开启后实时同步映射为清透 SDR"),
                                                            |ui| {
                                                                if clean_checkbox(
                                                                    ui,
                                                                    p,
                                                                    &mut draft.hdr_spu_tonemap,
                                                                    "4K 菜单按钮、章节图与字幕层同步 HDR→SDR 映射",
                                                                )
                                                                .clicked()
                                                                {
                                                                    gpu_dirty = true;
                                                                }
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "原生截图映射",
                                                            Some("截取 4K HDR 正片原生 PNG 时同步执行同源 HDR→SDR 映射，避免导出惨灰 PQ 原图"),
                                                            |ui| {
                                                                clean_checkbox(
                                                                    ui,
                                                                    p,
                                                                    &mut draft.hdr_snapshot_tonemap,
                                                                    "原生 4K 截图同步转为 SDR 色彩",
                                                                );
                                                            },
                                                        );
                                                        if gpu_dirty {
                                                            DiscSnapApp::sync_hdr_params_to_gpu(draft);
                                                        }
                                                        ui.add_space(4.0);
                                                        let sig = crate::d3d11_spu_fix::current_hdr_kind();
                                                        let pl = if crate::hdmv::ffmpeg_has_libplacebo() {
                                                            "libplacebo 就绪"
                                                        } else {
                                                            "zscale 回退"
                                                        };
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "实时信号: {} · D3D11 GPU 热注入 · 离线导出: {pl}",
                                                                sig.label()
                                                            ))
                                                            .monospace()
                                                            .size(11.0)
                                                            .color(p.text_muted),
                                                        );
                                                    }
                                                    SettingsTab::ImageHost => {
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "图床服务",
                                                            Some("Pixhost / Slow.pics 免 API Key 开箱即用（Slow.pics 自动关闭 Optimize images 保留原画无损 PNG，批量上传合并为单个合集）；支持 PicX (picx.cx) / ImgBB / Chevereto / Lsky Pro 及自定义 HTTP"),
                                                            |ui| {
                                                                ui.horizontal_wrapped(|ui| {
                                                                    for prov in ImageHostProvider::ALL {
                                                                        ui.selectable_value(
                                                                            &mut draft.image_host_provider,
                                                                            prov,
                                                                            prov.label(),
                                                                        );
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        if draft.image_host_provider == ImageHostProvider::SlowPics {
                                                            setting_row(
                                                                ui,
                                                                p,
                                                                "账号 Cookie",
                                                                Some("在浏览器登录 slow.pics 后从开发者工具复制请求头 Cookie（含 SLW_SESSION）粘贴至此，上传合集将归属账号并支持删图；留空为匿名上传"),
                                                                |ui| {
                                                                    ui.horizontal(|ui| {
                                                                        ui.add(
                                                                            egui::TextEdit::singleline(
                                                                                &mut draft.slowpics_cookie,
                                                                            )
                                                                            .password(true)
                                                                            .hint_text("SLW_SESSION=...（留空匿名）")
                                                                            .desired_width(220.0),
                                                                        );
                                                                        let btn_lbl = if slowpics_verifying {
                                                                            "验证中..."
                                                                        } else {
                                                                            "验证登录"
                                                                        };
                                                                        if icon_text_button(
                                                                            ui,
                                                                            p,
                                                                            None,
                                                                            btn_lbl,
                                                                            false,
                                                                            !slowpics_verifying,
                                                                            false,
                                                                            false,
                                                                            "向 slow.pics 实时验证当前 Cookie 是否有效登录",
                                                                        )
                                                                        .clicked()
                                                                        {
                                                                            verify_slowpics_cfg = Some(
                                                                                crate::image_host::ImageHostConfig::from_app(draft),
                                                                            );
                                                                        }
                                                                    });
                                                                },
                                                            );
                                                            setting_row(
                                                                ui,
                                                                p,
                                                                "Browser ID",
                                                                Some("Slow.pics 浏览器标识 Cookie（可选）；留空时也会自动持久化"),
                                                                |ui| {
                                                                    ui.horizontal(|ui| {
                                                                        ui.add(
                                                                            egui::TextEdit::singleline(
                                                                                &mut draft.slowpics_browser_id,
                                                                            )
                                                                            .hint_text("可选，可自动生成")
                                                                            .desired_width(220.0),
                                                                        );
                                                                        if icon_text_button(
                                                                            ui,
                                                                            p,
                                                                            None,
                                                                            "生成",
                                                                            false,
                                                                            true,
                                                                            false,
                                                                            false,
                                                                            "生成新的随机 Browser ID",
                                                                        )
                                                                        .clicked()
                                                                        {
                                                                            draft.slowpics_browser_id =
                                                                                crate::image_host::generate_slowpics_browser_id();
                                                                        }
                                                                    });
                                                                },
                                                            );
                                                            if let Some((ok, ref msg)) = slowpics_status {
                                                                ui.horizontal(|ui| {
                                                                    ui.add_space(128.0);
                                                                    ui.label(
                                                                        RichText::new(msg)
                                                                            .size(11.0)
                                                                            .color(if ok { p.success } else { p.warning }),
                                                                    );
                                                                });
                                                                ui.add_space(6.0);
                                                            }
                                                        }
                                                        if draft.image_host_provider.needs_endpoint() {
                                                            setting_row(ui, p, "接口地址", None, |ui| {
                                                                ui.add(
                                                                    egui::TextEdit::singleline(
                                                                        &mut draft.image_host_endpoint,
                                                                    )
                                                                    .hint_text(
                                                                        draft
                                                                            .image_host_provider
                                                                            .default_endpoint_hint(),
                                                                    )
                                                                    .desired_width(310.0),
                                                                );
                                                            });
                                                        }
                                                        if draft.image_host_provider.needs_api_key()
                                                            || draft.image_host_provider == ImageHostProvider::Custom
                                                        {
                                                            let key_lbl = match draft.image_host_provider {
                                                                ImageHostProvider::Lsky => "API Token",
                                                                ImageHostProvider::Custom => "API Key",
                                                                _ => "API Key",
                                                            };
                                                            let hint = if draft.image_host_provider == ImageHostProvider::Custom {
                                                                "可选（作为 X-API-Key 发送）"
                                                            } else {
                                                                "填写对应图床的 API Key / Token"
                                                            };
                                                            setting_row(ui, p, key_lbl, None, |ui| {
                                                                ui.add(
                                                                    egui::TextEdit::singleline(
                                                                        &mut draft.image_host_api_key,
                                                                    )
                                                                    .password(true)
                                                                    .hint_text(hint)
                                                                    .desired_width(310.0),
                                                                );
                                                            });
                                                        }
                                                        if draft.image_host_provider == ImageHostProvider::Custom {
                                                            setting_row(ui, p, "文件字段名", None, |ui| {
                                                                ui.add(
                                                                    egui::TextEdit::singleline(
                                                                        &mut draft.image_host_field_name,
                                                                    )
                                                                    .hint_text("file")
                                                                    .desired_width(140.0),
                                                                );
                                                            });
                                                            setting_row(
                                                                ui,
                                                                p,
                                                                "自定义请求头",
                                                                Some("如 Authorization: Bearer xxx，留空不发送"),
                                                                |ui| {
                                                                    ui.add(
                                                                        egui::TextEdit::singleline(
                                                                            &mut draft.image_host_custom_header,
                                                                        )
                                                                        .hint_text("Authorization: Bearer ...")
                                                                        .desired_width(310.0),
                                                                    );
                                                                },
                                                            );
                                                            setting_row(
                                                                ui,
                                                                p,
                                                                "链接 JSON 路径",
                                                                Some("按点分路径提取链接（如 data.url），留空自动嗅探首个 https 链接"),
                                                                |ui| {
                                                                    ui.add(
                                                                        egui::TextEdit::singleline(
                                                                            &mut draft.image_host_json_path,
                                                                        )
                                                                        .hint_text("data.url（留空自动识别）")
                                                                        .desired_width(240.0),
                                                                    );
                                                                },
                                                            );
                                                        }
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "复制格式",
                                                            Some("上传成功后自动写入剪贴板的文本格式；PT 发种推荐 BBCode 缩略图或 BBCode 原图"),
                                                            |ui| {
                                                                ui.horizontal_wrapped(|ui| {
                                                                    for fmt in ImageLinkFormat::ALL {
                                                                        ui.selectable_value(
                                                                            &mut draft.image_host_link_format,
                                                                            fmt,
                                                                            fmt.label(),
                                                                        );
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "HTTP 代理",
                                                            Some("留空自动继承系统 HTTPS_PROXY / HTTP_PROXY 环境变量"),
                                                            |ui| {
                                                                ui.add(
                                                                    egui::TextEdit::singleline(
                                                                        &mut draft.image_host_proxy,
                                                                    )
                                                                    .hint_text("http://127.0.0.1:7890（可选）")
                                                                    .desired_width(240.0),
                                                                );
                                                            },
                                                        );
                                                        setting_row(ui, p, "自动上传", None, |ui| {
                                                            clean_checkbox(
                                                                ui,
                                                                p,
                                                                &mut draft.image_host_auto_upload,
                                                                "每次截图完成后自动上传图床并复制链接",
                                                            );
                                                        });
                                                    }
                                                    SettingsTab::Engine => {
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "视频解码管线",
                                                            Some("遇菜单切页背景滞后或 Still 静帧不出画时，推荐切为「软件解码」"),
                                                            |ui| {
                                                                ui.horizontal(|ui| {
                                                                    for m in [
                                                                        HwDecodeMode::Auto,
                                                                        HwDecodeMode::D3d11va,
                                                                        HwDecodeMode::Software,
                                                                    ] {
                                                                        ui.selectable_value(
                                                                            &mut draft.hw_decode,
                                                                            m,
                                                                            m.label(),
                                                                        );
                                                                    }
                                                                });
                                                            },
                                                        );
                                                        setting_row(
                                                            ui,
                                                            p,
                                                            "光盘缓冲 (ms)",
                                                            Some("NAS/SMB 网络盘建议 350~600ms，防止切菜单页时丢帧"),
                                                            |ui| {
                                                                ui.add(
                                                                    egui::Slider::new(
                                                                        &mut draft.disc_caching_ms,
                                                                        150..=1500,
                                                                    )
                                                                    .step_by(50.0)
                                                                    .suffix(" ms"),
                                                                );
                                                            },
                                                        );
                                                        setting_row(ui, p, "自定义 VLC", None, |ui| {
                                                            ui.add(
                                                                egui::TextEdit::singleline(
                                                                    &mut draft.custom_vlc,
                                                                )
                                                                .hint_text("留空使用内置 runtime\\vlc")
                                                                .desired_width(290.0),
                                                            );
                                                        });
                                                        setting_row(ui, p, "自定义 JRE", None, |ui| {
                                                            ui.add(
                                                                egui::TextEdit::singleline(
                                                                    &mut draft.custom_java,
                                                                )
                                                                .hint_text("留空使用内置 runtime\\jre8")
                                                                .desired_width(290.0),
                                                            );
                                                        });
                                                        ui.add_space(6.0);
                                                        let info_txt = format!(
                                                            "当前引擎: VLC {} ({})",
                                                            app.engine_version,
                                                            if app.bdj_ready {
                                                                "BD-J JRE 就绪"
                                                            } else {
                                                                "未检测到 JRE"
                                                            }
                                                        );
                                                        ui.label(
                                                            RichText::new(info_txt)
                                                                .monospace()
                                                                .size(11.0)
                                                                .color(p.text_muted),
                                                        );
                                                    }
                                                    SettingsTab::Shortcuts => {
                                                        setting_row(ui, p, "界面主题", None, |ui| {
                                                            ui.horizontal(|ui| {
                                                                ui.selectable_value(
                                                                    &mut draft.theme_mode,
                                                                    ThemeMode::Dark,
                                                                    "深邃影院暗色",
                                                                );
                                                                ui.selectable_value(
                                                                    &mut draft.theme_mode,
                                                                    ThemeMode::Light,
                                                                    "柔和纸白亮色",
                                                                );
                                                            });
                                                        });
                                                        ui.add_space(6.0);
                                                        draw_shortcuts_grid(ui, p);
                                                    }
                                                }
                                                    });
                                                });
                                            }
                                        });
                                },
                            );
                        },
                    );

                    draw_line(ui, p.hairline);

                    // 底栏按钮
                    egui::Frame::none()
                        .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                        .show(ui, |ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if primary_action_button(
                                    ui,
                                    p,
                                    Icon::OkCircle,
                                    "保存并应用",
                                    true,
                                    "若修改了区域码/语言/解码设置将自动无缝重载引擎",
                                )
                                .clicked()
                                {
                                    should_apply = true;
                                }
                                if icon_text_button(
                                    ui,
                                    p,
                                    None,
                                    "取消",
                                    false,
                                    true,
                                    false,
                                    false,
                                    "",
                                )
                                .clicked()
                                {
                                    should_close = true;
                                }
                            });
                        });
                });
        });

    if let Some(cfg) = verify_slowpics_cfg {
        app.verify_slowpics_async(cfg);
    }

    if should_apply {
        if let Some(new_cfg) = app.draft_cfg.take() {
            app.reload_engine_with_cfg(new_cfg, ctx);
        }
        app.close_modal();
    } else if should_close {
        app.close_modal();
    }
}

/// 自绘高对比圆角 4px 复选框（未选中清晰边框、选中主色填充 + 锐利矢量勾，消除默认暗色圆框隐身问题）。
fn clean_checkbox(ui: &mut Ui, p: &Palette, checked: &mut bool, label: &str) -> egui::Response {
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), p.text_primary);
    let box_sz = 15.0;
    let total_w = box_sz + 8.0 + galley.size().x + 2.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, 24.0), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
    }
    if ui.is_rect_visible(rect) {
        let cy = rect.center().y;
        let box_rect = Rect::from_center_size(pos2(rect.min.x + box_sz * 0.5, cy), vec2(box_sz, box_sz));
        let (fill, stroke) = if *checked {
            let bg = if resp.hovered() { p.accent_hover } else { p.accent };
            (bg, Stroke::new(1.0, bg))
        } else if resp.hovered() {
            (p.surface_hover, Stroke::new(1.2, p.text_secondary))
        } else {
            (p.surface, Stroke::new(1.2, p.border))
        };
        ui.painter().rect(box_rect, Rounding::same(4.0), fill, stroke);
        if *checked {
            // 居中抗锯齿矢量对勾
            let x = box_rect.min.x;
            let y = box_rect.min.y;
            let pts = vec![
                pos2(x + 3.4, y + 7.8),
                pos2(x + 6.4, y + 10.8),
                pos2(x + 11.8, y + 4.4),
            ];
            ui.painter()
                .add(egui::Shape::line(pts, Stroke::new(1.8, Color32::WHITE)));
        }
        ui.painter().text(
            pos2(rect.min.x + box_sz + 8.0, cy),
            Align2::LEFT_CENTER,
            label,
            font,
            p.text_primary,
        );
    }
    resp
}

fn setting_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    help: Option<&str>,
    content: impl FnOnce(&mut Ui),
) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        // 严格锁定 118px 不可收缩左列，确保全部设置页右列输入控件沿垂直基准线对齐
        let (lbl_rect, _) = ui.allocate_exact_size(vec2(118.0, 24.0), Sense::hover());
        let lbl_font = FontId::proportional(12.5);
        let lbl_w = ui
            .painter()
            .layout_no_wrap(label.to_string(), lbl_font.clone(), p.text_secondary)
            .size()
            .x;
        if ui.is_rect_visible(lbl_rect) {
            ui.painter().text(
                pos2(lbl_rect.min.x, lbl_rect.center().y),
                Align2::LEFT_CENTER,
                label,
                lbl_font,
                p.text_secondary,
            );
        }
        if let Some(tip) = help {
            let ix = (lbl_rect.min.x + lbl_w + 11.5).min(lbl_rect.max.x - 7.5);
            let ir = Rect::from_center_size(pos2(ix, lbl_rect.center().y), vec2(15.0, 15.0));
            let hr = ui.interact(ir, ui.make_persistent_id(("setting_help", label)), Sense::hover());
            if ui.is_rect_visible(ir) {
                let col = if hr.hovered() { p.accent_text } else { p.text_muted };
                crate::icons::paint_icon(
                    ui.painter(),
                    Rect::from_center_size(ir.center(), vec2(13.0, 13.0)),
                    Icon::Info,
                    col,
                );
            }
            crate::tooltip::hover_tip(&hr, tip);
        }
        ui.vertical(|ui| {
            ui.set_min_height(24.0);
            content(ui);
        });
    });
    ui.add_space(10.0);
}

fn show_lightbox_modal(app: &mut DiscSnapApp, ctx: &egui::Context, p: &Palette, idx: usize) {
    let Some(shot_info) = app.gallery.get(idx).map(|s| {
        (
            s.path.clone(),
            s.title.clone(),
            s.width,
            s.height,
            s.file_bytes,
            s.time_label.clone(),
        )
    }) else {
        app.close_modal();
        return;
    };
    let (path, title, w, h, bytes, _time_label) = shot_info;

    // 懒加载全分辨率无损纹理（仅加载当前查看的单张）
    let need_load = app
        .lightbox_cache
        .as_ref()
        .map(|(cached_p, _, _)| *cached_p != path)
        .unwrap_or(true);
    if need_load {
        if let Ok(dyn_img) = image::open(&path) {
            let rgba = dyn_img.to_rgba8();
            let (iw, ih) = rgba.dimensions();
            let ci = egui::ColorImage::from_rgba_unmultiplied(
                [iw as usize, ih as usize],
                rgba.as_raw(),
            );
            let tex = ctx.load_texture(
                format!("lightbox_{}", path.display()),
                ci,
                egui::TextureOptions::LINEAR,
            );
            app.lightbox_cache = Some((path.clone(), tex, [iw as usize, ih as usize]));
        }
    }

    let screen = ctx.screen_rect();
    let total = app.gallery.len();
    let mut action_close = false;
    let mut action_nav: Option<usize> = None;
    let mut action_delete = false;

    // 滚轮缩放
    let scroll_y = ctx.input(|i| i.raw_scroll_delta.y);
    if scroll_y.abs() > 0.1 {
        let factor = if scroll_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
        app.lightbox_zoom = (app.lightbox_zoom * factor).clamp(0.25, 4.0);
    }

    egui::Area::new(egui::Id::new("lightbox_modal"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.vertical(|ui| {
                // 顶部悬浮操作条
                egui::Frame::none()
                    .fill(p.chrome)
                    .inner_margin(egui::Margin::symmetric(14.0, 8.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let right_reserved = 408.0;
                            let left_avail = (ui.available_width() - right_reserved).max(140.0);
                            ui.allocate_ui_with_layout(
                                vec2(left_avail, 28.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(format!("{}/{}", idx + 1, total))
                                            .monospace()
                                            .size(12.0)
                                            .color(p.accent_text),
                                    );
                                    let title_w = (ui.available_width() - 210.0).max(80.0);
                                    let tr = ui.add_sized(
                                        vec2(title_w, 20.0),
                                        egui::Label::new(
                                            RichText::new(&title)
                                                .size(12.5)
                                                .color(p.text_primary)
                                                .strong(),
                                        )
                                        .truncate(),
                                    );
                                    crate::tooltip::hover_tip(&tr, &title);
                                    ui.label(
                                        RichText::new(format!(
                                            "{w}×{h} · {} · {:.0}%",
                                            format_bytes(bytes),
                                            app.lightbox_zoom * 100.0
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(p.text_secondary),
                                    );
                                },
                            );

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if icon_button(
                                    ui,
                                    p,
                                    Icon::Close,
                                    vec2(28.0, 28.0),
                                    15.0,
                                    true,
                                    false,
                                    "关闭灯箱 (Esc)",
                                )
                                .clicked()
                                {
                                    action_close = true;
                                }
                                if icon_button(
                                    ui,
                                    p,
                                    Icon::Trash,
                                    vec2(28.0, 28.0),
                                    15.0,
                                    true,
                                    false,
                                    "移入回收站",
                                )
                                .clicked()
                                {
                                    action_delete = true;
                                }
                                if icon_button(
                                    ui,
                                    p,
                                    Icon::FolderLocate,
                                    vec2(28.0, 28.0),
                                    15.0,
                                    true,
                                    false,
                                    "资源管理器定位",
                                )
                                .clicked()
                                {
                                    open_in_explorer(&path);
                                }
                                if icon_button(
                                    ui,
                                    p,
                                    Icon::ExternalLink,
                                    vec2(28.0, 28.0),
                                    15.0,
                                    true,
                                    false,
                                    "系统看图打开",
                                )
                                .clicked()
                                {
                                    open_default_viewer(&path);
                                }
                                let lb_uploading = app.uploading_shots.contains(&path);
                                let lb_uploaded = app.uploaded_shots.get(&path).cloned();
                                let (up_ic, up_lbl, up_tip) = if lb_uploading {
                                    (Icon::CloudUpload, "上传中...", "正在上传至图床".to_string())
                                } else if let Some(ref u) = lb_uploaded {
                                    (
                                        Icon::Link,
                                        "复制外链",
                                        format!("已上传至 {} · 点击复制\n{}", u.provider.label(), u.direct_url),
                                    )
                                } else {
                                    (
                                        Icon::CloudUpload,
                                        "上传图床",
                                        format!("上传至 {} 并复制链接", app.cfg.image_host_provider.label()),
                                    )
                                };
                                if icon_text_button(
                                    ui,
                                    p,
                                    Some(up_ic),
                                    up_lbl,
                                    false,
                                    !lb_uploading,
                                    lb_uploaded.is_some(),
                                    false,
                                    &up_tip,
                                )
                                .clicked()
                                {
                                    let force = ui.input(|i| i.modifiers.shift);
                                    app.upload_shot(path.clone(), force);
                                }
                                if icon_text_button(
                                    ui,
                                    p,
                                    Some(Icon::Copy),
                                    "复制原图",
                                    false,
                                    true,
                                    false,
                                    false,
                                    "复制无损 PNG 到剪贴板",
                                )
                                .clicked()
                                {
                                    copy_image_file_async(path.clone());
                                    app.set_toast("已复制到剪贴板", false, 2);
                                }
                                if icon_text_button(
                                    ui,
                                    p,
                                    None,
                                    if (app.lightbox_zoom - 1.0).abs() < 0.05 {
                                        "适应"
                                    } else {
                                        "重置 100%"
                                    },
                                    false,
                                    true,
                                    false,
                                    true,
                                    "滚轮可自由缩放",
                                )
                                .clicked()
                                {
                                    app.lightbox_zoom = 1.0;
                                }
                            });
                        });
                    });

                // 图像画布 + 左右翻页
                let avail = ui.available_size();
                let (canvas_rect, _) = ui.allocate_exact_size(avail, Sense::hover());

                if let Some((_, ref tex, [iw, ih])) = app.lightbox_cache {
                    let max_w = (canvas_rect.width() - 96.0).max(120.0);
                    let max_h = (canvas_rect.height() - 36.0).max(120.0);
                    let fit = (max_w / iw.max(1) as f32).min(max_h / ih.max(1) as f32).min(1.0);
                    let draw_sz = vec2(iw as f32, ih as f32) * (fit * app.lightbox_zoom);
                    let img_rect = Rect::from_center_size(canvas_rect.center(), draw_sz);
                    ui.painter().image(
                        tex.id(),
                        img_rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }

                // 左右翻页悬浮按钮
                if idx > 0 {
                    let l_rect = Rect::from_center_size(
                        pos2(canvas_rect.min.x + 28.0, canvas_rect.center().y),
                        vec2(36.0, 48.0),
                    );
                    let resp = ui.interact(l_rect, ui.id().with("lb_prev"), Sense::click());
                    ui.painter().rect_filled(
                        l_rect,
                        Rounding::same(8.0),
                        if resp.hovered() { p.surface_hover } else { p.chrome },
                    );
                    crate::icons::paint_icon(
                        ui.painter(),
                        Rect::from_center_size(l_rect.center(), vec2(20.0, 20.0)),
                        Icon::ChevronLeft,
                        p.text_primary,
                    );
                    if resp.clicked() {
                        action_nav = Some(idx - 1);
                    }
                }
                if idx + 1 < total {
                    let r_rect = Rect::from_center_size(
                        pos2(canvas_rect.max.x - 28.0, canvas_rect.center().y),
                        vec2(36.0, 48.0),
                    );
                    let resp = ui.interact(r_rect, ui.id().with("lb_next"), Sense::click());
                    ui.painter().rect_filled(
                        r_rect,
                        Rounding::same(8.0),
                        if resp.hovered() { p.surface_hover } else { p.chrome },
                    );
                    crate::icons::paint_icon(
                        ui.painter(),
                        Rect::from_center_size(r_rect.center(), vec2(20.0, 20.0)),
                        Icon::ChevronRight,
                        p.text_primary,
                    );
                    if resp.clicked() {
                        action_nav = Some(idx + 1);
                    }
                }
            });
        });

    if action_close {
        app.close_modal();
    } else if action_delete {
        app.delete_gallery_shot(idx);
    } else if let Some(next) = action_nav {
        app.modal = ActiveModal::Lightbox(next);
        app.lightbox_zoom = 1.0;
    }
}

#[derive(Clone)]
enum PaletteCmd {
    OpenFolder,
    OpenFile,
    PasteOpen,
    Snap,
    SkipIntro,
    TopMenu,
    PopupMenu,
    ToggleHoverLock,
    OpenBdInfo,
    CopyBdInfoSummary,
    OpenHdrSettings,
    SetHdrAlgo(HdrToneMapAlgo),
    ToggleTheme,
    OpenSettings,
    OpenShortcuts,
    SwitchDisc(usize),
    SetTitle(i32),
    SetChapter(i32),
    SetRegion(&'static str),
    OpenRecent(PathBuf),
}

fn show_command_palette(app: &mut DiscSnapApp, ctx: &egui::Context, p: &Palette) {
    let mut entries: Vec<(String, String, PaletteCmd)> = Vec::new();
    let has_disc = app.active_disc().is_some();

    if has_disc {
        entries.push(("截取无损 PNG 并复制".into(), "F12".into(), PaletteCmd::Snap));
        entries.push((
            if app.is_intro_skipping() {
                "停止跳过片头（恢复 1× 与声音）".into()
            } else {
                "一键跳过片头直达主菜单".into()
            },
            "N".into(),
            PaletteCmd::SkipIntro,
        ));
        entries.push(("跳转到主菜单 (Top Menu)".into(), "M".into(), PaletteCmd::TopMenu));
        entries.push(("唤起弹窗菜单 (Pop-up Menu)".into(), "P".into(), PaletteCmd::PopupMenu));
        entries.push(("查看 BDInfo 原盘轨道与码率详情".into(), "BDInfo".into(), PaletteCmd::OpenBdInfo));
        if app.bdinfo_report.is_some() {
            entries.push(("复制 BDInfo Quick Summary 报告".into(), "剪贴板".into(), PaletteCmd::CopyBdInfoSummary));
        }
        entries.push((
            if app.cfg.disable_menu_mouse_hover {
                "恢复菜单鼠标悬停响应".into()
            } else {
                "锁定菜单鼠标悬停（防 auto_action 误跳页）".into()
            },
            "菜单".into(),
            PaletteCmd::ToggleHoverLock,
        ));
    }

    if let Some(ref col) = app.collection {
        if col.discs.len() > 1 {
            for (i, d) in col.discs.iter().enumerate() {
                entries.push((
                    format!("切换碟片: {}", d.short_label),
                    format!("{}/{}", i + 1, col.discs.len()),
                    PaletteCmd::SwitchDisc(i),
                ));
            }
        }
    }

    for t in app.snap.titles.iter().take(20) {
        entries.push((
            format!("跳转标题: {}", t.name),
            if t.duration_ms > 0 {
                fmt_ms(t.duration_ms)
            } else {
                "菜单".into()
            },
            PaletteCmd::SetTitle(t.index),
        ));
    }
    for c in app.snap.chapters.iter().take(24) {
        entries.push((
            format!("跳转章节: {}", c.name),
            fmt_ms(c.time_offset_ms),
            PaletteCmd::SetChapter(c.index),
        ));
    }

    entries.push(("打开原盘 / 合集文件夹...".into(), "Ctrl+Shift+O".into(), PaletteCmd::OpenFolder));
    entries.push(("打开 ISO 镜像 / 视频文件...".into(), "Ctrl+O".into(), PaletteCmd::OpenFile));
    entries.push(("从剪贴板路径打开".into(), "Ctrl+V".into(), PaletteCmd::PasteOpen));
    entries.push(("切换蓝光区域码 → A 区 (日/美/港)".into(), "Region A".into(), PaletteCmd::SetRegion("A")));
    entries.push(("切换蓝光区域码 → B 区 (欧/德/意)".into(), "Region B".into(), PaletteCmd::SetRegion("B")));
    entries.push(("切换蓝光区域码 → C 区 (中/俄)".into(), "Region C".into(), PaletteCmd::SetRegion("C")));
    entries.push(("HDR 亮度映射设置...".into(), "HDR".into(), PaletteCmd::OpenHdrSettings));
    entries.push(("HDR 映射 → BT.2390 (推荐)".into(), "0ms".into(), PaletteCmd::SetHdrAlgo(HdrToneMapAlgo::Bt2390)));
    entries.push(("HDR 映射 → Mobius".into(), "0ms".into(), PaletteCmd::SetHdrAlgo(HdrToneMapAlgo::Mobius)));
    entries.push(("HDR 映射 → ACES Filmic".into(), "0ms".into(), PaletteCmd::SetHdrAlgo(HdrToneMapAlgo::Aces)));
    entries.push(("切换深色 / 浅色外观主题".into(), "外观".into(), PaletteCmd::ToggleTheme));
    entries.push(("打开设置".into(), "偏好".into(), PaletteCmd::OpenSettings));
    entries.push(("查看快捷键一览".into(), "F1".into(), PaletteCmd::OpenShortcuts));

    for r in app.cfg.recent_discs.iter().take(5) {
        entries.push((
            format!("最近打开: {}", r.name),
            r.badge.clone(),
            PaletteCmd::OpenRecent(PathBuf::from(&r.path)),
        ));
    }

    let q = app.cmd_query.trim().to_ascii_lowercase();
    let filtered: Vec<(String, String, PaletteCmd)> = entries
        .into_iter()
        .filter(|(title, hint, _)| {
            q.is_empty()
                || title.to_ascii_lowercase().contains(&q)
                || hint.to_ascii_lowercase().contains(&q)
        })
        .take(12)
        .collect();

    if app.cmd_selected >= filtered.len() {
        app.cmd_selected = 0;
    }

    let mut exec_cmd: Option<PaletteCmd> = None;

    ctx.input(|i| {
        if i.key_pressed(egui::Key::ArrowDown) && !filtered.is_empty() {
            app.cmd_selected = (app.cmd_selected + 1) % filtered.len();
        }
        if i.key_pressed(egui::Key::ArrowUp) && !filtered.is_empty() {
            app.cmd_selected = (app.cmd_selected + filtered.len() - 1) % filtered.len();
        }
        if i.key_pressed(egui::Key::Enter) {
            if let Some((_, _, cmd)) = filtered.get(app.cmd_selected) {
                exec_cmd = Some(cmd.clone());
            }
        }
    });

    egui::Area::new(egui::Id::new("cmd_palette_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 76.0))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(p.chrome)
                .stroke(Stroke::new(1.0, p.border))
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::same(10.0))
                .show(ui, |ui| {
                    ui.set_width(500.0);
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut app.cmd_query)
                            .hint_text("搜索命令、碟片、标题、章节或最近记录...")
                            .desired_width(480.0),
                    );
                    if app.cmd_focus_once {
                        edit.request_focus();
                        app.cmd_focus_once = false;
                    }
                    ui.add_space(6.0);
                    draw_line(ui, p.hairline);
                    ui.add_space(4.0);

                    if filtered.is_empty() {
                        ui.label(
                            RichText::new("无匹配项")
                                .size(12.0)
                                .color(p.text_muted),
                        );
                    } else {
                        for (i, (title, hint, cmd)) in filtered.iter().enumerate() {
                            let sel = i == app.cmd_selected;
                            let (r, resp) = ui.allocate_exact_size(vec2(480.0, 30.0), Sense::click());
                            if ui.is_rect_visible(r) {
                                let bg = if sel {
                                    p.accent_soft
                                } else if resp.hovered() {
                                    p.surface_hover
                                } else {
                                    Color32::TRANSPARENT
                                };
                                if bg != Color32::TRANSPARENT {
                                    ui.painter().rect_filled(r, Rounding::same(6.0), bg);
                                }
                                ui.painter().text(
                                    pos2(r.min.x + 10.0, r.center().y),
                                    Align2::LEFT_CENTER,
                                    title,
                                    FontId::proportional(12.5),
                                    if sel { p.accent_text } else { p.text_primary },
                                );
                                ui.painter().text(
                                    pos2(r.max.x - 10.0, r.center().y),
                                    Align2::RIGHT_CENTER,
                                    hint,
                                    FontId::monospace(11.0),
                                    p.text_muted,
                                );
                            }
                            if resp.clicked() {
                                exec_cmd = Some(cmd.clone());
                            }
                        }
                    }
                });
        });

    if let Some(cmd) = exec_cmd {
        app.close_modal();
        match cmd {
            PaletteCmd::OpenFolder => app.pick_open_folder(),
            PaletteCmd::OpenFile => app.pick_open_file(None),
            PaletteCmd::PasteOpen => app.open_from_clipboard_path(),
            PaletteCmd::Snap => app.request_snapshot(true),
            PaletteCmd::SkipIntro => app.toggle_skip_intro(),
            PaletteCmd::TopMenu => app.send_cmd(VlcCmd::GotoTopMenu),
            PaletteCmd::PopupMenu => app.send_cmd(VlcCmd::Navigate(crate::vlc::NAV_POPUP)),
            PaletteCmd::ToggleHoverLock => {
                app.cfg.disable_menu_mouse_hover = !app.cfg.disable_menu_mouse_hover;
                crate::config::save_config(&app.cfg);
                if let Some(ref h) = app.host {
                    h.set_suppress_hover(app.cfg.disable_menu_mouse_hover);
                }
            }
            PaletteCmd::OpenBdInfo => {
                app.cfg.show_side_panel = true;
                app.side_tab = SideTab::BdInfo;
                crate::config::save_config(&app.cfg);
                if app.bdinfo_report.is_some() {
                    app.open_modal(ActiveModal::BdInfo);
                }
            }
            PaletteCmd::CopyBdInfoSummary => {
                if let Some(ref rep) = app.bdinfo_report {
                    let txt = rep.format_quick_summary(app.bdinfo_selected_pl);
                    app.copy_text_to_clipboard(txt, "已复制 BDInfo 摘要报告");
                }
            }
            PaletteCmd::OpenHdrSettings => {
                app.settings_tab = SettingsTab::Hdr;
                app.open_modal(ActiveModal::Settings);
            }
            PaletteCmd::SetHdrAlgo(algo) => {
                app.cfg.hdr_tonemap_algo = algo;
                DiscSnapApp::sync_hdr_params_to_gpu(&app.cfg);
                crate::config::save_config(&app.cfg);
                app.set_toast(format!("HDR 映射: {}", algo.label()), false, 2);
            }
            PaletteCmd::ToggleTheme => {
                let next = if app.cfg.theme_mode == ThemeMode::Dark {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                };
                app.set_theme(ctx, next);
            }
            PaletteCmd::OpenSettings => app.open_modal(ActiveModal::Settings),
            PaletteCmd::OpenShortcuts => app.open_modal(ActiveModal::Shortcuts),
            PaletteCmd::SwitchDisc(i) => app.activate_disc_index(i),
            PaletteCmd::SetTitle(t) => app.send_cmd(VlcCmd::SetTitle(t)),
            PaletteCmd::SetChapter(c) => app.send_cmd(VlcCmd::SetChapter(c)),
            PaletteCmd::SetRegion(r) => {
                let mut c = app.cfg.clone();
                c.bluray_region = r.to_string();
                app.reload_engine_with_cfg(c, ctx);
            }
            PaletteCmd::OpenRecent(path) => app.open_path(&path, None),
        }
    }
}

fn show_shortcuts_modal(app: &mut DiscSnapApp, ctx: &egui::Context, p: &Palette) {
    let mut close = false;
    egui::Area::new(egui::Id::new("shortcuts_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(p.chrome)
                .stroke(Stroke::new(1.0, p.border))
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::same(16.0))
                .show(ui, |ui| {
                    ui.set_width(480.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("快捷键一览")
                                .size(15.0)
                                .color(p.text_primary)
                                .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_button(
                                ui,
                                p,
                                Icon::Close,
                                vec2(24.0, 24.0),
                                13.0,
                                true,
                                false,
                                "关闭 (Esc)",
                            )
                            .clicked()
                            {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    draw_shortcuts_grid(ui, p);
                });
        });
    if close {
        app.close_modal();
    }
}

fn draw_shortcuts_grid(ui: &mut Ui, p: &Palette) {
    let rows = [
        ("F12 / S", "按当前截图模式无损截 PNG 并复制剪贴板"),
        ("Shift+F12", "强制截取含菜单 / 弹窗按钮的完整画面"),
        ("画面右键", "弹出统一快捷操作菜单"),
        ("N", "一键静音高速跳过片头直达主菜单（再按取消）"),
        ("↑ ↓ ← → + Enter", "原盘菜单焦点导航与激活"),
        ("M / P", "顶部主菜单 / 正片弹窗菜单"),
        ("Space / E", "暂停继续 / 步进下一帧"),
        ("[ / ] 或 Shift+←/→", "快退 / 快进 10 秒"),
        ("F", "快速切换 1× / 8× 播放倍速"),
        ("X / 画面滚轮", "静音 / 平滑调节音量"),
        ("F11 / Esc", "全屏切换 / 退出模态或全屏"),
        ("Ctrl+O / Ctrl+Shift+O", "打开 ISO/视频 / 打开文件夹"),
        ("Ctrl+V / Ctrl+C", "粘贴路径打开 / 复制最新截图"),
        ("Ctrl+K / F1", "全局命令面板 / 快捷键一览"),
    ];
    for (k, v) in rows {
        let row_w = ui.available_width().max(340.0);
        let (rect, _) = ui.allocate_exact_size(vec2(row_w, 25.0), Sense::hover());
        if ui.is_rect_visible(rect) {
            let key_font = FontId::monospace(11.0);
            let kw = ui
                .painter()
                .layout_no_wrap(k.to_string(), key_font.clone(), p.accent_text)
                .size()
                .x;
            let kbd_rect = Rect::from_min_size(
                pos2(rect.min.x, rect.center().y - 10.0),
                vec2((kw + 12.0).min(168.0), 20.0),
            );
            ui.painter().rect(
                kbd_rect,
                Rounding::same(4.0),
                p.surface,
                Stroke::new(1.0, p.hairline),
            );
            ui.painter().text(
                pos2(kbd_rect.min.x + 6.0, kbd_rect.center().y),
                Align2::LEFT_CENTER,
                k,
                key_font,
                p.accent_text,
            );
            ui.painter().text(
                pos2(rect.min.x + 178.0, rect.center().y),
                Align2::LEFT_CENTER,
                v,
                FontId::proportional(12.0),
                p.text_primary,
            );
        }
    }
}

fn draw_line(ui: &mut Ui, color: Color32) {
    crate::ui::side_panel::draw_hsep(ui, color);
}

/// 专业 BDInfo 三栏联动分析器大窗（现代暗/浅双主题，对标并超越经典 BDInfoGUI）。
fn show_bdinfo_modal(app: &mut DiscSnapApp, ctx: &egui::Context, p: &Palette) {
    let Some(report) = app.bdinfo_report.clone() else {
        app.close_modal();
        return;
    };

    if app.bdinfo_selected_pl >= report.playlists.len() {
        app.bdinfo_selected_pl = 0;
    }

    let screen = ctx.screen_rect();
    let win_w = (screen.width() - 56.0).clamp(740.0, 1080.0);
    let win_h = (screen.height() - 56.0).clamp(500.0, 740.0);

    let mut should_close = false;
    let mut copy_job: Option<(String, String)> = None;
    let mut export_txt_job: Option<(String, String)> = None;
    let mut open_bdmv_dir = false;

    egui::Area::new(egui::Id::new("bdinfo_inspector_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(p.chrome)
                .stroke(Stroke::new(1.0, p.border))
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::same(0.0))
                .show(ui, |ui| {
                    ui.set_width(win_w);
                    ui.set_height(win_h);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    // 1. 顶栏 Header（52px）
                    let header_h = 52.0;
                    let sel_idx = app.bdinfo_selected_pl;
                    ui.allocate_ui_with_layout(
                        vec2(win_w, header_h),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            egui::Frame::none()
                                .inner_margin(egui::Margin::symmetric(16.0, 0.0))
                                .show(ui, |ui| {
                                    ui.set_width(win_w - 32.0);
                                    ui.set_height(header_h);
                                    ui.horizontal_centered(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        ui.label(
                                            RichText::new("BDInfo")
                                                .size(15.0)
                                                .color(p.text_primary)
                                                .strong(),
                                        );

                                        // 紧接特性单行微章（按右侧按钮预留空间安全裁剪，窄屏绝不碰撞）
                                        let badges_max_x = ui.max_rect().max.x - 372.0;
                                        for tag in report.extras_tags.iter().take(6) {
                                            let font = FontId::monospace(10.5);
                                            let est_w = ui
                                                .painter()
                                                .layout_no_wrap(tag.clone(), font, p.text_primary)
                                                .size()
                                                .x
                                                + 14.0;
                                            if ui.cursor().min.x + est_w > badges_max_x {
                                                break;
                                            }
                                            let (bg, fg) = extras_tag_colors(p, tag);
                                            draw_inline_pill(ui, tag, 10.5, bg, fg, 6.0, 2.5);
                                        }

                                        // 右侧动作组
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            if icon_button(
                                                ui,
                                                p,
                                                Icon::Close,
                                                vec2(26.0, 26.0),
                                                14.0,
                                                true,
                                                false,
                                                "关闭 (Esc)",
                                            )
                                            .clicked()
                                            {
                                                should_close = true;
                                            }
                                            if icon_text_button(
                                                ui,
                                                p,
                                                Some(Icon::ExternalLink),
                                                "导出 .txt",
                                                false,
                                                true,
                                                false,
                                                true,
                                                "将完整 BDInfo 报告另存为文本文件",
                                            )
                                            .clicked()
                                            {
                                                let base = sanitize_filename(&report.disc_label);
                                                let pl_stem = report
                                                    .playlists
                                                    .get(sel_idx)
                                                    .map(|pl| pl.name.trim_end_matches(".MPLS"))
                                                    .unwrap_or("disc");
                                                export_txt_job = Some((
                                                    format!("BDInfo_{base}_{pl_stem}.txt"),
                                                    report.format_full_report(sel_idx),
                                                ));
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
                                                "OGM 章节",
                                                false,
                                                has_ch,
                                                false,
                                                true,
                                                "复制 OGM 章节文本（MKVToolNix 兼容）",
                                            )
                                            .clicked()
                                            {
                                                copy_job = Some((
                                                    report.format_ogm_chapters(sel_idx),
                                                    "已复制 OGM 章节列表".to_string(),
                                                ));
                                            }
                                            if icon_text_button(
                                                ui,
                                                p,
                                                None,
                                                "完整报告",
                                                false,
                                                true,
                                                false,
                                                true,
                                                "复制含章节与 IG 流的完整 BDInfo 报告",
                                            )
                                            .clicked()
                                            {
                                                copy_job = Some((
                                                    report.format_full_report(sel_idx),
                                                    "已复制完整 BDInfo 报告".to_string(),
                                                ));
                                            }
                                            if primary_action_button(
                                                ui,
                                                p,
                                                Icon::Copy,
                                                "复制摘要",
                                                true,
                                                "复制标准 PT 站 BDInfo Quick Summary",
                                            )
                                            .clicked()
                                            {
                                                copy_job = Some((
                                                    report.format_quick_summary(sel_idx),
                                                    "已复制 BDInfo 摘要报告".to_string(),
                                                ));
                                            }
                                        });
                                    });
                                });
                        },
                    );

                    draw_line(ui, p.hairline);

                    // 2. 光盘摘要信息带（34px）
                    let info_h = 34.0;
                    let (info_rect, _) =
                        ui.allocate_exact_size(vec2(win_w, info_h), Sense::hover());
                    if ui.is_rect_visible(info_rect) {
                        ui.painter()
                            .rect_filled(info_rect, Rounding::ZERO, p.side_bg);
                    }
                    ui.allocate_new_ui(
                        egui::UiBuilder::new().max_rect(info_rect.shrink2(vec2(16.0, 0.0))),
                        |ui| {
                            ui.horizontal_centered(|ui| {
                                ui.spacing_mut().item_spacing.x = 14.0;
                                let title_font = FontId::proportional(12.0);
                                let title_max = (win_w * 0.28).clamp(150.0, 300.0);
                                let (shown_title, t_trunc) = truncate_with_ellipsis(
                                    ui.painter(),
                                    &report.disc_title,
                                    &title_font,
                                    title_max,
                                );
                                let t_resp = ui.label(
                                    RichText::new(shown_title)
                                        .size(12.0)
                                        .color(p.text_primary)
                                        .strong(),
                                );
                                if t_trunc {
                                    crate::tooltip::hover_tip(&t_resp, &report.disc_title);
                                }

                                let sz_txt = if win_w >= 960.0 {
                                    format!(
                                        "{} ({} B)",
                                        format_bytes(report.disc_size_bytes),
                                        fmt_thousands(report.disc_size_bytes)
                                    )
                                } else {
                                    format_bytes(report.disc_size_bytes)
                                };
                                meta_chip(ui, p, "体积", &sz_txt);
                                meta_chip(
                                    ui,
                                    p,
                                    "规范",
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
                                meta_chip(ui, p, "流文件", &format!("{} M2TS", report.stream_count));
                                if !report.region_hint.is_empty() {
                                    meta_chip(ui, p, "区域", &report.region_hint);
                                }

                                if !report.bdmv_path.is_empty() {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if icon_button(
                                            ui,
                                            p,
                                            Icon::FolderLocate,
                                            vec2(24.0, 24.0),
                                            13.5,
                                            true,
                                            false,
                                            &format!("在资源管理器定位: {}", report.bdmv_path),
                                        )
                                        .clicked()
                                        {
                                            open_bdmv_dir = true;
                                        }
                                    });
                                }
                            });
                        },
                    );

                    draw_line(ui, p.hairline);

                    // 3. 上半区：Playlists（左 57%）+ Stream Files（右 43%）并排联动
                    let remain_h = (win_h - header_h - info_h - 3.0).max(320.0);
                    let top_h = (remain_h * 0.43).clamp(168.0, 248.0);
                    let left_w = (win_w * 0.57).round();
                    let right_w = win_w - left_w - 1.0;

                    ui.allocate_ui_with_layout(
                        vec2(win_w, top_h),
                        Layout::left_to_right(Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                            // 左栏：Playlists 表格
                            ui.allocate_ui_with_layout(
                                vec2(left_w, top_h),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    show_modal_playlists_pane(
                                        app, ui, p, &report, left_w, top_h,
                                    );
                                },
                            );

                            // 中间 1px 竖分隔线
                            let (vr, _) =
                                ui.allocate_exact_size(vec2(1.0, top_h), Sense::hover());
                            ui.painter().line_segment(
                                [vr.center_top(), vr.center_bottom()],
                                Stroke::new(1.0, p.hairline),
                            );

                            // 右栏：Stream Files 表格
                            ui.allocate_ui_with_layout(
                                vec2(right_w, top_h),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    let pl = report.playlists.get(app.bdinfo_selected_pl);
                                    show_modal_segments_pane(ui, p, pl, right_w, top_h);
                                },
                            );
                        },
                    );

                    draw_line(ui, p.hairline);

                    // 4. 下半区：轨道明细 / 章节 / 标准报告预览
                    let bottom_h = (remain_h - top_h - 1.0).max(160.0);
                    let sel_idx = app.bdinfo_selected_pl;
                    let pl = report.playlists.get(sel_idx);
                    ui.allocate_ui_with_layout(
                        vec2(win_w, bottom_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            show_modal_detail_tabs(
                                app,
                                ui,
                                p,
                                &report,
                                sel_idx,
                                pl,
                                win_w,
                                bottom_h,
                                &mut copy_job,
                            );
                        },
                    );
                });
        });

    if should_close {
        app.close_modal();
    }
    if open_bdmv_dir {
        open_in_explorer(std::path::Path::new(&report.bdmv_path));
    }
    if let Some((text, toast)) = copy_job {
        app.copy_text_to_clipboard(text, &toast);
    }
    if let Some((default_name, content)) = export_txt_job {
        let initial_dir = std::path::PathBuf::from(&app.cfg.shots_dir);
        let mut dlg = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .add_filter("BDInfo 文本报告", &["txt"]);
        if initial_dir.is_dir() {
            dlg = dlg.set_directory(&initial_dir);
        }
        if let Some(dest) = dlg.save_file() {
            match std::fs::write(&dest, content) {
                Ok(_) => {
                    let fname = dest
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("BDInfo.txt");
                    app.set_toast(format!("已导出报告: {fname}"), false, 3);
                }
                Err(e) => {
                    app.set_toast(format!("导出报告失败: {e}"), true, 4);
                }
            }
        }
    }
}

fn draw_inline_pill(
    ui: &mut Ui,
    text: &str,
    font_size: f32,
    bg: Color32,
    fg: Color32,
    pad_x: f32,
    pad_y: f32,
) {
    let font = FontId::monospace(font_size);
    let g = ui.painter().layout_no_wrap(text.to_string(), font, fg);
    let size = vec2((g.size().x + pad_x * 2.0).ceil(), (g.size().y + pad_y * 2.0).ceil());
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, Rounding::same(4.0), bg);
        ui.painter().galley(
            pos2(rect.min.x + pad_x, rect.center().y - g.size().y * 0.5),
            g,
            Color32::TRANSPARENT,
        );
    }
}

fn meta_chip(ui: &mut Ui, p: &Palette, key: &str, val: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.label(RichText::new(key).size(11.0).color(p.text_muted));
        ui.label(
            RichText::new(val)
                .monospace()
                .size(11.0)
                .color(p.text_secondary),
        );
    });
}

fn show_modal_playlists_pane(
    app: &mut DiscSnapApp,
    ui: &mut Ui,
    p: &Palette,
    report: &BdInfoReport,
    width: f32,
    height: f32,
) {
    let sel_idx = app.bdinfo_selected_pl;
    let visible: Vec<usize> = report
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

    // 子栏标题条（28px）
    let bar_h = 28.0;
    let (bar_r, _) = ui.allocate_exact_size(vec2(width, bar_h), Sense::hover());
    ui.allocate_new_ui(
        egui::UiBuilder::new().max_rect(bar_r.shrink2(vec2(14.0, 0.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                let count_txt = if app.bdinfo_hide_short {
                    format!("播放列表 ({}/{})", visible.len(), report.playlists.len())
                } else {
                    format!("播放列表 ({})", report.playlists.len())
                };
                ui.label(
                    RichText::new(count_txt)
                        .size(11.5)
                        .color(p.text_secondary)
                        .strong(),
                );
                if report.playlists.len() > 8 {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let lbl = if app.bdinfo_hide_short { "显示全部" } else { "隐藏短片" };
                        let font = FontId::proportional(10.5);
                        let g = ui
                            .painter()
                            .layout_no_wrap(lbl.to_string(), font.clone(), p.text_secondary);
                        let (r, resp) =
                            ui.allocate_exact_size(vec2(g.size().x + 12.0, 18.0), Sense::click());
                        if ui.is_rect_visible(r) {
                            let (bg, fg) = if app.bdinfo_hide_short {
                                (p.accent_soft, p.accent_text)
                            } else if resp.hovered() {
                                (p.surface_hover, p.text_primary)
                            } else {
                                (p.surface, p.text_muted)
                            };
                            ui.painter().rect_filled(r, Rounding::same(4.0), bg);
                            ui.painter()
                                .text(r.center(), Align2::CENTER_CENTER, lbl, font, fg);
                        }
                        if resp.clicked() {
                            app.bdinfo_hide_short = !app.bdinfo_hide_short;
                            ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
                        }
                    });
                }
            });
        },
    );

    // 固定表头（24px）
    let th_h = 24.0;
    let (th_r, _) = ui.allocate_exact_size(vec2(width, th_h), Sense::hover());
    let c_bitrate = 72.0;
    let c_size = 76.0;
    let c_len = 72.0;
    let c_group = 46.0;
    let pad_l = 14.0;
    let pad_r = 16.0;
    let x_bitrate = th_r.max.x - pad_r;
    let x_size = x_bitrate - c_bitrate;
    let x_len = x_size - c_size;
    let x_group = x_len - c_len - c_group * 0.5;
    if ui.is_rect_visible(th_r) {
        ui.painter().rect_filled(th_r, Rounding::ZERO, p.side_bg);
        ui.painter().line_segment(
            [pos2(th_r.min.x, th_r.min.y), pos2(th_r.max.x, th_r.min.y)],
            Stroke::new(1.0, p.hairline),
        );
        ui.painter().line_segment(
            [pos2(th_r.min.x, th_r.max.y), pos2(th_r.max.x, th_r.max.y)],
            Stroke::new(1.0, p.hairline),
        );
        let hf = FontId::proportional(10.5);
        ui.painter().text(
            pos2(th_r.min.x + pad_l, th_r.center().y),
            Align2::LEFT_CENTER,
            "Playlist",
            hf.clone(),
            p.text_muted,
        );
        ui.painter().text(
            pos2(x_group, th_r.center().y),
            Align2::CENTER_CENTER,
            "Group",
            hf.clone(),
            p.text_muted,
        );
        ui.painter().text(
            pos2(x_len, th_r.center().y),
            Align2::RIGHT_CENTER,
            "Length",
            hf.clone(),
            p.text_muted,
        );
        ui.painter().text(
            pos2(x_size, th_r.center().y),
            Align2::RIGHT_CENTER,
            "Size",
            hf.clone(),
            p.text_muted,
        );
        ui.painter().text(
            pos2(x_bitrate, th_r.center().y),
            Align2::RIGHT_CENTER,
            "Bitrate",
            hf,
            p.text_muted,
        );
    }

    // 滚动行区
    let scroll_h = (height - bar_h - th_h).max(40.0);
    let zebra = if p.is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 5)
    } else {
        Color32::from_rgba_unmultiplied(15, 23, 42, 7)
    };
    egui::ScrollArea::vertical()
        .id_salt("bdinfo_modal_playlists")
        .max_height(scroll_h)
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (row_ord, &i) in visible.iter().enumerate() {
                let pl = &report.playlists[i];
                let is_sel = i == app.bdinfo_selected_pl;
                let (r, resp) = ui.allocate_exact_size(vec2(width, 25.0), Sense::click());
                if ui.is_rect_visible(r) {
                    let bg = if is_sel {
                        p.accent_soft
                    } else if resp.hovered() {
                        p.surface_hover
                    } else if row_ord % 2 == 1 {
                        zebra
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(r, Rounding::ZERO, bg);
                    }
                    if is_sel {
                        ui.painter().rect_filled(
                            Rect::from_min_max(r.min, pos2(r.min.x + 3.0, r.max.y)),
                            Rounding::ZERO,
                            p.accent,
                        );
                    }

                    let mf = FontId::monospace(11.0);
                    let fg = if is_sel { p.accent_text } else { p.text_primary };
                    let sub_fg = if is_sel { p.accent_text } else { p.text_secondary };

                    let name_x = r.min.x + pad_l;
                    let name_max_x = (x_group - c_group * 0.5 - 6.0).max(name_x + 48.0);
                    let name_clip = Rect::from_min_max(pos2(name_x, r.min.y), pos2(name_max_x, r.max.y));
                    let name_g = ui.painter().layout_no_wrap(pl.name.clone(), mf.clone(), fg);
                    ui.painter().with_clip_rect(name_clip).galley(
                        pos2(name_x, r.center().y - name_g.size().y * 0.5),
                        name_g.clone(),
                        Color32::TRANSPARENT,
                    );
                    if pl.is_main {
                        let px = name_x + name_g.size().x + 6.0;
                        if px + 28.0 <= name_max_x {
                            let pr = Rect::from_center_size(
                                pos2(px + 14.0, r.center().y),
                                vec2(28.0, 15.0),
                            );
                            ui.painter().rect_filled(
                                pr,
                                Rounding::same(3.0),
                                if is_sel { p.accent } else { p.accent_soft },
                            );
                            ui.painter().text(
                                pr.center(),
                                Align2::CENTER_CENTER,
                                "主片",
                                FontId::proportional(9.5),
                                if is_sel { Color32::WHITE } else { p.accent_text },
                            );
                        }
                    }

                    ui.painter().text(
                        pos2(x_group, r.center().y),
                        Align2::CENTER_CENTER,
                        format!("{}", pl.group),
                        mf.clone(),
                        p.text_muted,
                    );
                    ui.painter().text(
                        pos2(x_len, r.center().y),
                        Align2::RIGHT_CENTER,
                        fmt_secs(pl.duration_secs),
                        mf.clone(),
                        sub_fg,
                    );
                    ui.painter().text(
                        pos2(x_size, r.center().y),
                        Align2::RIGHT_CENTER,
                        format_bytes(pl.total_bytes),
                        mf.clone(),
                        sub_fg,
                    );
                    let br_txt = if pl.total_bitrate_kbps > 0 {
                        format!("{:.2}M", pl.total_bitrate_kbps as f64 / 1000.0)
                    } else {
                        "—".to_string()
                    };
                    ui.painter().text(
                        pos2(x_bitrate, r.center().y),
                        Align2::RIGHT_CENTER,
                        br_txt,
                        mf,
                        p.text_muted,
                    );
                }
                if resp.clicked() {
                    app.bdinfo_selected_pl = i;
                    ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
                }
            }
        });
}

fn show_modal_segments_pane(
    ui: &mut Ui,
    p: &Palette,
    pl: Option<&BdPlaylistInfo>,
    width: f32,
    height: f32,
) {
    let bar_h = 28.0;
    let (bar_r, _) = ui.allocate_exact_size(vec2(width, bar_h), Sense::hover());
    ui.allocate_new_ui(
        egui::UiBuilder::new().max_rect(bar_r.shrink2(vec2(14.0, 0.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                let heading = if let Some(pl) = pl {
                    format!("流文件 · {} ({} 段)", pl.name, pl.segments.len())
                } else {
                    "流文件".to_string()
                };
                ui.label(
                    RichText::new(heading)
                        .size(11.5)
                        .color(p.text_secondary)
                        .strong(),
                );
                if let Some(pl) = pl {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} · {:.2} Mbps",
                                format_bytes(pl.total_bytes),
                                pl.total_bitrate_kbps as f64 / 1000.0
                            ))
                            .monospace()
                            .size(10.5)
                            .color(p.text_muted),
                        );
                    });
                }
            });
        },
    );

    let th_h = 24.0;
    let (th_r, _) = ui.allocate_exact_size(vec2(width, th_h), Sense::hover());
    let pad_l = 12.0;
    let pad_r = 12.0;
    let c_size = 66.0;
    let c_len = 58.0;
    let c_in = 58.0;
    let x_size = th_r.max.x - pad_r;
    let x_len = x_size - c_size;
    let x_in = x_len - c_len;
    let x_idx = x_in - c_in - 14.0;
    if ui.is_rect_visible(th_r) {
        ui.painter().rect_filled(th_r, Rounding::ZERO, p.side_bg);
        ui.painter().line_segment(
            [pos2(th_r.min.x, th_r.min.y), pos2(th_r.max.x, th_r.min.y)],
            Stroke::new(1.0, p.hairline),
        );
        ui.painter().line_segment(
            [pos2(th_r.min.x, th_r.max.y), pos2(th_r.max.x, th_r.max.y)],
            Stroke::new(1.0, p.hairline),
        );
        let hf = FontId::proportional(10.5);
        ui.painter().text(
            pos2(th_r.min.x + pad_l, th_r.center().y),
            Align2::LEFT_CENTER,
            "Stream File",
            hf.clone(),
            p.text_muted,
        );
        ui.painter().text(
            pos2(x_idx, th_r.center().y),
            Align2::CENTER_CENTER,
            "#",
            hf.clone(),
            p.text_muted,
        );
        ui.painter().text(
            pos2(x_in, th_r.center().y),
            Align2::RIGHT_CENTER,
            "Time In",
            hf.clone(),
            p.text_muted,
        );
        ui.painter().text(
            pos2(x_len, th_r.center().y),
            Align2::RIGHT_CENTER,
            "Length",
            hf.clone(),
            p.text_muted,
        );
        ui.painter().text(
            pos2(x_size, th_r.center().y),
            Align2::RIGHT_CENTER,
            "Size",
            hf,
            p.text_muted,
        );
    }

    let scroll_h = (height - bar_h - th_h).max(40.0);
    let zebra = if p.is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 5)
    } else {
        Color32::from_rgba_unmultiplied(15, 23, 42, 7)
    };
    egui::ScrollArea::vertical()
        .id_salt("bdinfo_modal_segments")
        .max_height(scroll_h)
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let Some(pl) = pl else {
                return;
            };
            let mut acc_secs = 0.0f64;
            for (idx, seg) in pl.segments.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(width, 25.0), Sense::hover());
                if ui.is_rect_visible(r) {
                    let bg = if resp.hovered() {
                        p.surface_hover
                    } else if idx % 2 == 1 {
                        zebra
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(r, Rounding::ZERO, bg);
                    }
                    let mf = FontId::monospace(11.0);
                    ui.painter().text(
                        pos2(r.min.x + pad_l, r.center().y),
                        Align2::LEFT_CENTER,
                        format!("{}.M2TS", seg.clip_id),
                        mf.clone(),
                        p.text_primary,
                    );
                    ui.painter().text(
                        pos2(x_idx, r.center().y),
                        Align2::CENTER_CENTER,
                        format!("{}", idx + 1),
                        mf.clone(),
                        p.text_muted,
                    );
                    ui.painter().text(
                        pos2(x_in, r.center().y),
                        Align2::RIGHT_CENTER,
                        fmt_secs(acc_secs),
                        mf.clone(),
                        p.text_muted,
                    );
                    ui.painter().text(
                        pos2(x_len, r.center().y),
                        Align2::RIGHT_CENTER,
                        fmt_secs(seg.duration_secs),
                        mf.clone(),
                        p.text_secondary,
                    );
                    ui.painter().text(
                        pos2(x_size, r.center().y),
                        Align2::RIGHT_CENTER,
                        format_bytes(seg.file_bytes),
                        mf,
                        p.text_secondary,
                    );
                }
                acc_secs += seg.duration_secs;
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn show_modal_detail_tabs(
    app: &mut DiscSnapApp,
    ui: &mut Ui,
    p: &Palette,
    report: &BdInfoReport,
    sel_idx: usize,
    pl: Option<&BdPlaylistInfo>,
    width: f32,
    height: f32,
    copy_job: &mut Option<(String, String)>,
) {
    let tab_bar_h = 34.0;
    let (tb_r, _) = ui.allocate_exact_size(vec2(width, tab_bar_h), Sense::hover());
    if ui.is_rect_visible(tb_r) {
        ui.painter().rect_filled(tb_r, Rounding::ZERO, p.side_bg);
        ui.painter().line_segment(
            [pos2(tb_r.min.x, tb_r.max.y), pos2(tb_r.max.x, tb_r.max.y)],
            Stroke::new(1.0, p.hairline),
        );
    }

    let (v_cnt, a_cnt, s_cnt, ig_cnt, ch_cnt) = pl
        .map(|x| {
            (
                x.videos.len(),
                x.audios.len(),
                x.subtitles.len(),
                x.ig_streams.len(),
                x.chapters.len(),
            )
        })
        .unwrap_or((0, 0, 0, 0, 0));

    ui.allocate_new_ui(
        egui::UiBuilder::new().max_rect(tb_r.shrink2(vec2(14.0, 0.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let stream_lbl = format!("轨道明细 ({})", v_cnt + a_cnt + s_cnt + ig_cnt);
                if modal_tab_btn(
                    ui,
                    p,
                    &stream_lbl,
                    app.bdinfo_modal_tab == BdInfoModalTab::Streams,
                )
                .clicked()
                {
                    app.bdinfo_modal_tab = BdInfoModalTab::Streams;
                }
                let ch_lbl = format!("章节时间码 ({ch_cnt})");
                if modal_tab_btn(
                    ui,
                    p,
                    &ch_lbl,
                    app.bdinfo_modal_tab == BdInfoModalTab::Chapters,
                )
                .clicked()
                {
                    app.bdinfo_modal_tab = BdInfoModalTab::Chapters;
                }
                if modal_tab_btn(
                    ui,
                    p,
                    "文本报告预览",
                    app.bdinfo_modal_tab == BdInfoModalTab::Report,
                )
                .clicked()
                {
                    app.bdinfo_modal_tab = BdInfoModalTab::Report;
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    match app.bdinfo_modal_tab {
                        BdInfoModalTab::Streams => {
                            let summary = if ig_cnt > 0 {
                                format!(
                                    "{v_cnt} 视频 · {a_cnt} 音轨 · {s_cnt} 字幕 · {ig_cnt} IG"
                                )
                            } else {
                                format!("{v_cnt} 视频 · {a_cnt} 音轨 · {s_cnt} 字幕")
                            };
                            ui.label(
                                RichText::new(summary)
                                    .monospace()
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                        }
                        BdInfoModalTab::Chapters => {
                            if let Some(pl) = pl {
                                ui.label(
                                    RichText::new(format!(
                                        "总时长 {}",
                                        fmt_hms_ms(pl.duration_secs)
                                    ))
                                    .monospace()
                                    .size(10.5)
                                    .color(p.text_muted),
                                );
                            }
                        }
                        BdInfoModalTab::Report => {
                            for (kind, lbl) in [
                                (BdInfoReportKind::OgmChapters, "OGM 章节"),
                                (BdInfoReportKind::FullReport, "Full Report"),
                                (BdInfoReportKind::QuickSummary, "Quick Summary"),
                            ] {
                                let active = app.bdinfo_report_kind == kind;
                                let font = FontId::monospace(10.5);
                                let g = ui
                                    .painter()
                                    .layout_no_wrap(lbl.to_string(), font.clone(), p.text_secondary);
                                let (r, resp) = ui.allocate_exact_size(
                                    vec2(g.size().x + 12.0, 20.0),
                                    Sense::click(),
                                );
                                if ui.is_rect_visible(r) {
                                    let (bg, fg) = if active {
                                        (p.accent_soft, p.accent_text)
                                    } else if resp.hovered() {
                                        (p.surface_hover, p.text_primary)
                                    } else {
                                        (p.surface, p.text_muted)
                                    };
                                    ui.painter().rect_filled(r, Rounding::same(4.0), bg);
                                    ui.painter()
                                        .text(r.center(), Align2::CENTER_CENTER, lbl, font, fg);
                                }
                                if resp.clicked() {
                                    app.bdinfo_report_kind = kind;
                                    ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
                                }
                            }
                        }
                    }
                });
            });
        },
    );

    let body_h = (height - tab_bar_h).max(100.0);
    match app.bdinfo_modal_tab {
        BdInfoModalTab::Streams => {
            show_modal_streams_table(ui, p, pl, width, body_h, copy_job);
        }
        BdInfoModalTab::Chapters => {
            show_modal_chapters_table(ui, p, pl, width, body_h);
        }
        BdInfoModalTab::Report => {
            let mut text = match app.bdinfo_report_kind {
                BdInfoReportKind::QuickSummary => report.format_quick_summary(sel_idx),
                BdInfoReportKind::FullReport => report.format_full_report(sel_idx),
                BdInfoReportKind::OgmChapters => report.format_ogm_chapters(sel_idx),
            };
            egui::Frame::none()
                .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("bdinfo_modal_report_preview")
                        .max_height((body_h - 20.0).max(80.0))
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            ui.add_sized(
                                vec2((width - 36.0).max(200.0), (body_h - 24.0).max(80.0)),
                                egui::TextEdit::multiline(&mut text)
                                    .font(FontId::monospace(11.5))
                                    .text_color(p.text_primary)
                                    .frame(false)
                                    .interactive(true),
                            );
                        });
                });
        }
    }
}

fn modal_tab_btn(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> egui::Response {
    let font = FontId::proportional(12.0);
    let g = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), p.text_primary);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 4.0, 34.0), Sense::click());
    if ui.is_rect_visible(r) {
        let fg = if active {
            p.text_primary
        } else if resp.hovered() {
            p.text_secondary
        } else {
            p.text_muted
        };
        ui.painter()
            .text(r.center(), Align2::CENTER_CENTER, label, font, fg);
        if active {
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(r.min.x, r.max.y - 2.0), pos2(r.max.x, r.max.y)),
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

fn show_modal_streams_table(
    ui: &mut Ui,
    p: &Palette,
    pl: Option<&BdPlaylistInfo>,
    width: f32,
    height: f32,
    copy_job: &mut Option<(String, String)>,
) {
    let th_h = 24.0;
    let (th_r, _) = ui.allocate_exact_size(vec2(width, th_h), Sense::hover());
    let x_type = th_r.min.x + 14.0;
    let x_codec = x_type + 58.0;
    let x_lang = x_codec + 196.0;
    let x_pid = x_lang + 102.0;
    let x_desc = x_pid + 66.0;

    if ui.is_rect_visible(th_r) {
        ui.painter().rect_filled(th_r, Rounding::ZERO, p.chrome);
        ui.painter().line_segment(
            [pos2(th_r.min.x, th_r.max.y), pos2(th_r.max.x, th_r.max.y)],
            Stroke::new(1.0, p.hairline),
        );
        let hf = FontId::proportional(10.5);
        for (x, title) in [
            (x_type, "类型"),
            (x_codec, "Codec"),
            (x_lang, "Language"),
            (x_pid, "PID"),
            (x_desc, "Description"),
        ] {
            ui.painter().text(
                pos2(x, th_r.center().y),
                Align2::LEFT_CENTER,
                title,
                hf.clone(),
                p.text_muted,
            );
        }
    }

    let scroll_h = (height - th_h).max(60.0);
    let zebra = if p.is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 5)
    } else {
        Color32::from_rgba_unmultiplied(15, 23, 42, 7)
    };

    struct Row<'a> {
        badge: &'static str,
        badge_bg: Color32,
        badge_fg: Color32,
        codec: &'a str,
        codec_fg: Color32,
        lang: &'a str,
        pid: u16,
        desc: &'a str,
    }

    let mut rows: Vec<Row<'_>> = Vec::new();
    if let Some(pl) = pl {
        for v in &pl.videos {
            let is_dv = v.kind == StreamKind::DolbyVisionEl;
            let is_hdr = is_dv || !v.hdr_tags.is_empty();
            rows.push(Row {
                badge: if is_dv { "DV EL" } else { "VIDEO" },
                badge_bg: if is_hdr { p.uhd_bg } else { p.accent_soft },
                badge_fg: if is_hdr { p.uhd } else { p.accent_text },
                codec: &v.codec,
                codec_fg: if is_hdr { p.uhd } else { p.text_primary },
                lang: "—",
                pid: v.pid,
                desc: &v.description,
            });
        }
        for a in &pl.audios {
            let is_obj = a.is_atmos || a.is_dtsx;
            rows.push(Row {
                badge: "AUDIO",
                badge_bg: if is_obj { p.success_bg } else { p.bdj_bg },
                badge_fg: if is_obj { p.success } else { p.bdj },
                codec: &a.codec,
                codec_fg: if is_obj { p.success } else { p.text_primary },
                lang: &a.language_name,
                pid: a.pid,
                desc: &a.description,
            });
        }
        for s in &pl.subtitles {
            rows.push(Row {
                badge: "PGS",
                badge_bg: p.surface,
                badge_fg: p.text_secondary,
                codec: &s.codec,
                codec_fg: p.text_secondary,
                lang: &s.language_name,
                pid: s.pid,
                desc: &s.description,
            });
        }
        for ig in &pl.ig_streams {
            rows.push(Row {
                badge: "IG",
                badge_bg: p.warning_bg,
                badge_fg: p.warning,
                codec: &ig.codec,
                codec_fg: p.warning,
                lang: &ig.language_name,
                pid: ig.pid,
                desc: &ig.description,
            });
        }
    }

    egui::ScrollArea::vertical()
        .id_salt("bdinfo_modal_streams")
        .max_height(scroll_h)
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if rows.is_empty() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("当前播放列表未解析到轨道明细")
                            .size(12.0)
                            .color(p.text_muted),
                    );
                });
                return;
            }
            for (idx, row) in rows.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
                let desc_max_w = (r.max.x - x_desc - 16.0).max(80.0);
                let codec_font = FontId::proportional(11.5);
                let mono_font = FontId::monospace(11.0);
                let (codec_shown, _) =
                    truncate_with_ellipsis(ui.painter(), row.codec, &codec_font, 186.0);
                let (desc_shown, desc_trunc) =
                    truncate_with_ellipsis(ui.painter(), row.desc, &mono_font, desc_max_w);

                if ui.is_rect_visible(r) {
                    let bg = if resp.hovered() {
                        p.surface_hover
                    } else if idx % 2 == 1 {
                        zebra
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(r, Rounding::ZERO, bg);
                    }

                    // 左侧语义类型微章
                    let pill_r = Rect::from_center_size(
                        pos2(x_type + 22.0, r.center().y),
                        vec2(44.0, 17.0),
                    );
                    ui.painter()
                        .rect_filled(pill_r, Rounding::same(3.5), row.badge_bg);
                    ui.painter().text(
                        pill_r.center(),
                        Align2::CENTER_CENTER,
                        row.badge,
                        FontId::monospace(9.5),
                        row.badge_fg,
                    );

                    ui.painter().text(
                        pos2(x_codec, r.center().y),
                        Align2::LEFT_CENTER,
                        codec_shown,
                        codec_font,
                        row.codec_fg,
                    );
                    ui.painter().text(
                        pos2(x_lang, r.center().y),
                        Align2::LEFT_CENTER,
                        row.lang,
                        FontId::proportional(11.5),
                        p.text_secondary,
                    );
                    ui.painter().text(
                        pos2(x_pid, r.center().y),
                        Align2::LEFT_CENTER,
                        format!("0x{:04X}", row.pid),
                        mono_font.clone(),
                        p.text_muted,
                    );
                    ui.painter().text(
                        pos2(x_desc, r.center().y),
                        Align2::LEFT_CENTER,
                        desc_shown,
                        mono_font,
                        p.text_secondary,
                    );
                }
                let full_line = format!(
                    "{} | {} | 0x{:04X} | {}",
                    row.codec, row.lang, row.pid, row.desc
                );
                if desc_trunc {
                    crate::tooltip::hover_tip(&resp, &format!("{}（点击复制此轨）", row.desc));
                } else {
                    crate::tooltip::hover_tip(&resp, "点击复制此轨规格");
                }
                if resp.clicked() {
                    *copy_job = Some((full_line, "已复制轨道规格".to_string()));
                    ui.ctx().memory_mut(|m| m.surrender_focus(resp.id));
                }
            }
        });
}

fn show_modal_chapters_table(
    ui: &mut Ui,
    p: &Palette,
    pl: Option<&BdPlaylistInfo>,
    width: f32,
    height: f32,
) {
    let th_h = 24.0;
    let (th_r, _) = ui.allocate_exact_size(vec2(width, th_h), Sense::hover());
    let x_idx = th_r.min.x + 16.0;
    let x_in = x_idx + 54.0;
    let x_len = x_in + 124.0;
    let x_bar = x_len + 108.0;

    if ui.is_rect_visible(th_r) {
        ui.painter().rect_filled(th_r, Rounding::ZERO, p.chrome);
        ui.painter().line_segment(
            [pos2(th_r.min.x, th_r.max.y), pos2(th_r.max.x, th_r.max.y)],
            Stroke::new(1.0, p.hairline),
        );
        let hf = FontId::proportional(10.5);
        for (x, title) in [
            (x_idx, "#"),
            (x_in, "Time In"),
            (x_len, "Length"),
            (x_bar, "片中位置分布"),
        ] {
            ui.painter().text(
                pos2(x, th_r.center().y),
                Align2::LEFT_CENTER,
                title,
                hf.clone(),
                p.text_muted,
            );
        }
    }

    let scroll_h = (height - th_h).max(60.0);
    let zebra = if p.is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 5)
    } else {
        Color32::from_rgba_unmultiplied(15, 23, 42, 7)
    };
    egui::ScrollArea::vertical()
        .id_salt("bdinfo_modal_chapters")
        .max_height(scroll_h)
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let Some(pl) = pl else {
                return;
            };
            if pl.chapters.is_empty() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("当前播放列表不含章节标记")
                            .size(12.0)
                            .color(p.text_muted),
                    );
                });
                return;
            }
            let total = pl.duration_secs.max(0.001);
            for (idx, ch) in pl.chapters.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(width, 25.0), Sense::hover());
                if ui.is_rect_visible(r) {
                    let bg = if resp.hovered() {
                        p.surface_hover
                    } else if idx % 2 == 1 {
                        zebra
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(r, Rounding::ZERO, bg);
                    }
                    let mf = FontId::monospace(11.0);
                    ui.painter().text(
                        pos2(x_idx, r.center().y),
                        Align2::LEFT_CENTER,
                        format!("{:02}", ch.index),
                        mf.clone(),
                        p.text_muted,
                    );
                    ui.painter().text(
                        pos2(x_in, r.center().y),
                        Align2::LEFT_CENTER,
                        fmt_hms_ms(ch.time_secs),
                        mf.clone(),
                        p.text_primary,
                    );
                    ui.painter().text(
                        pos2(x_len, r.center().y),
                        Align2::LEFT_CENTER,
                        fmt_secs(ch.duration_secs),
                        mf,
                        p.text_secondary,
                    );

                    // 极简进度槽呈现章节区间占比
                    let bar_w = (r.max.x - x_bar - 18.0).max(60.0);
                    let track_r = Rect::from_min_size(
                        pos2(x_bar, r.center().y - 3.0),
                        vec2(bar_w, 6.0),
                    );
                    ui.painter()
                        .rect_filled(track_r, Rounding::same(3.0), p.surface);
                    let f0 = (ch.time_secs / total).clamp(0.0, 1.0) as f32;
                    let f1 = ((ch.time_secs + ch.duration_secs) / total).clamp(f0 as f64, 1.0) as f32;
                    let seg_x0 = track_r.min.x + bar_w * f0;
                    let seg_w = (bar_w * (f1 - f0)).max(3.0).min(track_r.max.x - seg_x0);
                    let seg_r = Rect::from_min_size(pos2(seg_x0, track_r.min.y), vec2(seg_w, 6.0));
                    ui.painter()
                        .rect_filled(seg_r, Rounding::same(3.0), p.accent);
                }
            }
        });
}
