#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bdinfo;
mod config;
mod d3d11_spu_fix;
mod disc;
mod hdmv;
mod hdr_tonemap;
mod icons;
mod popup_menu;
mod theme;
mod tooltip;
mod ui;
mod vlc;
mod win32_host;

use config::load_config;
use disc::{format_bytes, resolve_disc_collection, resolve_disc_path, sanitize_filename};
use eframe::egui;
use hdmv::ExportOptions;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use ui::{fmt_secs, DiscSnapApp};
use vlc::project_root;

fn run_cli_inspect(args: &[String], pos: usize) -> Result<(), Box<dyn std::error::Error>> {
    let Some(src) = args.get(pos + 1) else {
        eprintln!("用法: bdmenu-snap --inspect <PATH> [--json]");
        std::process::exit(1);
    };
    let as_json = args.iter().any(|a| a == "--json");
    let col = resolve_disc_collection(Path::new(src), None)
        .ok_or_else(|| format!("未识别为有效原盘或合集: {src}"))?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&col)?);
        return Ok(());
    }

    println!(
        "Collection: {} ({} disc(s))",
        col.collection_name,
        col.discs.len()
    );
    for (i, d) in col.discs.iter().enumerate() {
        let uhd = if d.is_uhd { " · UHD" } else { "" };
        println!(
            "  [{}/{}] {}  [{}{uhd}]",
            i + 1,
            col.discs.len(),
            d.name,
            d.kind.badge_label()
        );
        println!("        root: {}", d.root_path.display());
        println!("        mrl : {}", d.mrl);
        if let Some(ref meta) = d.bdmv_meta {
            let reg_txt = meta
                .region_lock
                .summary_label()
                .map(|s| format!(" | region={s}"))
                .unwrap_or_default();
            println!(
                "        meta: {} | codec={} | dur={} | size={} | playlists={} | jars={} | igs={}{reg_txt}",
                meta.index_version,
                if meta.video_codec.is_empty() {
                    "-"
                } else {
                    &meta.video_codec
                },
                fmt_secs(meta.main_duration_secs),
                format_bytes(meta.total_stream_bytes),
                meta.playlist_count,
                meta.jars.len(),
                meta.igs_streams.len()
            );
        }
    }
    Ok(())
}

fn run_cli_bdinfo(args: &[String], pos: usize) -> Result<(), Box<dyn std::error::Error>> {
    let Some(src) = args.get(pos + 1) else {
        eprintln!("用法: bdmenu-snap --bdinfo <BDMV_PATH> [--full] [--chapters]");
        std::process::exit(1);
    };
    let info = resolve_disc_path(Path::new(src), None)
        .ok_or_else(|| format!("无效的原盘路径: {src}"))?;
    let bdmv = info.bdmv_dir.ok_or("该路径不包含 BDMV 目录")?;
    let region_hint = info
        .bdmv_meta
        .as_ref()
        .and_then(|m| m.region_lock.summary_label())
        .unwrap_or_default();
    let rep = bdinfo::scan_bdmv(&bdmv, &info.name, &region_hint)?;
    if args.iter().any(|a| a == "--chapters") {
        print!("{}", rep.format_ogm_chapters(0));
    } else if args.iter().any(|a| a == "--full") {
        print!("{}", rep.format_full_report(0));
    } else {
        print!("{}", rep.format_quick_summary(0));
    }
    Ok(())
}

fn run_cli_dump_hdmv(args: &[String], pos: usize) -> Result<(), Box<dyn std::error::Error>> {
    let Some(src) = args.get(pos + 1) else {
        eprintln!("用法: bdmenu-snap --dump-hdmv <BDMV_DIR> [-o <OUT_DIR>] [--clip <ID>] [--overlay-only] [--no-tonemap]");
        std::process::exit(1);
    };
    let info = resolve_disc_path(Path::new(src), None)
        .ok_or_else(|| format!("无效的 BDMV 目录: {src}"))?;
    let bdmv = info.bdmv_dir.ok_or("该路径不包含 BDMV 结构")?;
    let out_dir = args
        .iter()
        .position(|a| a == "-o" || a == "--out")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            project_root()
                .join("Shots")
                .join(sanitize_filename(&info.name))
                .join("HDMV_AllPages")
        });

    let mut only_clips = HashSet::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--clip" {
            if let Some(cid) = args.get(i + 1) {
                only_clips.insert(cid.clone());
                i += 1;
            }
        }
        i += 1;
    }

    let opts = ExportOptions {
        only_clips: (!only_clips.is_empty()).then_some(only_clips),
        export_overlay_only: args.iter().any(|a| a == "--overlay-only"),
        hdr_tonemap: !args.iter().any(|a| a == "--no-tonemap"),
    };

    let pages = hdmv::export_hdmv_menus_with_opts(&bdmv, &out_dir, &opts, None, |p| {
        println!("  {}", p.message);
    })?;
    println!(
        "Done: exported {} HDMV menu page(s) -> {}",
        pages.len(),
        out_dir.display()
    );
    for p in &pages {
        let ov = p
            .overlay_path
            .as_ref()
            .and_then(|o| o.file_name())
            .map(|n| format!(" + {}", n.to_string_lossy()))
            .unwrap_or_default();
        println!(
            "  - {}{ov} (bg={})",
            p.file_path.file_name().unwrap_or_default().to_string_lossy(),
            p.bg_clip.as_deref().unwrap_or("none")
        );
    }
    Ok(())
}

#[link(name = "kernel32")]
extern "system" {
    fn AttachConsole(dwProcessId: u32) -> i32;
}

fn attach_parent_console() {
    // Release 构建启用了 windows_subsystem = "windows"，在 CLI 子命令模式下附加父终端以正常输出 stdout/stderr
    unsafe {
        let _ = AttachConsole(u32::MAX);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();

    if let Some(pos) = args.iter().position(|a| a == "--inspect") {
        attach_parent_console();
        return run_cli_inspect(&args, pos);
    }
    if let Some(pos) = args.iter().position(|a| a == "--bdinfo") {
        attach_parent_console();
        return run_cli_bdinfo(&args, pos);
    }
    if let Some(pos) = args.iter().position(|a| a == "--dump-hdmv") {
        attach_parent_console();
        return run_cli_dump_hdmv(&args, pos);
    }

    let cfg = load_config();
    let initial_open = args.get(1).map(PathBuf::from);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("BDMenuSnap")
        .with_inner_size(cfg.window_size)
        .with_min_inner_size([960.0, 560.0])
        .with_drag_and_drop(true);
    if let Some(icon) = icons::load_app_icon_data() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "BDMenuSnap",
        options,
        Box::new(move |cc| Ok(Box::new(DiscSnapApp::new(cc, initial_open)))),
    )?;
    Ok(())
}
