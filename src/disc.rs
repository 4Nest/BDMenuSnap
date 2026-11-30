//! 蓝光（HDMV / BD-J / UHD）、DVD（VIDEO_TS）、ISO 镜像与单视频文件识别、
//! 多盘合集递归发现与 BDMV 技术元数据解析。
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

use crate::config::{normalize_path, strip_win_verbatim_str};
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const MRL_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'[')
    .add(b']')
    .add(b'&')
    .add(b'+')
    .add(b'\'');

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum DiscKind {
    BlurayHdmv,
    BlurayBdj,
    DvdVideoTs,
    IsoBluray,
    IsoDvd,
    VideoFile,
}

impl DiscKind {
    pub fn badge_label(&self) -> &'static str {
        match self {
            DiscKind::BlurayHdmv => "BD · HDMV",
            DiscKind::BlurayBdj => "BD · BD-J",
            DiscKind::DvdVideoTs => "DVD",
            DiscKind::IsoBluray => "ISO · BD",
            DiscKind::IsoDvd => "ISO · DVD",
            DiscKind::VideoFile => "VIDEO",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct IgsStreamBrief {
    pub clip_id: String,
    pub pid: u16,
    pub is_in_mux: bool,
    pub file_size: u64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct RegionLockInfo {
    /// 允许播放的区域位掩码：bit0=A(1), bit1=B(2), bit2=C(4)；0 或 7 表示未限制/全区
    pub allowed_mask: u8,
    /// 是否检测到 PSR19 国家码校验（如美版日厂防 JP 逆输入锁）
    pub checks_country: bool,
    /// 检出依据（如 "BD-J disc.properties" / "MovieObject PSR20"）
    pub source: String,
}

impl RegionLockInfo {
    pub fn region_bit(code: &str) -> u8 {
        match code.trim().to_ascii_uppercase().as_str() {
            "A" => 1,
            "B" => 2,
            "C" => 4,
            _ => 1,
        }
    }

    pub fn is_locked(&self) -> bool {
        self.allowed_mask != 0 && self.allowed_mask != 7
    }

    pub fn allows_region(&self, code: &str) -> bool {
        !self.is_locked() || (self.allowed_mask & Self::region_bit(code)) != 0
    }

    pub fn preferred_region(&self) -> Option<&'static str> {
        if !self.is_locked() {
            return None;
        }
        if (self.allowed_mask & 1) != 0 {
            Some("A")
        } else if (self.allowed_mask & 2) != 0 {
            Some("B")
        } else if (self.allowed_mask & 4) != 0 {
            Some("C")
        } else {
            None
        }
    }

    pub fn allowed_regions_text(&self) -> String {
        let mut parts = Vec::new();
        if (self.allowed_mask & 1) != 0 {
            parts.push("A");
        }
        if (self.allowed_mask & 2) != 0 {
            parts.push("B");
        }
        if (self.allowed_mask & 4) != 0 {
            parts.push("C");
        }
        parts.join("/")
    }

    pub fn summary_label(&self) -> Option<String> {
        if self.is_locked() {
            let base = format!("仅 {} 区", self.allowed_regions_text());
            if self.checks_country {
                Some(format!("{base} · 含国家码校验"))
            } else {
                Some(base)
            }
        } else if self.checks_country {
            Some("含国家码校验 (PSR19)".to_string())
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BdmvMeta {
    pub index_version: String,
    pub is_uhd: bool,
    pub video_codec: String,
    pub is_4k_stream: bool,
    pub jars: Vec<String>,
    pub igs_streams: Vec<IgsStreamBrief>,
    pub playlist_count: usize,
    pub main_duration_secs: f64,
    pub total_stream_bytes: u64,
    pub has_aacs: bool,
    pub region_lock: RegionLockInfo,
    /// BD-J 菜单框架识别提示（如 GRIN / Universal Radius / Sony Deluxe / BDJConverter）
    pub bdj_engine_hint: String,
    /// 静态探测 BD-J 原盘是否原生支持鼠标点选（Some(true)=支持, Some(false)=仅遥控键, None=非 BD-J 或未知）
    pub bdj_mouse_capable: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscInfo {
    pub root_path: PathBuf,
    pub bdmv_dir: Option<PathBuf>,
    /// 展示名与截图子目录基准名（含父作品消歧）
    pub name: String,
    /// 合集切盘菜单使用的简短标签（如 `Vol.1` / `PCXE-51083②` / `DISC2`）
    pub short_label: String,
    pub kind: DiscKind,
    pub is_uhd: bool,
    pub mrl: String,
    pub bdmv_meta: Option<BdmvMeta>,
}

impl DiscInfo {
    pub fn has_hdmv_igs(&self) -> bool {
        if self.bdmv_dir.is_none() {
            return false;
        }
        self.bdmv_meta
            .as_ref()
            .map(|m| !m.igs_streams.is_empty())
            .unwrap_or(self.kind == DiscKind::BlurayHdmv)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscCollection {
    pub source_path: PathBuf,
    pub collection_name: String,
    pub discs: Vec<DiscInfo>,
}

#[inline]
fn u16_be(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

#[inline]
fn u32_be(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// 精确嗅探 ISO 镜像属于 Blu-ray 还是 DVD：
/// 1) 扫描前 2 MB 特征字符串（BDMV / VIDEO_TS、ASCII 与 UTF-16LE）
/// 2) 校验 ISO9660 PVD (`CD001`) 与 UDF 卷识别符（`NSR03` -> BD 2.50，`NSR02` -> DVD 1.02）
/// 3) 最终按体积 > 9 GB 兜底为 Blu-ray，<= 9 GB 兜底为 DVD
pub fn sniff_iso_kind(iso_path: &Path) -> DiscKind {
    if let Ok(mut f) = fs::File::open(iso_path) {
        let mut buf = vec![0u8; 2 * 1024 * 1024];
        if let Ok(n) = f.read(&mut buf) {
            let slice = &buf[..n];
            let has_bdmv = slice.windows(4).any(|w| w == b"BDMV")
                || slice.windows(8).any(|w| w == b"B\0D\0M\0V\0");
            if has_bdmv {
                return DiscKind::IsoBluray;
            }
            let has_vts = slice.windows(8).any(|w| w == b"VIDEO_TS")
                || slice
                    .windows(16)
                    .any(|w| w == b"V\0I\0D\0E\0O\0_\0T\0S\0");
            if has_vts {
                return DiscKind::IsoDvd;
            }
            let head = &slice[..n.min(256 * 1024)];
            let has_nsr03 = head.windows(5).any(|w| w == b"NSR03");
            let has_nsr02 = head.windows(5).any(|w| w == b"NSR02");
            let is_cd001 = n > 0x8006 && &slice[0x8001..0x8006] == b"CD001";
            if has_nsr03 && !is_cd001 {
                return DiscKind::IsoBluray;
            }
            if is_cd001 || has_nsr02 {
                return DiscKind::IsoDvd;
            }
        }
    }
    if let Ok(meta) = fs::metadata(iso_path) {
        if meta.len() > 9 * 1024 * 1024 * 1024 {
            return DiscKind::IsoBluray;
        }
    }
    DiscKind::IsoDvd
}

/// 快速解析 BDMV 技术元数据（毫秒级，不读大 m2ts 内容）。
pub fn inspect_bdmv_meta(bdmv_dir: &Path) -> BdmvMeta {
    let index_version = fs::read(bdmv_dir.join("index.bdmv"))
        .ok()
        .filter(|b| b.len() >= 8)
        .map(|b| String::from_utf8_lossy(&b[..8]).to_string())
        .unwrap_or_default();
    let is_uhd = index_version == "INDX0300";

    // 扫描 JAR
    let mut jars = Vec::new();
    if let Ok(rd) = fs::read_dir(bdmv_dir.join("JAR")) {
        for e in rd.filter_map(|x| x.ok()) {
            let p = e.path();
            if p.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("jar"))
                .unwrap_or(false)
            {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    jars.push(name.to_string());
                }
            }
        }
    }
    jars.sort();

    // 统计 STREAM 目录文件体积映射
    let stream_dir = bdmv_dir.join("STREAM");
    let mut stream_sizes: HashMap<String, u64> = HashMap::new();
    let mut total_stream_bytes = 0u64;
    if let Ok(rd) = fs::read_dir(&stream_dir) {
        for e in rd.filter_map(|x| x.ok()) {
            let p = e.path();
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    total_stream_bytes = total_stream_bytes.saturating_add(m.len());
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        stream_sizes.insert(stem.to_string(), m.len());
                    }
                }
            }
        }
    }

    // 解析 CLIPINF：发现所有 IGS 流、识别主视频编码与是否 4K
    let mut igs_streams = Vec::new();
    let mut best_video_size = 0u64;
    let mut video_codec = String::new();
    let mut is_4k_stream = is_uhd;

    if let Ok(rd) = fs::read_dir(bdmv_dir.join("CLIPINF")) {
        let mut clpis: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
        clpis.sort();
        for p in clpis {
            if !p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("clpi"))
                .unwrap_or(false)
            {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(data) = fs::read(&p) else { continue };
            if data.len() < 64 || &data[..4] != b"HDMV" {
                continue;
            }
            let prog_off = u32_be(&data, 12) as usize;
            if prog_off + 6 > data.len() {
                continue;
            }
            let mut o = prog_off + 5;
            let num_progs = data[o] as usize;
            o += 1;

            let mut ig_pid: Option<u16> = None;
            let mut has_video = false;
            let mut clip_codec: Option<&'static str> = None;
            let mut clip_4k = false;

            for _ in 0..num_progs {
                o += 6;
                if o + 2 > data.len() {
                    break;
                }
                let num_streams = data[o] as usize;
                o += 2;
                for _ in 0..num_streams {
                    if o + 3 > data.len() {
                        break;
                    }
                    let pid = u16_be(&data, o);
                    let clen = data[o + 2] as usize;
                    o += 3;
                    if o < data.len() {
                        let st = data[o];
                        match st {
                            0x91 => {
                                if ig_pid.is_none() {
                                    ig_pid = Some(pid);
                                }
                            }
                            0x24 => {
                                has_video = true;
                                clip_codec = Some("HEVC (H.265)");
                                // CLPI 视频格式码高 4 位：8 = 2160p
                                if o + 1 < data.len() && (data[o + 1] >> 4) == 8 {
                                    clip_4k = true;
                                }
                            }
                            0x1B => {
                                has_video = true;
                                if clip_codec.is_none() {
                                    clip_codec = Some("AVC (H.264)");
                                }
                            }
                            0x20 => {
                                has_video = true;
                                clip_codec = Some("MVC (3D)");
                            }
                            0x02 => {
                                has_video = true;
                                if clip_codec.is_none() {
                                    clip_codec = Some("MPEG-2");
                                }
                            }
                            0xEA => {
                                has_video = true;
                                if clip_codec.is_none() {
                                    clip_codec = Some("VC-1");
                                }
                            }
                            _ => {}
                        }
                    }
                    o += clen;
                }
            }

            let fsz = stream_sizes.get(stem).copied().unwrap_or(0);
            if let Some(pid) = ig_pid {
                igs_streams.push(IgsStreamBrief {
                    clip_id: stem.to_string(),
                    pid,
                    is_in_mux: has_video,
                    file_size: fsz,
                });
            }
            if has_video && fsz >= best_video_size {
                best_video_size = fsz;
                if let Some(c) = clip_codec {
                    video_codec = c.to_string();
                }
                if clip_4k {
                    is_4k_stream = true;
                }
            }
        }
    }

    // 扫描 PLAYLIST 统计播放列表数与最长主片时长
    let mut playlist_count = 0usize;
    let mut main_duration_secs = 0.0f64;
    if let Ok(rd) = fs::read_dir(bdmv_dir.join("PLAYLIST")) {
        for e in rd.filter_map(|x| x.ok()) {
            let p = e.path();
            if !p
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| x.eq_ignore_ascii_case("mpls"))
                .unwrap_or(false)
            {
                continue;
            }
            playlist_count += 1;
            if let Ok(data) = fs::read(&p) {
                if let Some(dur) = parse_mpls_duration_secs(&data) {
                    if dur > main_duration_secs {
                        main_duration_secs = dur;
                    }
                }
            }
        }
    }

    let has_aacs = bdmv_dir
        .parent()
        .map(|root| root.join("AACS").is_dir())
        .unwrap_or(false);

    let region_lock = detect_bdmv_region_lock(bdmv_dir);
    let (bdj_engine_hint, bdj_mouse_capable) = if jars.is_empty() {
        (String::new(), None)
    } else {
        detect_bdj_mouse_info(bdmv_dir, &jars)
    };

    BdmvMeta {
        index_version,
        is_uhd,
        video_codec,
        is_4k_stream,
        jars,
        igs_streams,
        playlist_count,
        main_duration_secs,
        total_stream_bytes,
        has_aacs,
        region_lock,
        bdj_engine_hint,
        bdj_mouse_capable,
    }
}

/// 零依赖读取 BD-J JAR 的 ZIP 中央目录文件名表，快速识别主流商业 BD-J 菜单引擎与鼠标交互能力。
fn detect_bdj_mouse_info(bdmv_dir: &Path, jars: &[String]) -> (String, Option<bool>) {
    let jar_dir = bdmv_dir.join("JAR");
    let mut is_grin = false;
    let mut is_uni_radius = false;
    let mut is_sony_deluxe = false;
    let mut is_bdj_converter = false;

    for name in jars.iter().take(12) {
        let Ok(data) = fs::read(jar_dir.join(name)) else {
            continue;
        };
        // 从 ZIP 文件尾逆向定位 End of Central Directory (PK\x05\x06) 读取未压缩的条目路径表
        let search_start = data.len().saturating_sub(65558);
        let mut eocd = None;
        for pos in (search_start..=data.len().saturating_sub(22)).rev() {
            if &data[pos..pos + 4] == b"PK\x05\x06" {
                eocd = Some(pos);
                break;
            }
        }
        let Some(ep) = eocd else { continue };
        let cd_size = u32::from_le_bytes([data[ep + 12], data[ep + 13], data[ep + 14], data[ep + 15]]) as usize;
        let cd_off = u32::from_le_bytes([data[ep + 16], data[ep + 17], data[ep + 18], data[ep + 19]]) as usize;
        if cd_off + cd_size > data.len() {
            continue;
        }
        let mut p = cd_off;
        let end = cd_off + cd_size;
        while p + 46 <= end {
            if &data[p..p + 4] != b"PK\x01\x02" {
                break;
            }
            let name_len = u16::from_le_bytes([data[p + 28], data[p + 29]]) as usize;
            let extra_len = u16::from_le_bytes([data[p + 30], data[p + 31]]) as usize;
            let comment_len = u16::from_le_bytes([data[p + 32], data[p + 33]]) as usize;
            let next = p + 46 + name_len + extra_len + comment_len;
            if next > end {
                break;
            }
            let entry_name = String::from_utf8_lossy(&data[p + 46..p + 46 + name_len]);
            if entry_name.contains("com/hdcookbook/grin/") {
                is_grin = true;
            } else if entry_name.contains("com/uni/radius/") {
                is_uni_radius = true;
            } else if entry_name.contains("com/bydeluxe/bluray/") {
                is_sony_deluxe = true;
            } else if entry_name.contains("bdjconverter/") {
                is_bdj_converter = true;
            }
            p = next;
        }
    }

    if is_grin {
        ("GRIN".to_string(), Some(true))
    } else if is_uni_radius {
        ("Universal Radius (桥接)".to_string(), Some(true))
    } else if is_sony_deluxe {
        ("Sony / Deluxe".to_string(), Some(false))
    } else if is_bdj_converter {
        ("BDJConverter".to_string(), Some(false))
    } else {
        (String::new(), None)
    }
}

/// 静态解析 BDMV 区域锁与国家码校验（支持 BD-J disc.properties 与 HDMV MovieObject.bdmv 三大商业锁区模式）。
fn detect_bdmv_region_lock(bdmv_dir: &Path) -> RegionLockInfo {
    let mut info = RegionLockInfo::default();

    // 1. 优先扫描 BD-J JAR 目录下的 disc.properties（如索尼等大厂清晰声明 Alockout/Blockout/Clockout）
    if let Some(prop_lock) = scan_bdj_disc_properties(&bdmv_dir.join("JAR")) {
        info = prop_lock;
    }

    // 2. 静态解析 MovieObject.bdmv 指令中的 PSR20 (区域码) 与 PSR19 (国家码)
    if let Ok(data) = fs::read(bdmv_dir.join("MovieObject.bdmv")) {
        let mobj_lock = parse_movie_object_region_lock(&data);
        if mobj_lock.checks_country {
            info.checks_country = true;
        }
        if !info.is_locked() && mobj_lock.is_locked() {
            info.allowed_mask = mobj_lock.allowed_mask;
            info.source = mobj_lock.source;
        }
    }

    info
}

fn scan_bdj_disc_properties(jar_dir: &Path) -> Option<RegionLockInfo> {
    if !jar_dir.is_dir() {
        return None;
    }
    let mut stack = vec![(jar_dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_dir() && depth < 2 {
                stack.push((p, depth + 1));
            } else if p.is_file()
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("disc.properties"))
                    .unwrap_or(false)
            {
                if let Ok(txt) = fs::read_to_string(&p) {
                    if let Some(lock) = parse_disc_properties_region(&txt) {
                        return Some(lock);
                    }
                }
            }
        }
    }
    None
}

fn parse_disc_properties_region(txt: &str) -> Option<RegionLockInfo> {
    let mut free = None::<bool>;
    let mut a_lock = None::<bool>;
    let mut b_lock = None::<bool>;
    let mut c_lock = None::<bool>;
    for raw_line in txt.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        let is_one = val == "1" || val.eq_ignore_ascii_case("true");
        match key.as_str() {
            "region.free" => free = Some(is_one),
            "region.alockout" => a_lock = Some(is_one),
            "region.blockout" => b_lock = Some(is_one),
            "region.clockout" => c_lock = Some(is_one),
            _ => {}
        }
    }
    if free == Some(true) {
        return None;
    }
    if a_lock.is_some() || b_lock.is_some() || c_lock.is_some() {
        let mut mask = 0u8;
        if !a_lock.unwrap_or(false) {
            mask |= 1;
        }
        if !b_lock.unwrap_or(false) {
            mask |= 2;
        }
        if !c_lock.unwrap_or(false) {
            mask |= 4;
        }
        if (1..=6).contains(&mask) {
            return Some(RegionLockInfo {
                allowed_mask: mask,
                checks_country: false,
                source: "BD-J disc.properties".to_string(),
            });
        }
    }
    None
}

fn parse_movie_object_region_lock(data: &[u8]) -> RegionLockInfo {
    const PSR19: u32 = 0x8000_0013;
    const PSR20: u32 = 0x8000_0014;
    let mut info = RegionLockInfo::default();
    if data.len() < 50 || &data[..4] != b"MOBJ" {
        return info;
    }

    let mut off = 48usize;
    let num_objs = u16_be(data, off) as usize;
    off += 2;

    let mut detected_mask = 0u8;
    for _ in 0..num_objs {
        if off + 4 > data.len() {
            break;
        }
        let num_cmds = u16_be(data, off + 2) as usize;
        off += 4;
        let bytes_needed = num_cmds.saturating_mul(12);
        if off + bytes_needed > data.len() {
            break;
        }

        let mut cmds: Vec<(u32, u32, u32)> = Vec::with_capacity(num_cmds);
        for i in 0..num_cmds {
            let co = off + i * 12;
            cmds.push((u32_be(data, co), u32_be(data, co + 4), u32_be(data, co + 8)));
        }
        off += bytes_needed;

        // 检测是否读取了 PSR19（国家码）
        for &(_, dst, src) in &cmds {
            if dst == PSR19 || src == PSR19 {
                info.checks_country = true;
            }
        }
        if detected_mask != 0 {
            continue;
        }

        // 模式 1：直接 `ne PSR20, IMM`（紧跟跳转指令 -> 仅允许 IMM 对应的区，如德版 ne PSR20, 2）
        for i in 0..cmds.len() {
            let (op, dst, src) = cmds[i];
            if (op == 0x4840_0300 || op == 0x5040_0300)
                && dst == PSR20
                && (1..=6).contains(&src)
            {
                if let Some(&(nop, _, _)) = cmds.get(i + 1) {
                    if (nop >> 28) == 0x2 || (nop >> 28) == 0x0 {
                        detected_mask = src as u8;
                        break;
                    }
                }
            }
        }
        if detected_mask != 0 {
            continue;
        }

        // 模式 2：`eq PSR20, 1/2/4` 多路分派（如意版 Yamato：A/C 跳锁区页，唯一不重目标为合法区）
        let mut eq_targets: Vec<(u8, (u32, u32))> = Vec::new();
        for i in 0..cmds.len() {
            let (op, dst, src) = cmds[i];
            if (op == 0x4840_0200 || op == 0x5040_0200)
                && dst == PSR20
                && matches!(src, 1 | 2 | 4)
            {
                if let Some(&(nop, ndst, _)) = cmds.get(i + 1) {
                    eq_targets.push((src as u8, (nop, ndst)));
                }
            }
        }
        if eq_targets.len() >= 2 {
            let mut tgt_freq: HashMap<(u32, u32), usize> = HashMap::new();
            for &(_, tgt) in &eq_targets {
                *tgt_freq.entry(tgt).or_insert(0) += 1;
            }
            let unique_regions: Vec<u8> = eq_targets
                .iter()
                .filter(|(_, tgt)| tgt_freq.get(tgt).copied().unwrap_or(0) == 1)
                .map(|(r, _)| *r)
                .collect();
            let shared_exists = tgt_freq.values().any(|&c| c >= 2);
            if shared_exists && !unique_regions.is_empty() {
                let mut m = 0u8;
                for r in unique_regions {
                    m |= r;
                }
                if (1..=6).contains(&m) {
                    detected_mask = m;
                    continue;
                }
            }
        }

        // 模式 3：`move reg, PSR20` 后按位与区域掩码（如美版 Crunchyroll: move r4075, 3; move r4078, PSR20; and r4078, r4075）
        let mut reg_imm: HashMap<u32, u32> = HashMap::new();
        for i in 0..cmds.len() {
            let (op, dst, src) = cmds[i];
            if op == 0x5040_0001 || op == 0x9040_0001 {
                reg_imm.insert(dst, src);
            } else if (op == 0x5000_0001 || op == 0x9000_0001) && src == PSR20 {
                let psr_reg = dst;
                let end = (i + 7).min(cmds.len());
                for &(aop, adst, asrc) in &cmds[i + 1..end] {
                    if adst != psr_reg {
                        continue;
                    }
                    if (aop == 0x5040_0009 || aop == 0x9040_0009) && (1..=6).contains(&asrc) {
                        detected_mask = asrc as u8;
                        break;
                    }
                    if aop == 0x5000_0009 || aop == 0x9000_0009 {
                        if let Some(&mask_val) = reg_imm.get(&asrc) {
                            if (1..=6).contains(&mask_val) {
                                detected_mask = mask_val as u8;
                                break;
                            }
                        }
                    }
                }
                if detected_mask != 0 {
                    break;
                }
            }
        }
    }

    if (1..=6).contains(&detected_mask) {
        info.allowed_mask = detected_mask;
        info.source = "MovieObject PSR20".to_string();
    }
    info
}

fn parse_mpls_duration_secs(data: &[u8]) -> Option<f64> {
    if data.len() < 32 || &data[..4] != b"MPLS" {
        return None;
    }
    let pl_off = u32_be(data, 8) as usize;
    if pl_off + 10 > data.len() {
        return None;
    }
    let mut o = pl_off + 6;
    let num_pi = u16_be(data, o) as usize;
    o += 4;
    let mut total = 0.0f64;
    let mut clip_counts: HashMap<String, usize> = HashMap::new();
    for _ in 0..num_pi {
        if o + 2 > data.len() {
            break;
        }
        let pi_len = u16_be(data, o) as usize;
        o += 2;
        if o + 20 > data.len() || o + pi_len > data.len() {
            break;
        }
        // 标准 Blu-ray PlayItem 结构：
        // 0..5 clip_name, 5..9 codec("M2TS"), 9..11 reserved/flags, 11 ref_stc, 12..16 in_time, 16..20 out_time
        let clip = String::from_utf8_lossy(&data[o..o + 5]).to_string();
        *clip_counts.entry(clip).or_insert(0) += 1;
        let in_t = u32_be(data, o + 12);
        let out_t = u32_be(data, o + 16);
        if out_t > in_t && (out_t - in_t) < 45000 * 3600 * 12 {
            total += (out_t - in_t) as f64 / 45000.0;
        }
        o += pi_len;
    }
    // 排除靠大量重复同一 clip 拼接实现的循环背景/主菜单 MPLS
    // （既含纯单段循环如 151×A，也含「1 段过渡动画 + 数百次循环背景」如 A + 252×B / A + 901×B）
    let max_repeat = clip_counts.values().copied().max().unwrap_or(0);
    if num_pi >= 16 && max_repeat >= 12 && max_repeat * 2 >= num_pi {
        return None;
    }
    Some(total)
}

pub fn path_to_mrl(scheme: &str, path: &Path) -> String {
    // 保留映射盘符（如 Z:\...）而不通过 canonicalize 展开为 \\192.168.x.x\... UNC 路径，
    // 避免 Java BD-J SecurityManager / BDJClassLoader 对 UNC 路径产生额外兼容问题。
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let s = strip_win_verbatim_str(&abs.to_string_lossy());
    let normalized = s.replace('\\', "/");
    let encoded = utf8_percent_encode(&normalized, MRL_ENCODE_SET).to_string();
    format!("{scheme}:///{encoded}")
}

/// 判断目录名是否为无语义的通用光盘卷标（如 `BDROM`、`DVD_VIDEO`、`DISC1`）。
fn is_generic_disc_folder(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return true;
    }
    matches!(
        upper.as_str(),
        "BDROM"
            | "BD_ROM"
            | "BDVIDEO"
            | "BD_VIDEO"
            | "BDMV"
            | "DVD_VIDEO"
            | "DVDVIDEO"
            | "DVD"
            | "VIDEO_TS"
            | "DISC"
            | "DISK"
            | "BD"
            | "UHD"
    ) || upper.starts_with("DISC ")
        || upper.starts_with("DISC_")
        || upper.starts_with("DISC") && upper[4..].chars().all(|c| c.is_ascii_digit())
        || upper.starts_with("VOL") && upper.len() <= 8
}

/// 从路径向上提炼更有语义的展示名称（同时避免把磁盘根或顶层大库如 `D:\Media` 当作作品名）。
fn build_semantic_disc_name(disc_root: &Path, anchor_root: Option<&Path>) -> (String, String) {
    let leaf = disc_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Disc")
        .trim()
        .to_string();

    // 若给出了合集锚点目录（用户拖入的顶层文件夹），优先用相对路径构造语义名称
    if let Some(anchor) = anchor_root {
        if let Ok(rel) = disc_root.strip_prefix(anchor) {
            let anchor_name = anchor
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Collection")
                .trim()
                .to_string();
            let parts: Vec<String> = rel
                .components()
                .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_string()))
                .filter(|s| !is_generic_disc_folder(s))
                .collect();

            if parts.is_empty() {
                // 如 `[DVD][200915] Seitokai OAD\DVD_VIDEO` -> 直接用父目录名
                return (anchor_name.clone(), leaf);
            }
            let short = parts.join(" / ");
            let full = if anchor_name.eq_ignore_ascii_case(&short) {
                anchor_name
            } else {
                format!("{anchor_name} · {short}")
            };
            return (full, short);
        }
    }

    // 单盘直接打开场景：若末级目录是 `BDROM` / `DVD_VIDEO` 或极短纯大写卷标（如 `TOUKUTSUOU_1`），拼上父目录作品名
    let looks_like_vol_id = !leaf.is_empty()
        && leaf
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == '-');

    if is_generic_disc_folder(&leaf) || looks_like_vol_id {
        if let Some(parent) = disc_root.parent() {
            if let Some(pname) = parent.file_name().and_then(|s| s.to_str()) {
                let p_upper = pname.to_ascii_uppercase();
                // 避免把 `U2`、`BD-Raw` 等常见库根名拼进来
                let is_library_root = matches!(
                    p_upper.as_str(),
                    "U2" | "BD-RAW" | "BDMV" | "DOWNLOADS" | "MOVIES" | "ANIME" | "TEMP"
                ) || pname.len() <= 2;
                if !is_library_root {
                    if is_generic_disc_folder(&leaf) {
                        return (pname.to_string(), leaf);
                    }
                    return (format!("{pname} · {leaf}"), leaf);
                }
            }
        }
    }

    (leaf.clone(), leaf)
}

fn build_bdmv_disc(root_dir: PathBuf, bdmv_dir: PathBuf, anchor: Option<&Path>) -> DiscInfo {
    let root_dir = normalize_path(&root_dir);
    let bdmv_dir = normalize_path(&bdmv_dir);
    let meta = inspect_bdmv_meta(&bdmv_dir);
    let kind = if !meta.jars.is_empty() {
        DiscKind::BlurayBdj
    } else {
        DiscKind::BlurayHdmv
    };
    let is_uhd = meta.is_uhd;
    let (name, mut short_label) = build_semantic_disc_name(&root_dir, anchor);
    if is_uhd && !short_label.to_ascii_uppercase().contains("UHD") {
        short_label = format!("{short_label} [UHD]");
    }
    let mrl = path_to_mrl("bluray", &root_dir);
    DiscInfo {
        root_path: root_dir,
        bdmv_dir: Some(bdmv_dir),
        name,
        short_label,
        kind,
        is_uhd,
        mrl,
        bdmv_meta: Some(meta),
    }
}

fn build_dvd_disc(root_dir: PathBuf, anchor: Option<&Path>) -> DiscInfo {
    let root_dir = normalize_path(&root_dir);
    let (name, short_label) = build_semantic_disc_name(&root_dir, anchor);
    let mrl = path_to_mrl("dvd", &root_dir);
    DiscInfo {
        root_path: root_dir,
        bdmv_dir: None,
        name,
        short_label,
        kind: DiscKind::DvdVideoTs,
        is_uhd: false,
        mrl,
        bdmv_meta: None,
    }
}

fn build_file_disc(raw: &Path, force_iso_dvd: Option<bool>, anchor: Option<&Path>) -> Option<DiscInfo> {
    let raw = normalize_path(raw);
    let ext = raw
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let stem = raw
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Disc")
        .to_string();

    if ext == "iso" {
        let kind = match force_iso_dvd {
            Some(true) => DiscKind::IsoDvd,
            Some(false) => DiscKind::IsoBluray,
            None => sniff_iso_kind(&raw),
        };
        let scheme = if kind == DiscKind::IsoDvd {
            "dvd"
        } else {
            "bluray"
        };
        let name = if is_generic_disc_folder(&stem) {
            raw.parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .map(|p| format!("{p} · {stem}"))
                .unwrap_or_else(|| stem.clone())
        } else if let Some(anc) = anchor {
            if let Ok(rel) = raw.strip_prefix(anc) {
                rel.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&stem)
                    .to_string()
            } else {
                stem.clone()
            }
        } else {
            stem.clone()
        };
        return Some(DiscInfo {
            root_path: raw.clone(),
            bdmv_dir: None,
            name,
            short_label: stem,
            kind,
            is_uhd: false,
            mrl: path_to_mrl(scheme, &raw),
            bdmv_meta: None,
        });
    }

    const VIDEO_EXTS: &[&str] = &[
        "m2ts", "mkv", "mp4", "ts", "vob", "mpg", "mpeg", "mov", "avi", "webm",
    ];
    if VIDEO_EXTS.contains(&ext.as_str()) {
        return Some(DiscInfo {
            root_path: raw.clone(),
            bdmv_dir: None,
            name: stem.clone(),
            short_label: stem,
            kind: DiscKind::VideoFile,
            is_uhd: false,
            mrl: path_to_mrl("file", &raw),
            bdmv_meta: None,
        });
    }
    None
}

/// 自然排序键：将文本切分为字母/数字段，同时把 `①②③...` 映射为对应数字，保证 Vol.1~10 / DISC1~2 顺序正确。
/// 自然排序比较（供目录浏览与多盘排序共用）。
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    natural_sort_key(a).cmp(&natural_sort_key(b))
}

/// 轻量 O(1) 判定给定目录是否直接包含单张 Blu-ray / DVD 原盘（不递归，供服务端目录树快速打标）。
pub fn disc_kind_if_direct_disc(dir: &Path) -> Option<(String, bool)> {
    let bdmv = dir.join("BDMV");
    if bdmv.join("index.bdmv").is_file() || bdmv.join("INDEX.BDM").is_file() {
        let has_jar = bdmv
            .join("JAR")
            .read_dir()
            .ok()
            .map(|mut rd| {
                rd.any(|e| {
                    e.ok()
                        .and_then(|x| {
                            x.path()
                                .extension()
                                .map(|ext| ext.eq_ignore_ascii_case("jar"))
                        })
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false);
        // 快速检查 index.bdmv 前 8 字节是否 INDX0300 (UHD)
        let is_uhd = fs::read(bdmv.join("index.bdmv"))
            .ok()
            .map(|b| b.len() >= 8 && &b[0..8] == b"INDX0300")
            .unwrap_or(false);
        let badge = if has_jar {
            "BD · BD-J".to_string()
        } else {
            "BD · HDMV".to_string()
        };
        return Some((badge, is_uhd));
    }
    if dir.join("VIDEO_TS").join("VIDEO_TS.IFO").is_file()
        || dir.join("DVD_VIDEO").join("VIDEO_TS").join("VIDEO_TS.IFO").is_file()
        || dir.join("VIDEO_TS.IFO").is_file()
    {
        return Some(("DVD".to_string(), false));
    }
    None
}

fn natural_sort_key(s: &str) -> Vec<(u8, u64, String)> {
    let mut parts = Vec::new();
    let mut cur_str = String::new();
    let mut cur_num: Option<u64> = None;

    for ch in s.chars() {
        let circled = match ch {
            '①' => Some(1),
            '②' => Some(2),
            '③' => Some(3),
            '④' => Some(4),
            '⑤' => Some(5),
            '⑥' => Some(6),
            '⑦' => Some(7),
            '⑧' => Some(8),
            '⑨' => Some(9),
            _ => None,
        };
        if let Some(d) = ch.to_digit(10).map(|v| v as u64).or(circled) {
            if !cur_str.is_empty() {
                parts.push((0, 0, std::mem::take(&mut cur_str)));
            }
            cur_num = Some(cur_num.unwrap_or(0).saturating_mul(10).saturating_add(d));
        } else {
            if let Some(n) = cur_num.take() {
                parts.push((1, n, String::new()));
            }
            cur_str.extend(ch.to_lowercase());
        }
    }
    if !cur_str.is_empty() {
        parts.push((0, 0, cur_str));
    }
    if let Some(n) = cur_num {
        parts.push((1, n, String::new()));
    }
    parts
}

fn should_skip_subdir(name_upper: &str) -> bool {
    matches!(
        name_upper,
        "BACKUP"
            | "CERTIFICATE"
            | "AUXDATA"
            | "META"
            | "JAR"
            | "BDJO"
            | "CLIPINF"
            | "PLAYLIST"
            | "STREAM"
            | "AACS"
            | "ANY!"
            | "MAKEMKV"
            | "SCANS"
            | "CD"
            | "BOOKLET"
            | "$RECYCLE.BIN"
            | "SYSTEM VOLUME INFORMATION"
    )
}

fn scan_dir_recursive(
    dir: &Path,
    anchor: &Path,
    depth: usize,
    force_iso_dvd: Option<bool>,
    out: &mut Vec<DiscInfo>,
    seen_roots: &mut HashSet<String>,
) {
    if depth > 3 {
        return;
    }

    // 优先检查当前目录本身是否直接是一张原盘
    if dir.join("BDMV").join("index.bdmv").is_file() {
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if seen_roots.insert(key) {
            out.push(build_bdmv_disc(
                dir.to_path_buf(),
                dir.join("BDMV"),
                Some(anchor),
            ));
        }
        return;
    }
    if dir.join("VIDEO_TS").join("VIDEO_TS.IFO").is_file() {
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if seen_roots.insert(key) {
            out.push(build_dvd_disc(dir.to_path_buf(), Some(anchor)));
        }
        return;
    }
    if dir.join("VIDEO_TS.IFO").is_file() {
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if seen_roots.insert(key) {
            out.push(build_dvd_disc(dir.to_path_buf(), Some(anchor)));
        }
        return;
    }

    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut subdirs = Vec::new();
    let mut isos = Vec::new();

    for entry in rd.filter_map(|e| e.ok()) {
        let p = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            let name_upper = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_uppercase();
            if name_upper == "BDMV" && p.join("index.bdmv").is_file() {
                let root = p.parent().unwrap_or(&p).to_path_buf();
                let key = root.to_string_lossy().to_ascii_lowercase();
                if seen_roots.insert(key) {
                    out.push(build_bdmv_disc(root, p, Some(anchor)));
                }
            } else if name_upper == "VIDEO_TS" && p.join("VIDEO_TS.IFO").is_file() {
                let root = p.parent().unwrap_or(&p).to_path_buf();
                let key = root.to_string_lossy().to_ascii_lowercase();
                if seen_roots.insert(key) {
                    out.push(build_dvd_disc(root, Some(anchor)));
                }
            } else if !should_skip_subdir(&name_upper) {
                subdirs.push(p);
            }
        } else if ft.is_file() {
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("iso"))
                .unwrap_or(false)
            {
                isos.push(p);
            }
        }
    }

    for iso in isos {
        if let Some(info) = build_file_disc(&iso, force_iso_dvd, Some(anchor)) {
            let key = info.root_path.to_string_lossy().to_ascii_lowercase();
            if seen_roots.insert(key) {
                out.push(info);
            }
        }
    }

    for sub in subdirs {
        scan_dir_recursive(&sub, anchor, depth + 1, force_iso_dvd, out, seen_roots);
    }
}

/// 解析单盘或包含多张原盘/ISO 的合集目录。
pub fn resolve_disc_collection(raw: &Path, force_iso_dvd: Option<bool>) -> Option<DiscCollection> {
    if !raw.exists() {
        return None;
    }
    let raw = normalize_path(raw);

    // 1. 文件入口：ISO / index.bdmv / VIDEO_TS.IFO / 单视频文件
    if raw.is_file() {
        if let Some(parent) = raw.parent() {
            let fname = raw
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_uppercase();
            if fname == "INDEX.BDMV" || fname == "VIDEO_TS.IFO" {
                return resolve_disc_collection(parent, force_iso_dvd);
            }
        }
        let info = build_file_disc(&raw, force_iso_dvd, None)?;
        let cname = info.name.clone();
        return Some(DiscCollection {
            source_path: raw,
            collection_name: cname,
            discs: vec![info],
        });
    }

    // 2. 目录直接是 BDMV 或 VIDEO_TS（用户选了内层文件夹）
    let dir_name_upper = raw
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_uppercase();

    if dir_name_upper == "BDMV" && raw.join("index.bdmv").is_file() {
        let root_dir = raw.parent().unwrap_or(&raw).to_path_buf();
        let info = build_bdmv_disc(root_dir.clone(), raw, None);
        let cname = info.name.clone();
        return Some(DiscCollection {
            source_path: root_dir,
            collection_name: cname,
            discs: vec![info],
        });
    }
    if dir_name_upper == "VIDEO_TS" && raw.join("VIDEO_TS.IFO").is_file() {
        let root_dir = raw.parent().unwrap_or(&raw).to_path_buf();
        let info = build_dvd_disc(root_dir.clone(), None);
        let cname = info.name.clone();
        return Some(DiscCollection {
            source_path: root_dir,
            collection_name: cname,
            discs: vec![info],
        });
    }

    // 3. 目录直接是单盘根（含 BDMV/index.bdmv 或 VIDEO_TS/VIDEO_TS.IFO）
    if raw.join("BDMV").join("index.bdmv").is_file() {
        let info = build_bdmv_disc(raw.clone(), raw.join("BDMV"), None);
        let cname = info.name.clone();
        return Some(DiscCollection {
            source_path: raw,
            collection_name: cname,
            discs: vec![info],
        });
    }
    if raw.join("VIDEO_TS").join("VIDEO_TS.IFO").is_file() || raw.join("VIDEO_TS.IFO").is_file() {
        let info = build_dvd_disc(raw.clone(), None);
        let cname = info.name.clone();
        return Some(DiscCollection {
            source_path: raw,
            collection_name: cname,
            discs: vec![info],
        });
    }

    // 4. 递归扫描外层目录，自动发现嵌套单盘或多盘合集（BDMV / VIDEO_TS / ISO）
    let mut discs = Vec::new();
    let mut seen = HashSet::new();
    scan_dir_recursive(&raw, &raw, 0, force_iso_dvd, &mut discs, &mut seen);
    if discs.is_empty() {
        return None;
    }

    // 按自然顺序排序（对文件去掉扩展名比较，保证 `片名.ISO` 排在 `片名 DISC2.ISO` 之前）
    discs.sort_by(|a, b| {
        let ka = a
            .root_path
            .with_extension("")
            .to_string_lossy()
            .to_string();
        let kb = b
            .root_path
            .with_extension("")
            .to_string_lossy()
            .to_string();
        natural_sort_key(&ka).cmp(&natural_sort_key(&kb))
    });

    // 若同合集出现重名（如两张盘不同子目录下都叫同一名称），自动追加序号消歧
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for d in &discs {
        *name_counts.entry(d.name.clone()).or_insert(0) += 1;
    }
    let mut name_seen: HashMap<String, usize> = HashMap::new();
    for d in &mut discs {
        if name_counts.get(&d.name).copied().unwrap_or(0) > 1 {
            let idx = name_seen.entry(d.name.clone()).or_insert(0);
            *idx += 1;
            d.name = format!("{} (Disc {idx})", d.name);
            d.short_label = format!("{} #{idx}", d.short_label);
        }
    }

    let collection_name = raw
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Collection")
        .to_string();

    Some(DiscCollection {
        source_path: raw,
        collection_name,
        discs,
    })
}

/// 兼容单盘入口：返回首个识别到的原盘。
pub fn resolve_disc_path(raw: &Path, force_iso_dvd: Option<bool>) -> Option<DiscInfo> {
    resolve_disc_collection(raw, force_iso_dvd).and_then(|mut c| {
        if c.discs.is_empty() {
            None
        } else {
            Some(c.discs.remove(0))
        }
    })
}

pub fn sanitize_filename(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    s = s.trim_matches(|c| c == '.' || c == ' ').to_string();
    if s.is_empty() {
        "Disc".to_string()
    } else {
        s
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_handles_vol_and_circled_numbers() {
        let mut items = vec![
            "Atelier Ryza Vol. 10",
            "Atelier Ryza Vol. 2",
            "Atelier Ryza Vol. 1",
            "PCXE-51083②",
            "PCXE-51083①",
        ];
        items.sort_by(|a, b| natural_sort_key(a).cmp(&natural_sort_key(b)));
        assert_eq!(
            items,
            vec![
                "Atelier Ryza Vol. 1",
                "Atelier Ryza Vol. 2",
                "Atelier Ryza Vol. 10",
                "PCXE-51083①",
                "PCXE-51083②",
            ]
        );
    }

    #[test]
    fn generic_folder_detection_works() {
        assert!(is_generic_disc_folder("BDROM"));
        assert!(is_generic_disc_folder("DVD_VIDEO"));
        assert!(is_generic_disc_folder("DISC1"));
        assert!(!is_generic_disc_folder("FRIEREN_2_1"));
    }

    #[test]
    fn mrl_encoding_handles_special_chars() {
        let p = Path::new(r"D:\BluRay\[BDMV] 姫様“拷問”の時間 & (2023) [100%]\BDMV");
        let mrl = path_to_mrl("bluray", p);
        assert!(mrl.starts_with("bluray:///"));
        assert!(!mrl.contains(' '));
        assert!(!mrl.contains('&'));
        assert!(!mrl.contains('['));
        assert!(!mrl.contains(']'));
        assert!(!mrl.contains('\\'));
    }

    #[test]
    fn semantic_name_uses_parent_for_bdrom() {
        let anchor = PathBuf::from("BluRay").join("[BDMV] Atelier Ryza [Vol.1-6]");
        let root = anchor.join("Atelier Ryza Vol. 1").join("BDROM");
        let (full, short) = build_semantic_disc_name(&root, Some(&anchor));
        assert_eq!(short, "Atelier Ryza Vol. 1");
        assert!(full.contains("Atelier Ryza Vol. 1"));
    }

    #[test]
    fn loop_menu_mpls_with_intro_clip_is_filtered() {
        // 构造「1 段过渡动画 + 252 次循环背景」MPLS，验证循环菜单过滤生效
        let mut buf = vec![0u8; 40];
        buf[0..4].copy_from_slice(b"MPLS");
        buf[8..12].copy_from_slice(&40u32.to_be_bytes()); // pl_off = 40
        // PlayList header: 4B length + 2B reserved + 2B num_pi + 2B num_subpath
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&253u16.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        for idx in 0..253 {
            let clip = if idx == 0 { b"00021" } else { b"00022" };
            let pi_len: u16 = 20;
            buf.extend_from_slice(&pi_len.to_be_bytes());
            buf.extend_from_slice(clip);
            buf.extend_from_slice(b"M2TS");
            buf.extend_from_slice(&[0, 0, 0]);
            buf.extend_from_slice(&45000u32.to_be_bytes());
            buf.extend_from_slice(&(45000u32 * 66).to_be_bytes());
        }
        assert!(parse_mpls_duration_secs(&buf).is_none());
    }

    fn build_test_mobj(cmds: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut buf = vec![0u8; 48];
        buf[0..4].copy_from_slice(b"MOBJ");
        buf.extend_from_slice(&1u16.to_be_bytes()); // num_objs = 1
        buf.extend_from_slice(&0u16.to_be_bytes()); // flags
        buf.extend_from_slice(&(cmds.len() as u16).to_be_bytes());
        for &(op, dst, src) in cmds {
            buf.extend_from_slice(&op.to_be_bytes());
            buf.extend_from_slice(&dst.to_be_bytes());
            buf.extend_from_slice(&src.to_be_bytes());
        }
        buf
    }

    #[test]
    fn region_lock_detects_german_ne_psr20_region_b() {
        let mobj = build_test_mobj(&[
            (0x4840_0300, 0x8000_0014, 2), // ne PSR20, 2 (B)
            (0x2181_0000, 11, 0),          // JumpTitle 11
        ]);
        let info = parse_movie_object_region_lock(&mobj);
        assert_eq!(info.allowed_mask, 2);
        assert!(!info.allows_region("A"));
        assert!(info.allows_region("B"));
        assert_eq!(info.preferred_region(), Some("B"));
    }

    #[test]
    fn region_lock_detects_italian_eq_psr20_dispatch() {
        let mobj = build_test_mobj(&[
            (0x4840_0200, 0x8000_0014, 1), // eq PSR20, 1 (A)
            (0x2181_0000, 2, 0),           // JumpTitle 2 (lockout)
            (0x4840_0200, 0x8000_0014, 2), // eq PSR20, 2 (B)
            (0x2181_0000, 3, 0),           // JumpTitle 3 (main)
            (0x4840_0200, 0x8000_0014, 4), // eq PSR20, 4 (C)
            (0x2181_0000, 2, 0),           // JumpTitle 2 (lockout)
        ]);
        let info = parse_movie_object_region_lock(&mobj);
        assert_eq!(info.allowed_mask, 2);
        assert_eq!(info.preferred_region(), Some("B"));
    }

    #[test]
    fn region_lock_detects_usa_bitmask_and_country_psr19() {
        let mobj = build_test_mobj(&[
            (0x5040_0001, 4075, 3),        // move r4075, 3 (A|B)
            (0x5000_0001, 4078, 0x8000_0014), // move r4078, PSR20
            (0x5000_0009, 4078, 4075),     // and r4078, r4075
            (0x5000_0001, 4076, 0x8000_0013), // move r4076, PSR19
        ]);
        let info = parse_movie_object_region_lock(&mobj);
        assert_eq!(info.allowed_mask, 3);
        assert!(info.allows_region("A"));
        assert!(info.allows_region("B"));
        assert!(!info.allows_region("C"));
        assert!(info.checks_country);
    }

    #[test]
    fn region_lock_detects_sony_disc_properties() {
        let txt = "region.free=0\nregion.Alockout=0\nregion.Blockout=1\nregion.Clockout=0\n";
        let info = parse_disc_properties_region(txt).unwrap();
        assert_eq!(info.allowed_mask, 5); // A | C
        assert!(info.allows_region("A"));
        assert!(!info.allows_region("B"));
        assert!(info.allows_region("C"));
    }
}
