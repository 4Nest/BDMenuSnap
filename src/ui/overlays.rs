//! Airspace 安全模态层（弹出期间自动隐藏 Win32 VideoHost，关闭瞬间无缝恢复）：
//! 1. 设置模态窗（常规与截图 / 蓝光与菜单 / 引擎与解码 / 外观）
//! 2. 无损大图灯箱（原画缩放、像素与体积信息、左右切换、复制/外部打开/定位/回收站）
//! 3. Ctrl+K 命令面板（模糊搜索直达合集切盘、标题/章节、动作）
//! 4. 快捷键速查弹窗（F1）

use crate::config::{
    CaptureMode, HdrOutputMode, HdrToneMapAlgo, HwDecodeMode, ImageHostProvider, ImageLinkFormat,
    ShotNaming, ThemeMode,
};
use crate::disc::format_bytes;
use crate::icons::{icon_button, icon_text_button, primary_action_button, Icon};
use crate::theme::Palette;
use crate::ui::{
    copy_image_file_async, fmt_ms, open_default_viewer, open_in_explorer, ActiveModal,
    DiscSnapApp, SettingsTab, SideTab,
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
    }
}

fn show_settings_modal(app: &mut DiscSnapApp, ctx: &egui::Context, p: &Palette) {
    let mut should_close = false;
    let mut should_apply = false;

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
                    ui.set_height(452.0);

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
                    let body_h = 348.0;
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
                                                            Some("Pixhost 免 API Key 开箱即用；支持 ImgBB / PTPImg / Chevereto / Lsky Pro 及任意 HTTP Multipart 图床"),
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
        ui.allocate_ui_with_layout(
            vec2(114.0, 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(RichText::new(label).size(12.5).color(p.text_secondary));
                if let Some(tip) = help {
                    // 纯矢量 13×13 Info 图标，彻底杜绝系统字体缺少 ⓘ (U+24D8) 导致的 □ 豆腐块
                    let (ir, hr) = ui.allocate_exact_size(vec2(15.0, 15.0), Sense::hover());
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
            },
        );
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
        ui.horizontal(|ui| {
            ui.add_sized(
                vec2(168.0, 22.0),
                egui::Label::new(RichText::new(k).monospace().size(11.5).color(p.accent_text)),
            );
            ui.label(RichText::new(v).size(12.0).color(p.text_primary));
        });
    }
}

fn draw_line(ui: &mut Ui, color: Color32) {
    let y = ui.cursor().min.y;
    ui.painter().line_segment(
        [pos2(ui.min_rect().min.x, y), pos2(ui.min_rect().max.x, y)],
        Stroke::new(1.0, color),
    );
}
