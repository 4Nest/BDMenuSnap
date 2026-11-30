//! 纯 Rust 零外部依赖 Blu-ray (BDMV) 全盘 BDInfo 解析与标准报告生成引擎。
//! - 毫秒级解析 `index.bdmv`、`META/DL/bdmt_*.xml`、`PLAYLIST/*.mpls`、`CLIPINF/*.clpi`
//! - 完整解码 MPLS `STN_table`（支持 0100/0200/0300 UHD 规范：HEVC HDR10/HDR10+/Dolby Vision/BT.2020/帧率/声道/采样率/语言/PID）
//! - 轻量级读取主片 `.m2ts` 首 512KB 探测 Dolby Vision EL (`0x1015`) 与 TrueHD Atmos / DTS:X 对象音频标记
//! - 生成标准 PT 站风格 Quick Summary、完整技术报告与 OGM 章节文本，支持一键复制

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

#[inline]
fn u16_be(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

#[inline]
fn u32_be(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// 轨道分类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    DolbyVisionEl,
    Audio,
    SecondaryAudio,
    Subtitle,
    InteractiveGraphics,
}

/// 单条音视频 / 字幕 / IG 轨道规格
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct BdStreamInfo {
    pub kind: StreamKind,
    pub pid: u16,
    pub coding_type: u8,
    pub codec: String,
    pub language: String,
    pub language_name: String,
    pub description: String,
    /// 视频专属结构化字段
    pub resolution: String,
    pub frame_rate: String,
    pub hdr_tags: Vec<String>,
    /// 音频专属结构化字段
    pub channels: String,
    pub sample_rate: String,
    pub is_atmos: bool,
    pub is_dtsx: bool,
}

/// 单个 PlayItem 片段信息
#[derive(Debug, Clone)]
pub struct BdClipSegment {
    pub clip_id: String,
    pub duration_secs: f64,
    pub file_bytes: u64,
}

/// 单个章节节点
#[derive(Debug, Clone)]
pub struct BdChapterInfo {
    pub index: usize,
    pub time_secs: f64,
    pub duration_secs: f64,
}

/// 单个 MPLS 播放列表完整解析结果
#[derive(Debug, Clone)]
pub struct BdPlaylistInfo {
    pub name: String,
    /// 与经典 BDInfo 一致的共享片段分组编号（从 1 开始；共享同一 M2TS 的播放列表归同组）
    pub group: usize,
    pub duration_secs: f64,
    pub total_bytes: u64,
    pub total_bitrate_kbps: u32,
    pub segments: Vec<BdClipSegment>,
    pub videos: Vec<BdStreamInfo>,
    pub audios: Vec<BdStreamInfo>,
    pub subtitles: Vec<BdStreamInfo>,
    pub ig_streams: Vec<BdStreamInfo>,
    pub chapters: Vec<BdChapterInfo>,
    pub has_dolby_vision: bool,
    pub has_hdr10: bool,
    pub has_hdr10plus: bool,
    pub has_atmos: bool,
    pub is_loop_menu: bool,
    pub is_main: bool,
}

/// 整张 BDMV 原盘的 BDInfo 扫描报告
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct BdInfoReport {
    pub bdmv_path: String,
    pub disc_title: String,
    pub disc_label: String,
    pub index_version: String,
    pub disc_size_bytes: u64,
    pub stream_count: usize,
    pub is_uhd: bool,
    pub is_bdj: bool,
    pub protection: String,
    pub extras_tags: Vec<String>,
    pub region_hint: String,
    pub playlists: Vec<BdPlaylistInfo>,
}

impl BdInfoReport {
    /// 生成标准 BDInfo Quick Summary（兼容 PT 站发布规范，纯文本等宽排版）。
    pub fn format_quick_summary(&self, pl_idx: usize) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("DISC INFO:\n\n");
        out.push_str(&format!("Disc Title:     {}\n", self.disc_title));
        out.push_str(&format!("Disc Label:     {}\n", self.disc_label));
        out.push_str(&format!(
            "Disc Size:      {} bytes ({})\n",
            fmt_thousands(self.disc_size_bytes),
            crate::disc::format_bytes(self.disc_size_bytes)
        ));
        out.push_str(&format!("Protection:     {}\n", self.protection));
        if !self.extras_tags.is_empty() {
            out.push_str(&format!("Extras:         {}\n", self.extras_tags.join(", ")));
        }
        out.push_str(&format!(
            "BDInfo:         BDMenuSnap ({})\n",
            if self.is_uhd { "UHD BD-ROM 3.0" } else { "BD-ROM" }
        ));

        let Some(pl) = self.playlists.get(pl_idx).or_else(|| self.playlists.first()) else {
            return out;
        };

        out.push_str("\nPLAYLIST REPORT:\n\n");
        out.push_str(&format!("Name:                   {}\n", pl.name));
        out.push_str(&format!(
            "Length:                 {} (h:m:s.ms)\n",
            fmt_hms_ms(pl.duration_secs)
        ));
        out.push_str(&format!(
            "Size:                   {} bytes ({})\n",
            fmt_thousands(pl.total_bytes),
            crate::disc::format_bytes(pl.total_bytes)
        ));
        out.push_str(&format!(
            "Total Bitrate:          {:.2} Mbps\n",
            pl.total_bitrate_kbps as f64 / 1000.0
        ));

        if !pl.videos.is_empty() {
            out.push_str("\nVIDEO:\n\n");
            out.push_str("Codec                   PID       Description\n");
            out.push_str("-----                   ---       -----------\n");
            for v in &pl.videos {
                out.push_str(&format!(
                    "{:<24}0x{:04X}    {}\n",
                    v.codec, v.pid, v.description
                ));
            }
        }

        if !pl.audios.is_empty() {
            out.push_str("\nAUDIO:\n\n");
            out.push_str("Codec                           Language        PID       Description\n");
            out.push_str("-----                           --------        ---       -----------\n");
            for a in &pl.audios {
                out.push_str(&format!(
                    "{:<32}{:<16}0x{:04X}    {}\n",
                    a.codec, a.language_name, a.pid, a.description
                ));
            }
        }

        if !pl.subtitles.is_empty() {
            out.push_str("\nSUBTITLES:\n\n");
            out.push_str("Codec                           Language        PID       Description\n");
            out.push_str("-----                           --------        ---       -----------\n");
            for s in &pl.subtitles {
                out.push_str(&format!(
                    "{:<32}{:<16}0x{:04X}    {}\n",
                    s.codec, s.language_name, s.pid, s.description
                ));
            }
        }

        if !pl.segments.is_empty() {
            out.push_str("\nFILES:\n\n");
            out.push_str("Name            Time In         Length          Size\n");
            out.push_str("----            -------         ------          ----\n");
            let mut acc = 0.0f64;
            for seg in &pl.segments {
                out.push_str(&format!(
                    "{}.M2TS      {:<16}{:<16}{}\n",
                    seg.clip_id,
                    fmt_hms_ms(acc),
                    fmt_hms_ms(seg.duration_secs),
                    crate::disc::format_bytes(seg.file_bytes)
                ));
                acc += seg.duration_secs;
            }
        }

        out
    }

    /// 生成包含完整章节列表与 IG 菜单流明细的完整报告。
    pub fn format_full_report(&self, pl_idx: usize) -> String {
        let mut out = self.format_quick_summary(pl_idx);
        let Some(pl) = self.playlists.get(pl_idx).or_else(|| self.playlists.first()) else {
            return out;
        };
        if !pl.ig_streams.is_empty() {
            out.push_str("\nINTERACTIVE GRAPHICS (IG):\n\n");
            for ig in &pl.ig_streams {
                out.push_str(&format!(
                    "Presentation/IG         {:<16}0x{:04X}    {}\n",
                    ig.language_name, ig.pid, ig.description
                ));
            }
        }
        if !pl.chapters.is_empty() {
            out.push_str("\nCHAPTERS:\n\n");
            out.push_str("Number          Time In         Length\n");
            out.push_str("------          -------         ------\n");
            for ch in &pl.chapters {
                out.push_str(&format!(
                    "{:<16}{:<16}{}\n",
                    ch.index,
                    fmt_hms_ms(ch.time_secs),
                    fmt_hms_ms(ch.duration_secs)
                ));
            }
        }
        out
    }

    /// 导出标准 OGM 章节文本（供 MKVToolNix / SubTools 直接导入）。
    pub fn format_ogm_chapters(&self, pl_idx: usize) -> String {
        let Some(pl) = self.playlists.get(pl_idx).or_else(|| self.playlists.first()) else {
            return String::new();
        };
        let mut out = String::new();
        for ch in &pl.chapters {
            out.push_str(&format!(
                "CHAPTER{:02}={}\nCHAPTER{:02}NAME=Chapter {:02}\n",
                ch.index,
                fmt_hms_ms(ch.time_secs),
                ch.index,
                ch.index
            ));
        }
        out
    }
}

/// 扫描整个 `BDMV` 目录，生成完整 BDInfo 报告（毫秒级，零外部依赖）。
pub fn scan_bdmv(bdmv_dir: &Path, fallback_label: &str, region_hint: &str) -> Result<BdInfoReport, String> {
    if !bdmv_dir.is_dir() {
        return Err("BDMV 目录不存在".to_string());
    }

    let root_dir = bdmv_dir.parent().unwrap_or(bdmv_dir);
    let disc_label = root_dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_label)
        .to_string();

    let meta_title = parse_bdmt_title(bdmv_dir);
    let disc_title = meta_title.unwrap_or_else(|| disc_label.clone());

    let index_version = fs::read(bdmv_dir.join("index.bdmv"))
        .ok()
        .filter(|d| d.len() >= 8)
        .map(|d| String::from_utf8_lossy(&d[..8]).to_string())
        .unwrap_or_default();

    let has_aacs = root_dir.join("AACS").is_dir();
    let has_bdplus = root_dir.join("BDSVM").is_dir();
    let is_bdj = bdmv_dir
        .join("JAR")
        .read_dir()
        .ok()
        .map(|rd| {
            rd.filter_map(|e| e.ok()).any(|e| {
                e.path()
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("jar"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);

    // 1. 一次扫描 STREAM/*.m2ts 建立文件大小表
    let mut stream_sizes: HashMap<String, u64> = HashMap::new();
    let mut disc_size_bytes = 0u64;
    if let Ok(rd) = fs::read_dir(bdmv_dir.join("STREAM")) {
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            let is_m2ts = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("m2ts") || e.eq_ignore_ascii_case("ssif"))
                .unwrap_or(false);
            if !is_m2ts {
                continue;
            }
            let sz = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("m2ts"))
                .unwrap_or(false)
            {
                disc_size_bytes = disc_size_bytes.saturating_add(sz);
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    stream_sizes.insert(stem.to_ascii_uppercase(), sz);
                }
            }
        }
    }
    let stream_count = stream_sizes.len();

    // 补充统计 JAR/CLIPINF/PLAYLIST/AUXDATA 大小（不递归扫描庞大外部目录）
    for sub in ["JAR", "CLIPINF", "PLAYLIST", "AUXDATA", "META"] {
        disc_size_bytes = disc_size_bytes.saturating_add(dir_size_shallow(&bdmv_dir.join(sub), 2));
    }

    // 2. 解析全部 PLAYLIST/*.mpls
    let mut playlists: Vec<BdPlaylistInfo> = Vec::new();
    if let Ok(rd) = fs::read_dir(bdmv_dir.join("PLAYLIST")) {
        let mut files: Vec<_> = rd
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("mpls"))
                    .unwrap_or(false)
            })
            .collect();
        files.sort();
        for path in files {
            if let Some(pl) = parse_mpls_file(&path, &stream_sizes) {
                playlists.push(pl);
            }
        }
    }

    // 循环菜单背景 MPLS 沉底，正常正片优先按时长与文件体积降序排列（确保真正 4K/BD 主片排首位）
    playlists.sort_by(|a, b| {
        a.is_loop_menu
            .cmp(&b.is_loop_menu)
            .then_with(|| {
                let a_score = if a.total_bytes > 0 { a.duration_secs } else { 0.0 };
                let b_score = if b.total_bytes > 0 { b.duration_secs } else { 0.0 };
                b_score
                    .partial_cmp(&a_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
            .then_with(|| a.name.cmp(&b.name))
    });

    // 3. 对最主要的若干播放列表执行 CLPI + 首 512KB M2TS 轻探测，补全 Dolby Vision EL / TrueHD Atmos / DTS:X
    let mut probe_cache: HashMap<String, ClipProbeResult> = HashMap::new();
    for pl in playlists.iter_mut().take(12) {
        if let Some(first_seg) = pl.segments.first() {
            let clip_id = first_seg.clip_id.clone();
            let probe = probe_cache
                .entry(clip_id.clone())
                .or_insert_with(|| probe_clip_details(bdmv_dir, &clip_id));

            // 若 CLPI/M2TS 探测出 Dolby Vision EL (PID 0x1015) 且 STN 未列出则补充展示
            if probe.has_dv_el {
                pl.has_dolby_vision = true;
                if !pl
                    .videos
                    .iter()
                    .any(|v| v.kind == StreamKind::DolbyVisionEl || v.pid == 0x1015)
                {
                    let el_desc = if probe.dv_el_1080p {
                        "1080p / 23.976 fps / 16:9 / Dolby Vision Enhancement Layer".to_string()
                    } else {
                        "Dolby Vision Enhancement Layer (10-bit)".to_string()
                    };
                    pl.videos.push(BdStreamInfo {
                        kind: StreamKind::DolbyVisionEl,
                        pid: 0x1015,
                        coding_type: 0x24,
                        codec: "MPEG-H HEVC (DV EL)".to_string(),
                        language: String::new(),
                        language_name: String::new(),
                        description: el_desc,
                        resolution: if probe.dv_el_1080p {
                            "1080p".to_string()
                        } else {
                            String::new()
                        },
                        frame_rate: String::new(),
                        hdr_tags: vec!["Dolby Vision".to_string()],
                        channels: String::new(),
                        sample_rate: String::new(),
                        is_atmos: false,
                        is_dtsx: false,
                    });
                }
            }

            // 标记 Atmos / TrueHD 7.1 / DTS:X 对象音频
            for a in &mut pl.audios {
                if a.coding_type == 0x83 {
                    if probe.truehd_71_pids.contains(&a.pid) {
                        a.channels = "7.1".to_string();
                        a.description = a.description.replacen("5.1", "7.1", 1);
                    }
                    if probe.atmos_pids.contains(&a.pid) {
                        a.is_atmos = true;
                        a.codec = "Dolby TrueHD/Atmos Audio".to_string();
                        if !a.description.contains("Atmos") {
                            a.description = format!("{} (Atmos)", a.description);
                        }
                        pl.has_atmos = true;
                    }
                } else if a.coding_type == 0x86 && probe.dtsx_pids.contains(&a.pid) {
                    a.is_dtsx = true;
                    a.codec = "DTS:X Master Audio".to_string();
                }
            }
        }
    }

    if let Some(first) = playlists.first_mut() {
        first.is_main = true;
    }
    assign_playlist_groups(&mut playlists);

    let is_uhd = index_version == "INDX0300"
        || playlists
            .iter()
            .any(|p| p.videos.iter().any(|v| v.resolution == "2160p" || v.coding_type == 0x24));

    let mut extras_tags = Vec::new();
    if is_uhd {
        extras_tags.push("Ultra HD".to_string());
    }
    if playlists.iter().any(|p| p.has_dolby_vision) {
        extras_tags.push("Dolby Vision".to_string());
    }
    if playlists.iter().any(|p| p.has_hdr10plus) {
        extras_tags.push("HDR10+".to_string());
    } else if playlists.iter().any(|p| p.has_hdr10) {
        extras_tags.push("HDR10".to_string());
    }
    if playlists.iter().any(|p| p.has_atmos) {
        extras_tags.push("Dolby Atmos".to_string());
    }
    if is_bdj {
        extras_tags.push("BD-Java".to_string());
    }
    if bdmv_dir.join("STREAM").join("SSIF").is_dir() {
        extras_tags.push("Blu-ray 3D".to_string());
    }

    let protection = match (has_aacs, has_bdplus) {
        (true, true) => "AACS + BD+".to_string(),
        (true, false) => if is_uhd { "AACS 2.0" } else { "AACS" }.to_string(),
        (false, true) => "BD+".to_string(),
        (false, false) => "None (Decrypted)".to_string(),
    };

    Ok(BdInfoReport {
        bdmv_path: bdmv_dir.to_string_lossy().to_string(),
        disc_title,
        disc_label,
        index_version,
        disc_size_bytes,
        stream_count,
        is_uhd,
        is_bdj,
        protection,
        extras_tags,
        region_hint: region_hint.to_string(),
        playlists,
    })
}

fn dir_size_shallow(dir: &Path, depth: usize) -> u64 {
    let mut sum = 0u64;
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    for e in rd.filter_map(|x| x.ok()) {
        if let Ok(md) = e.metadata() {
            if md.is_file() {
                sum = sum.saturating_add(md.len());
            } else if md.is_dir() && depth > 0 {
                sum = sum.saturating_add(dir_size_shallow(&e.path(), depth - 1));
            }
        }
    }
    sum
}

/// 从 `BDMV/META/DL/bdmt_*.xml` 提取光盘官方标题（优先中文 -> 英文 -> 日文 -> 首个有效 XML）。
fn parse_bdmt_title(bdmv_dir: &Path) -> Option<String> {
    let dl_dir = bdmv_dir.join("META").join("DL");
    let rd = fs::read_dir(&dl_dir).ok()?;
    let mut files: Vec<_> = rd
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|s| {
                    let l = s.to_ascii_lowercase();
                    l.starts_with("bdmt_") && l.ends_with(".xml")
                })
                .unwrap_or(false)
        })
        .collect();
    files.sort_by_key(|p| {
        let n = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if n.contains("zho") || n.contains("chi") {
            0
        } else if n.contains("eng") {
            1
        } else if n.contains("jpn") {
            2
        } else {
            3
        }
    });

    for path in files {
        let Ok(txt) = fs::read_to_string(&path) else {
            continue;
        };
        if let Some(start) = txt.find("<di:name>") {
            let rest = &txt[start + 9..];
            if let Some(end) = rest.find("</di:name>") {
                let title = rest[..end].trim();
                if !title.is_empty() {
                    return Some(
                        title
                            .replace("&amp;", "&")
                            .replace("&lt;", "<")
                            .replace("&gt;", ">")
                            .replace("&quot;", "\""),
                    );
                }
            }
        }
    }
    None
}

/// 完整解析单个 MPLS 文件：PlayItems + STN_table 轨道表 + SubPath + PlayListMark 章节。
fn parse_mpls_file(path: &Path, stream_sizes: &HashMap<String, u64>) -> Option<BdPlaylistInfo> {
    let data = fs::read(path).ok()?;
    if data.len() < 40 || &data[..4] != b"MPLS" {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().to_ascii_uppercase();
    let pl_off = u32_be(&data, 8) as usize;
    let mark_off = u32_be(&data, 12) as usize;
    if pl_off + 10 > data.len() {
        return None;
    }

    let mut o = pl_off + 6;
    let num_pi = u16_be(&data, o) as usize;
    let num_sp = u16_be(&data, o + 2) as usize;
    o += 4;
    if num_pi == 0 {
        return None;
    }

    let mut segments = Vec::with_capacity(num_pi);
    let mut pi_in_ticks = Vec::with_capacity(num_pi);
    let mut pi_start_secs = Vec::with_capacity(num_pi);
    let mut total_dur = 0.0f64;
    let mut seen_clips: HashSet<String> = HashSet::new();
    let mut clip_repeat_counts: HashMap<String, usize> = HashMap::new();
    let mut total_bytes = 0u64;

    let mut videos = Vec::new();
    let mut audios = Vec::new();
    let mut subtitles = Vec::new();
    let mut ig_streams = Vec::new();
    let mut captured_stn = false;
    let mut has_dv = false;
    let mut has_hdr10 = false;
    let mut has_hdr10plus = false;

    for _ in 0..num_pi {
        if o + 2 > data.len() {
            break;
        }
        let pi_len = u16_be(&data, o) as usize;
        o += 2;
        let pi_end = o + pi_len;
        if pi_end > data.len() || o + 20 > pi_end {
            break;
        }
        // 标准 Blu-ray PlayItem: 0..5 clip, 5..9 "M2TS", 9..11 flags (bit4 of byte10 = is_multi_angle),
        // 11 ref_stc, 12..16 IN_time (45kHz), 16..20 OUT_time (45kHz)
        let clip_id = String::from_utf8_lossy(&data[o..o + 5])
            .trim()
            .to_ascii_uppercase();
        *clip_repeat_counts.entry(clip_id.clone()).or_insert(0) += 1;
        let is_ma = (data[o + 10] >> 4) & 1;
        let in_time = u32_be(&data, o + 12);
        let out_time = u32_be(&data, o + 16);
        let seg_dur = if out_time > in_time && (out_time - in_time) < 45000 * 3600 * 12 {
            (out_time - in_time) as f64 / 45000.0
        } else {
            0.0
        };
        let sz = stream_sizes.get(&clip_id).copied().unwrap_or(0);
        if seen_clips.insert(clip_id.clone()) {
            total_bytes = total_bytes.saturating_add(sz);
        }
        pi_in_ticks.push(in_time);
        pi_start_secs.push(total_dur);
        total_dur += seg_dur;
        segments.push(BdClipSegment {
            clip_id,
            duration_secs: seg_dur,
            file_bytes: sz,
        });

        // 仅从第一个（或首个非空）PlayItem 解析完整 STN_table
        if !captured_stn && o + 34 <= pi_end {
            let mut p = o + 32;
            if is_ma != 0 && p < pi_end {
                let na = data[p] as usize;
                p += 2 + na.saturating_sub(1) * 10;
            }
            if p + 16 <= pi_end {
                // STN_table: u16 length, u16 reserved, 8 x u8 stream counts, 4 bytes reserved
                let stn_len = u16_be(&data, p) as usize;
                let stn_end = (p + 2 + stn_len).min(pi_end);
                p += 4;
                if p + 12 <= stn_end {
                    let counts = [
                        (data[p] as usize, StreamKind::Video),
                        (data[p + 1] as usize, StreamKind::Audio),
                        (data[p + 2] as usize, StreamKind::Subtitle),
                        (data[p + 3] as usize, StreamKind::InteractiveGraphics),
                        (data[p + 4] as usize, StreamKind::SecondaryAudio),
                        (data[p + 5] as usize, StreamKind::Video), // secondary video
                        (data[p + 6] as usize, StreamKind::Subtitle), // PiP PG
                        (data[p + 7] as usize, StreamKind::DolbyVisionEl),
                    ];
                    p += 12;

                    for (cnt, kind) in counts {
                        for _ in 0..cnt {
                            if p + 2 > stn_end {
                                break;
                            }
                            let entry_len = data[p] as usize;
                            let entry_data = data.get(p + 1..p + 1 + entry_len).unwrap_or(&[]);
                            p += 1 + entry_len;
                            if p >= stn_end {
                                break;
                            }
                            let attr_len = data[p] as usize;
                            let attr_data = data.get(p + 1..p + 1 + attr_len).unwrap_or(&[]);
                            p += 1 + attr_len;

                            let pid = parse_stream_entry_pid(entry_data);
                            if let Some(st) = parse_stream_attrs(kind, pid, attr_data) {
                                if st.hdr_tags.iter().any(|t| t == "Dolby Vision") {
                                    has_dv = true;
                                }
                                if st.hdr_tags.iter().any(|t| t == "HDR10+") {
                                    has_hdr10plus = true;
                                    has_hdr10 = true;
                                } else if st.hdr_tags.iter().any(|t| t == "HDR10") {
                                    has_hdr10 = true;
                                }
                                match st.kind {
                                    StreamKind::Video | StreamKind::DolbyVisionEl => videos.push(st),
                                    StreamKind::Audio | StreamKind::SecondaryAudio => {
                                        audios.push(st)
                                    }
                                    StreamKind::Subtitle => subtitles.push(st),
                                    StreamKind::InteractiveGraphics => ig_streams.push(st),
                                }
                            }
                        }
                    }
                    captured_stn = true;
                }
            }
        }
        o = pi_end;
    }

    // 累加 SubPath 中引用的独立流（如外置音频/DV EL 单独封装）大小
    for _ in 0..num_sp {
        if o + 4 > data.len() {
            break;
        }
        let sp_len = u32_be(&data, o) as usize;
        o += 4;
        let sp_end = o + sp_len;
        if sp_end > data.len() || o + 6 > sp_end {
            break;
        }
        let sp_type = data[o + 1];
        let nspi = data[o + 5] as usize;
        let mut p = o + 6;
        for _ in 0..nspi {
            if p + 2 > sp_end {
                break;
            }
            let sl = u16_be(&data, p) as usize;
            p += 2;
            if p + 5 <= sp_end {
                let clip_id = String::from_utf8_lossy(&data[p..p + 5])
                    .trim()
                    .to_ascii_uppercase();
                // 仅累加音视频/DV 关联 SubPath（排除纯静态 IG/菜单 SubPath 以免拉偏码率）
                if sp_type != 7 && seen_clips.insert(clip_id.clone()) {
                    if let Some(&sz) = stream_sizes.get(&clip_id) {
                        total_bytes = total_bytes.saturating_add(sz);
                    }
                }
            }
            p += sl;
        }
        o = sp_end;
    }

    // 解析章节（PlayListMark）
    let mut chapters = Vec::new();
    if mark_off > 0 && mark_off + 6 <= data.len() {
        let num_marks = u16_be(&data, mark_off + 4) as usize;
        let mut mo = mark_off + 6;
        let mut times = Vec::new();
        for _ in 0..num_marks {
            if mo + 14 > data.len() {
                break;
            }
            let mark_type = data[mo + 1];
            let pi_ref = u16_be(&data, mo + 2) as usize;
            let mark_ts = u32_be(&data, mo + 4);
            mo += 14;
            if mark_type == 1 && pi_ref < pi_in_ticks.len() {
                let base_in = pi_in_ticks[pi_ref];
                let rel = if mark_ts >= base_in {
                    (mark_ts - base_in) as f64 / 45000.0
                } else {
                    0.0
                };
                let abs_t = (pi_start_secs[pi_ref] + rel).clamp(0.0, total_dur);
                // 过滤相邻 <0.4s 的重复 Entry Mark
                if times
                    .last()
                    .map(|&prev: &f64| (abs_t - prev).abs() >= 0.4)
                    .unwrap_or(true)
                {
                    times.push(abs_t);
                }
            }
        }
        for (idx, &t) in times.iter().enumerate() {
            let next_t = times.get(idx + 1).copied().unwrap_or(total_dur);
            chapters.push(BdChapterInfo {
                index: idx + 1,
                time_secs: t,
                duration_secs: (next_t - t).max(0.0),
            });
        }
    }

    let max_repeat = clip_repeat_counts.values().copied().max().unwrap_or(0);
    let is_loop_menu = num_pi >= 16 && max_repeat >= 12 && max_repeat * 2 >= num_pi;

    let total_bitrate_kbps = if !is_loop_menu && total_dur > 0.2 && total_bytes > 0 {
        ((total_bytes as f64 * 8.0) / total_dur / 1000.0).round() as u32
    } else {
        0
    };

    Some(BdPlaylistInfo {
        name,
        group: 0,
        duration_secs: total_dur,
        total_bytes,
        total_bitrate_kbps,
        segments,
        videos,
        audios,
        subtitles,
        ig_streams,
        chapters,
        has_dolby_vision: has_dv,
        has_hdr10,
        has_hdr10plus,
        has_atmos: false,
        is_loop_menu,
        is_main: false,
    })
}

fn parse_stream_entry_pid(entry: &[u8]) -> u16 {
    if entry.len() < 3 {
        return 0;
    }
    match entry[0] {
        1 => u16_be(entry, 1),                       // PlayItem 主流 PID
        2 if entry.len() >= 5 => u16_be(entry, 3),   // Out-of-mux SubPath PID (type, sp_id, subclip_id, pid_hi, pid_lo)
        3 | 4 if entry.len() >= 4 => u16_be(entry, 2), // In-mux SubPath / UHD DV EL (type, sp_id, pid_hi, pid_lo)
        _ => u16_be(entry, 1),
    }
}

fn parse_stream_attrs(kind: StreamKind, pid: u16, attr: &[u8]) -> Option<BdStreamInfo> {
    if attr.is_empty() {
        return None;
    }
    let coding = attr[0];
    match kind {
        StreamKind::Video | StreamKind::DolbyVisionEl => {
            let (codec_base, is_hevc) = match coding {
                0x01 => ("MPEG-1 Video", false),
                0x02 => ("MPEG-2 Video", false),
                0x1B => ("MPEG-4 AVC Video", false),
                0x20 => ("MPEG-4 MVC Video", false),
                0x24 => ("MPEG-H HEVC Video", true),
                0xEA => ("VC-1 Video", false),
                _ => ("Unknown Video", false),
            };
            let fmt_code = attr.get(1).map(|b| b >> 4).unwrap_or(0);
            let fps_code = attr.get(1).map(|b| b & 0x0F).unwrap_or(0);
            let resolution = match fmt_code {
                1 => "480i",
                2 => "576i",
                3 => "480p",
                4 => "1080i",
                5 => "720p",
                6 => "1080p",
                7 => "576p",
                8 => "2160p",
                _ => "Unknown",
            }
            .to_string();
            let frame_rate = match fps_code {
                1 => "23.976 fps",
                2 => "24 fps",
                3 => "25 fps",
                4 => "29.970 fps",
                6 => "50 fps",
                7 => "59.940 fps",
                _ => "",
            }
            .to_string();

            let mut hdr_tags = Vec::new();
            let mut color_str = String::new();
            let mut bits_str = if is_hevc { "10 bits" } else { "8 bits" };

            if is_hevc && attr.len() >= 3 {
                let dr = attr[2] >> 4;
                let cs = attr[2] & 0x0F;
                let hdr_plus = attr.get(3).map(|b| (b & 0x40) != 0).unwrap_or(false);
                if dr == 1 {
                    if hdr_plus {
                        hdr_tags.push("HDR10+".to_string());
                    } else {
                        hdr_tags.push("HDR10".to_string());
                    }
                } else if dr == 2 || kind == StreamKind::DolbyVisionEl {
                    hdr_tags.push("Dolby Vision".to_string());
                } else if dr == 0 && cs == 1 {
                    bits_str = "8/10 bits";
                }
                color_str = match cs {
                    1 => "BT.709".to_string(),
                    2 => "BT.2020".to_string(),
                    _ => String::new(),
                };
            } else if kind == StreamKind::DolbyVisionEl {
                hdr_tags.push("Dolby Vision".to_string());
            }

            let mut parts = vec![resolution.clone()];
            if !frame_rate.is_empty() {
                parts.push(frame_rate.clone());
            }
            parts.push("16:9".to_string());
            if is_hevc {
                parts.push(bits_str.to_string());
            }
            if !color_str.is_empty() {
                parts.push(color_str);
            }
            for t in &hdr_tags {
                parts.push(t.clone());
            }

            let codec = if kind == StreamKind::DolbyVisionEl {
                "MPEG-H HEVC (DV EL)".to_string()
            } else {
                codec_base.to_string()
            };

            Some(BdStreamInfo {
                kind,
                pid,
                coding_type: coding,
                codec,
                language: String::new(),
                language_name: String::new(),
                description: parts.join(" / "),
                resolution,
                frame_rate,
                hdr_tags,
                channels: String::new(),
                sample_rate: String::new(),
                is_atmos: false,
                is_dtsx: false,
            })
        }
        StreamKind::Audio | StreamKind::SecondaryAudio => {
            let codec = match coding {
                0x80 => "LPCM Audio",
                0x81 => "Dolby Digital Audio",
                0x82 => "DTS Audio",
                0x83 => "Dolby TrueHD Audio",
                0x84 => "Dolby Digital Plus Audio",
                0x85 => "DTS-HD High-Res Audio",
                0x86 => "DTS-HD Master Audio",
                0xA1 => "Dolby Digital Plus (2nd)",
                0xA2 => "DTS Express Audio",
                _ => "Unknown Audio",
            }
            .to_string();
            let ch_code = attr.get(1).map(|b| b >> 4).unwrap_or(0);
            let sr_code = attr.get(1).map(|b| b & 0x0F).unwrap_or(0);
            let channels = match ch_code {
                1 => "1.0",
                3 => "2.0",
                6 => "5.1",
                12 => "7.1",
                _ => "Multi",
            }
            .to_string();
            let sample_rate = match sr_code {
                1 => "48 kHz",
                4 => "96 kHz",
                5 => "192 kHz",
                12 => "48/192 kHz",
                14 => "48/96 kHz",
                _ => "48 kHz",
            }
            .to_string();
            let lang = parse_lang_3(attr.get(2..5));
            let lang_name = iso639_name(&lang).to_string();

            let mut desc = format!("{channels} / {sample_rate}");
            if coding == 0x83 {
                desc.push_str(" (AC3 Embedded)");
            } else if coding == 0x86 || coding == 0x85 {
                desc.push_str(" (DTS Core)");
            }

            Some(BdStreamInfo {
                kind,
                pid,
                coding_type: coding,
                codec,
                language: lang,
                language_name: lang_name,
                description: desc,
                resolution: String::new(),
                frame_rate: String::new(),
                hdr_tags: Vec::new(),
                channels,
                sample_rate,
                is_atmos: false,
                is_dtsx: false,
            })
        }
        StreamKind::Subtitle | StreamKind::InteractiveGraphics => {
            let codec = match coding {
                0x90 => "Presentation Graphics",
                0x91 => "Interactive Graphics",
                0x92 => "Text Subtitle",
                _ => "Graphics Stream",
            }
            .to_string();
            let lang = parse_lang_3(attr.get(1..4));
            let lang_name = iso639_name(&lang).to_string();
            Some(BdStreamInfo {
                kind,
                pid,
                coding_type: coding,
                codec,
                language: lang,
                language_name: lang_name,
                description: if kind == StreamKind::Subtitle {
                    "PGS Subtitles".to_string()
                } else {
                    "IG Menu".to_string()
                },
                resolution: String::new(),
                frame_rate: String::new(),
                hdr_tags: Vec::new(),
                channels: String::new(),
                sample_rate: String::new(),
                is_atmos: false,
                is_dtsx: false,
            })
        }
    }
}

#[derive(Default)]
struct ClipProbeResult {
    has_dv_el: bool,
    dv_el_1080p: bool,
    atmos_pids: HashSet<u16>,
    truehd_71_pids: HashSet<u16>,
    dtsx_pids: HashSet<u16>,
}

/// 轻量级读取 `CLPI` 与 `M2TS` 前 512KB，识别 Dolby Vision EL (`PID 0x1015`)、TrueHD Atmos、DTS:X。
fn probe_clip_details(bdmv_dir: &Path, clip_id: &str) -> ClipProbeResult {
    let mut res = ClipProbeResult::default();
    let clpi_path = bdmv_dir.join("CLIPINF").join(format!("{clip_id}.clpi"));
    let mut truehd_pids: HashSet<u16> = HashSet::new();
    let mut dtshd_pids: HashSet<u16> = HashSet::new();

    if let Ok(data) = fs::read(&clpi_path) {
        if data.len() >= 64 && &data[..4] == b"HDMV" {
            let prog_off = u32_be(&data, 12) as usize;
            if prog_off + 6 <= data.len() {
                let mut o = prog_off + 5;
                let nprogs = data[o] as usize;
                o += 1;
                for _ in 0..nprogs {
                    o += 6;
                    if o + 2 > data.len() {
                        break;
                    }
                    let nstreams = data[o] as usize;
                    o += 2;
                    for _ in 0..nstreams {
                        if o + 3 > data.len() {
                            break;
                        }
                        let pid = u16_be(&data, o);
                        o += 2;
                        let clen = data[o] as usize;
                        o += 1;
                        if o + clen <= data.len() && clen > 0 {
                            let coding = data[o];
                            if pid == 0x1015 && coding == 0x24 {
                                res.has_dv_el = true;
                                if clen >= 2 && (data[o + 1] >> 4) == 6 {
                                    res.dv_el_1080p = true;
                                }
                            } else if coding == 0x83 {
                                truehd_pids.insert(pid);
                            } else if coding == 0x86 {
                                dtshd_pids.insert(pid);
                            }
                        }
                        o += clen;
                    }
                }
            }
        }
    }

    // 仅当存在 TrueHD/DTS-HD 或尚未确认 DV EL 时读取 M2TS 首 512KB 做特征码扫描
    let m2ts_path = bdmv_dir.join("STREAM").join(format!("{clip_id}.m2ts"));
    if let Ok(mut f) = File::open(&m2ts_path) {
        let mut buf = vec![0u8; 192 * 2800]; // ~537 KB
        if let Ok(n) = f.read(&mut buf) {
            let usable = n - (n % 192);
            let mut audio_bufs: HashMap<u16, Vec<u8>> = HashMap::new();
            for pkt in buf[..usable].chunks_exact(192) {
                if pkt[4] != 0x47 {
                    continue;
                }
                let pid = (((pkt[5] & 0x1F) as u16) << 8) | (pkt[6] as u16);
                if pid == 0x1015 {
                    res.has_dv_el = true;
                }
                if truehd_pids.contains(&pid) || dtshd_pids.contains(&pid) {
                    let afc = (pkt[7] >> 4) & 3;
                    let pos = 8 + if afc == 2 || afc == 3 { 1 + pkt[8] as usize } else { 0 };
                    if (afc == 1 || afc == 3) && pos < 192 {
                        let entry = audio_bufs.entry(pid).or_default();
                        if entry.len() < 16384 {
                            entry.extend_from_slice(&pkt[pos..]);
                        }
                    }
                }
            }

            for (pid, bytes) in &audio_bufs {
                if truehd_pids.contains(pid) {
                    let (is_atmos, is_71) = detect_truehd_info(bytes);
                    if is_atmos {
                        res.atmos_pids.insert(*pid);
                    }
                    if is_71 {
                        res.truehd_71_pids.insert(*pid);
                    }
                }
                if dtshd_pids.contains(pid) && detect_dtsx(bytes) {
                    res.dtsx_pids.insert(*pid);
                }
            }
        }
    }

    res
}

/// 在 TrueHD 码流 Major Sync (`F8 72 6F BA`) 中同时探测 Dolby Atmos 与 7.1 声道布局。
fn detect_truehd_info(bytes: &[u8]) -> (bool, bool) {
    let mut is_atmos = false;
    let mut is_71 = false;
    for i in 0..bytes.len().saturating_sub(24) {
        if bytes[i] == 0xF8
            && bytes[i + 1] == 0x72
            && bytes[i + 2] == 0x6F
            && bytes[i + 3] == 0xBA
        {
            // FFmpeg mlp_parser.c 标准偏移（以 Major Sync 0xF8726FBA 为起点）：
            // +4: format_info (4B: sample_rate + 6ch/8ch channel assignment)
            // +4..+8 里的 8ch_channel_assignment (13 bits @ bits 51..63 -> byte+6..+8)
            let ch8_assign = (((bytes[i + 6] as u16) & 0x1F) << 8) | (bytes[i + 7] as u16);
            if ch8_assign != 0 {
                is_71 = true;
            }
            let b16 = bytes[i + 16];
            let b17 = bytes[i + 17];
            let num_substreams = (bytes[i + 15] >> 4) & 0x0F;
            if num_substreams >= 4 || ((b16 & 0x01) != 0 && (b17 & 0x80) != 0) {
                is_atmos = true;
            }
            if is_atmos && is_71 {
                break;
            }
        }
    }
    (is_atmos, is_71)
}

/// 在 DTS-HD Master Audio 码流中检测 DTS:X 对象音频扩展（MDA Sync `0x02 0x00 0x08 0x50` / `0xF2 0x92 0x01`）。
/// 注意 `0x41 A2 95 47` 是通用 DTS-HD XLL 同步字，不可用作 DTS:X 判定。
fn detect_dtsx(bytes: &[u8]) -> bool {
    bytes
        .windows(4)
        .any(|w| w == [0x02, 0x00, 0x08, 0x50])
        || bytes.windows(4).any(|w| w[0] == 0xF2 && w[1] == 0x92 && (w[2] == 0x01 || w[2] == 0x02))
}

fn parse_lang_3(slice: Option<&[u8]>) -> String {
    let Some(s) = slice else {
        return "und".to_string();
    };
    let raw: String = s
        .iter()
        .copied()
        .filter(|b| b.is_ascii_alphabetic())
        .map(|b| (b as char).to_ascii_lowercase())
        .collect();
    if raw.len() == 3 {
        raw
    } else {
        "und".to_string()
    }
}

pub fn iso639_name(code: &str) -> &'static str {
    match code {
        "eng" => "English",
        "jpn" => "Japanese",
        "zho" | "chi" => "Chinese",
        "yue" => "Cantonese",
        "kor" => "Korean",
        "fra" | "fre" => "French",
        "deu" | "ger" => "German",
        "ita" => "Italian",
        "spa" => "Spanish",
        "por" => "Portuguese",
        "rus" => "Russian",
        "nld" | "dut" => "Dutch",
        "pol" => "Polish",
        "ces" | "cze" => "Czech",
        "hun" => "Hungarian",
        "tur" => "Turkish",
        "tha" => "Thai",
        "vie" => "Vietnamese",
        "ara" => "Arabic",
        "heb" => "Hebrew",
        "hin" => "Hindi",
        "swe" => "Swedish",
        "nor" => "Norwegian",
        "dan" => "Danish",
        "fin" => "Finnish",
        "ell" | "gre" => "Greek",
        "ind" => "Indonesian",
        "msa" | "may" => "Malay",
        "ron" | "rum" => "Romanian",
        "ukr" => "Ukrainian",
        _ => "Undetermined",
    }
}

pub fn fmt_hms_ms(secs: f64) -> String {
    let total_ms = (secs.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let s_all = total_ms / 1000;
    let s = s_all % 60;
    let m = (s_all / 60) % 60;
    let h = s_all / 3600;
    format!("{h}:{m:02}:{s:02}.{ms:03}")
}

/// 按共享 M2TS 片段的连通分量分配经典 BDInfo `Group` 编号（从 1 开始，按当前排序首现顺序递增）。
fn assign_playlist_groups(playlists: &mut [BdPlaylistInfo]) {
    let n = playlists.len();
    if n == 0 {
        return;
    }
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    fn union(p: &mut [usize], a: usize, b: usize) {
        let ra = find(p, a);
        let rb = find(p, b);
        if ra != rb {
            p[rb] = ra;
        }
    }

    let mut clip_owner: HashMap<&str, usize> = HashMap::new();
    for (idx, pl) in playlists.iter().enumerate() {
        for seg in &pl.segments {
            if seg.clip_id.is_empty() {
                continue;
            }
            if let Some(&first_idx) = clip_owner.get(seg.clip_id.as_str()) {
                union(&mut parent, first_idx, idx);
            } else {
                clip_owner.insert(seg.clip_id.as_str(), idx);
            }
        }
    }

    let mut root_to_group: HashMap<usize, usize> = HashMap::new();
    let mut next_group = 1usize;
    for idx in 0..n {
        let r = find(&mut parent, idx);
        let g = *root_to_group.entry(r).or_insert_with(|| {
            let cur = next_group;
            next_group += 1;
            cur
        });
        playlists[idx].group = g;
    }
}

pub fn fmt_thousands(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_helpers_format_correctly() {
        assert_eq!(fmt_hms_ms(0.0), "0:00:00.000");
        assert_eq!(fmt_hms_ms(5432.125), "1:30:32.125");
        assert_eq!(fmt_thousands(45678901234), "45,678,901,234");
    }

    #[test]
    fn parse_hevc_hdr10_and_truehd_stream_attrs() {
        // HEVC (0x24), 2160p (8<<4) | 23.976fps (1), HDR10 (1<<4) | BT.2020 (2), hdr_plus=0
        let v = parse_stream_attrs(StreamKind::Video, 0x1011, &[0x24, 0x81, 0x12, 0x00]).unwrap();
        assert_eq!(v.codec, "MPEG-H HEVC Video");
        assert_eq!(v.resolution, "2160p");
        assert_eq!(v.frame_rate, "23.976 fps");
        assert!(v.hdr_tags.contains(&"HDR10".to_string()));
        assert!(v.description.contains("BT.2020"));

        // TrueHD (0x83), 7.1 (12<<4) | 48kHz (1), eng
        let a = parse_stream_attrs(
            StreamKind::Audio,
            0x1100,
            &[0x83, 0xC1, b'e', b'n', b'g'],
        )
        .unwrap();
        assert_eq!(a.codec, "Dolby TrueHD Audio");
        assert_eq!(a.channels, "7.1");
        assert_eq!(a.language_name, "English");
    }

    #[test]
    fn assign_playlist_groups_links_shared_clips() {
        let mk = |name: &str, clips: &[&str]| BdPlaylistInfo {
            name: name.to_string(),
            group: 0,
            duration_secs: 60.0,
            total_bytes: 1000,
            total_bitrate_kbps: 100,
            segments: clips
                .iter()
                .map(|c| BdClipSegment {
                    clip_id: (*c).to_string(),
                    duration_secs: 60.0,
                    file_bytes: 1000,
                })
                .collect(),
            videos: vec![],
            audios: vec![],
            subtitles: vec![],
            ig_streams: vec![],
            chapters: vec![],
            has_dolby_vision: false,
            has_hdr10: false,
            has_hdr10plus: false,
            has_atmos: false,
            is_loop_menu: false,
            is_main: false,
        };
        let mut pls = vec![
            mk("00001.MPLS", &["00003", "00002"]),
            mk("00015.MPLS", &["00003"]),
            mk("00007.MPLS", &["00010"]),
            mk("00008.MPLS", &["00002", "00099"]),
        ];
        assign_playlist_groups(&mut pls);
        assert_eq!(pls[0].group, 1);
        assert_eq!(pls[1].group, 1);
        assert_eq!(pls[2].group, 2);
        assert_eq!(pls[3].group, 1);
    }
}
