//! 动态 libVLC 绑定 + 独立后台 VlcWorker 线程。
//! - 所有 FFI 调用脱离 UI 线程，确保界面 60fps 零卡顿
//! - 禁用 `--drop-late-frames` / `--skip-frames` 并可调缓冲/解码管线，根治蓝光菜单切页丢帧与按钮先出现
//! - 支持区域码（A/B/C）、菜单语言、引擎热重载、完整状态机与后台历史截图扫描
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

use crate::config::{normalize_path, HdrOutputMode, HwDecodeMode};
use crate::hdr_tonemap::{tonemap_rgba8_inplace, HdrSignalKind, HdrToneMapParams};
#[cfg(feature = "gui")]
use arboard::{Clipboard, ImageData};
use chrono::Local;
use libloading::{Library, Symbol};
use serde::Serialize;
#[cfg(feature = "gui")]
use std::borrow::Cow;
use std::ffi::{CStr, CString};
use std::fs;
use std::os::raw::{c_char, c_float, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const NAV_ACTIVATE: u32 = 0;
pub const NAV_UP: u32 = 1;
pub const NAV_DOWN: u32 = 2;
pub const NAV_LEFT: u32 = 3;
pub const NAV_RIGHT: u32 = 4;
pub const NAV_POPUP: u32 = 5;

#[repr(C)]
struct TrackDescription {
    i_id: c_int,
    psz_name: *mut c_char,
    p_next: *mut TrackDescription,
}

#[repr(C)]
struct TitleDescription {
    i_duration: i64,
    psz_name: *mut c_char,
    i_flags: c_uint,
}

#[repr(C)]
struct ChapterDescription {
    i_time_offset: i64,
    i_duration: i64,
    psz_name: *mut c_char,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum PlayerState {
    #[default]
    Idle,
    Opening,
    Buffering,
    Playing,
    Paused,
    Stopped,
    Ended,
    Error,
}

impl PlayerState {
    fn from_libvlc(v: c_int) -> Self {
        match v {
            0 => Self::Idle,
            1 => Self::Opening,
            2 => Self::Buffering,
            3 => Self::Playing,
            4 => Self::Paused,
            5 => Self::Stopped,
            6 => Self::Ended,
            7 => Self::Error,
            _ => Self::Idle,
        }
    }

    pub fn is_loading(self) -> bool {
        matches!(self, Self::Opening | Self::Buffering)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackItem {
    pub id: i32,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TitleItem {
    pub index: i32,
    pub name: String,
    pub duration_ms: i64,
    pub is_menu: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChapterItem {
    pub index: i32,
    pub name: String,
    pub time_offset_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PlaybackSnapshot {
    pub state: PlayerState,
    pub playing: bool,
    pub video_size: (u32, u32),
    pub time_ms: i64,
    pub length_ms: i64,
    pub position: f32,
    pub rate: f32,
    pub cur_title: i32,
    pub cur_chapter: i32,
    pub cur_audio: i32,
    pub cur_spu: i32,
    pub titles: Vec<TitleItem>,
    pub chapters: Vec<ChapterItem>,
    pub audio_tracks: Vec<TrackItem>,
    pub spu_tracks: Vec<TrackItem>,
}

#[derive(Debug, Clone)]
pub struct EngineOptions {
    pub custom_vlc: Option<String>,
    pub custom_java: Option<String>,
    pub bluray_region: String,
    pub menu_language: String,
    pub hw_decode: HwDecodeMode,
    pub disc_caching_ms: u32,
    pub hdr_output_mode: HdrOutputMode,
    /// 无头服务端模式（WebUI）开启静音虚拟音频输出 `--aout=dummy`，避免 VPS 无声卡告警或本机出声
    pub headless_audio_dummy: bool,
}

pub enum VlcCmd {
    OpenMrl {
        mrl: String,
        volume: i32,
        muted: bool,
    },
    ReloadEngine {
        opts: EngineOptions,
        reopen_mrl: Option<String>,
        volume: i32,
        muted: bool,
    },
    Stop,
    TogglePause,
    SetPosition(f32),
    SetTimeMs(i64),
    SeekDeltaMs(i64),
    SetRate(f32),
    NextFrame,
    Navigate(u32),
    GotoTopMenu,
    SetTitle(i32),
    SetChapter(i32),
    SetAudioTrack(i32),
    SetSpuTrack(i32),
    SetMute(bool),
    SetVolume(i32),
    TakeSnapshot {
        dest: PathBuf,
        copy_clipboard: bool,
        hdr_tonemap: bool,
    },
    Shutdown,
}

pub struct SnapshotResult {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub file_bytes: u64,
    pub thumb_w: u32,
    pub thumb_h: u32,
    pub thumb_rgba: Vec<u8>,
    pub copied_clipboard: bool,
    pub hdr_mapped: bool,
    pub time_label: String,
}

pub struct ExistingShotItem {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub file_bytes: u64,
    pub thumb_w: u32,
    pub thumb_h: u32,
    pub thumb_rgba: Vec<u8>,
    pub time_label: String,
}

pub enum VlcEvent {
    EngineReady {
        vlc_version: String,
        vlc_dir: PathBuf,
        bdj_ready: bool,
    },
    EngineError(String),
    Toast {
        msg: String,
        warn: bool,
        secs: u64,
    },
    SnapshotDone(SnapshotResult),
    ExistingShotsLoaded {
        disc_key: String,
        items: Vec<ExistingShotItem>,
    },
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn project_root() -> PathBuf {
    let ed = normalize_path(&exe_dir());
    for cand in [ed.clone(), ed.join(".."), ed.join("..").join("..")] {
        if cand.join("runtime").is_dir() {
            return normalize_path(&fs::canonicalize(&cand).unwrap_or(cand));
        }
    }
    ed
}

#[cfg(windows)]
pub fn find_vlc_dir(custom: Option<&str>) -> Option<PathBuf> {
    let root = project_root();
    let mut cands = Vec::new();
    if let Some(c) = custom {
        if !c.is_empty() {
            cands.push(PathBuf::from(c));
        }
    }
    cands.push(root.join("runtime").join("vlc"));
    if let Ok(env_v) = std::env::var("VLC_DIR") {
        cands.push(PathBuf::from(env_v));
    }
    cands.push(PathBuf::from(r"C:\Program Files\VideoLAN\VLC"));
    cands.push(PathBuf::from(r"C:\Program Files (x86)\VideoLAN\VLC"));
    cands.into_iter().find(|d| d.join("libvlc.dll").is_file())
}

#[cfg(not(windows))]
pub fn find_vlc_dir(custom: Option<&str>) -> Option<PathBuf> {
    let root = project_root();
    let mut cands = Vec::new();
    if let Some(c) = custom {
        if !c.is_empty() {
            cands.push(PathBuf::from(c));
        }
    }
    if let Ok(env_v) = std::env::var("VLC_DIR") {
        cands.push(PathBuf::from(env_v));
    }
    cands.push(root.join("runtime").join("vlc"));
    for sys in [
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
        "/usr/local/lib",
    ] {
        cands.push(PathBuf::from(sys));
    }
    cands
        .into_iter()
        .find(|d| d.join("libvlc.so.5").is_file() || d.join("libvlc.so").is_file())
}

#[cfg(windows)]
pub fn find_java_home(custom: Option<&str>) -> Option<PathBuf> {
    let root = project_root();
    let mut cands = Vec::new();
    if let Some(c) = custom {
        if !c.is_empty() {
            cands.push(PathBuf::from(c));
        }
    }
    cands.push(root.join("runtime").join("jre8"));
    cands.push(root.join("runtime").join("jre11"));
    if let Ok(jh) = std::env::var("JAVA_HOME") {
        cands.push(PathBuf::from(jh));
    }
    for parent in [
        r"C:\Program Files\Java",
        r"C:\Program Files\Eclipse Adoptium",
        r"C:\Program Files\AdoptOpenJDK",
        r"C:\Program Files\Zulu",
    ] {
        if let Ok(rd) = fs::read_dir(parent) {
            let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
            entries.sort();
            cands.extend(entries);
        }
    }
    for home in cands {
        for rel in [
            Path::new("bin").join("server").join("jvm.dll"),
            Path::new("jre").join("bin").join("server").join("jvm.dll"),
        ] {
            if home.join(&rel).is_file() {
                return Some(home);
            }
        }
    }
    None
}

#[cfg(not(windows))]
pub fn find_java_home(custom: Option<&str>) -> Option<PathBuf> {
    let root = project_root();
    let mut cands = Vec::new();
    if let Some(c) = custom {
        if !c.is_empty() {
            cands.push(PathBuf::from(c));
        }
    }
    cands.push(root.join("runtime").join("jre8"));
    if let Ok(jh) = std::env::var("JAVA_HOME") {
        cands.push(PathBuf::from(jh));
    }
    for fixed in [
        "/usr/lib/jvm/java-8-openjdk-amd64",
        "/usr/lib/jvm/java-8-openjdk-arm64",
        "/usr/lib/jvm/java-1.8.0-openjdk",
        "/usr/lib/jvm/default-java",
    ] {
        cands.push(PathBuf::from(fixed));
    }
    if let Ok(rd) = fs::read_dir("/usr/lib/jvm") {
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
        entries.sort();
        cands.extend(entries);
    }
    for home in cands {
        for rel in [
            "jre/lib/amd64/server/libjvm.so",
            "lib/amd64/server/libjvm.so",
            "jre/lib/aarch64/server/libjvm.so",
            "lib/aarch64/server/libjvm.so",
            "lib/server/libjvm.so",
        ] {
            if home.join(rel).is_file() {
                return Some(home);
            }
        }
    }
    None
}

fn sync_env_var(key: &str, val: &str) {
    std::env::set_var(key, val);
    #[cfg(windows)]
    if let Ok(msvcrt) = unsafe { Library::new("msvcrt.dll") } {
        if let Ok(putenv) =
            unsafe { msvcrt.get::<unsafe extern "C" fn(*const c_char) -> c_int>(b"_putenv\0") }
        {
            if let Ok(cs) = CString::new(format!("{key}={val}")) {
                unsafe {
                    putenv(cs.as_ptr());
                }
            }
        }
    }
}

struct VlcEngine {
    _lib: Library,
    inst: *mut c_void,
    mp: *mut c_void,
    vlc_dir: PathBuf,
    java_home: Option<PathBuf>,
    vlc_version: String,

    fn_release: unsafe extern "C" fn(*mut c_void),
    fn_media_new_location: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    fn_media_release: unsafe extern "C" fn(*mut c_void),
    fn_mp_set_media: unsafe extern "C" fn(*mut c_void, *mut c_void),
    fn_mp_release: unsafe extern "C" fn(*mut c_void),
    #[cfg(windows)]
    fn_mp_set_hwnd: unsafe extern "C" fn(*mut c_void, *mut c_void),
    #[cfg(not(windows))]
    fn_mp_set_xwindow: unsafe extern "C" fn(*mut c_void, u32),
    fn_mp_play: unsafe extern "C" fn(*mut c_void) -> c_int,
    fn_mp_stop: unsafe extern "C" fn(*mut c_void),
    fn_mp_pause: unsafe extern "C" fn(*mut c_void),
    fn_mp_is_playing: unsafe extern "C" fn(*mut c_void) -> c_int,
    fn_mp_get_state: unsafe extern "C" fn(*mut c_void) -> c_int,
    fn_mp_get_time: unsafe extern "C" fn(*mut c_void) -> i64,
    fn_mp_set_time: unsafe extern "C" fn(*mut c_void, i64),
    fn_mp_get_length: unsafe extern "C" fn(*mut c_void) -> i64,
    fn_mp_get_position: unsafe extern "C" fn(*mut c_void) -> c_float,
    fn_mp_set_position: unsafe extern "C" fn(*mut c_void, c_float),
    fn_mp_set_rate: unsafe extern "C" fn(*mut c_void, c_float) -> c_int,
    fn_mp_get_rate: unsafe extern "C" fn(*mut c_void) -> c_float,
    fn_mp_next_frame: unsafe extern "C" fn(*mut c_void),
    fn_mp_navigate: unsafe extern "C" fn(*mut c_void, c_uint),
    fn_mp_get_title: unsafe extern "C" fn(*mut c_void) -> c_int,
    fn_mp_set_title: unsafe extern "C" fn(*mut c_void, c_int),
    fn_mp_get_title_count: unsafe extern "C" fn(*mut c_void) -> c_int,
    fn_mp_get_full_titles:
        unsafe extern "C" fn(*mut c_void, *mut *mut *mut TitleDescription) -> c_int,
    fn_title_desc_release: unsafe extern "C" fn(*mut *mut TitleDescription, c_uint),
    fn_mp_get_chapter: unsafe extern "C" fn(*mut c_void) -> c_int,
    fn_mp_set_chapter: unsafe extern "C" fn(*mut c_void, c_int),
    fn_mp_get_full_chapters:
        unsafe extern "C" fn(*mut c_void, c_int, *mut *mut *mut ChapterDescription) -> c_int,
    fn_chapter_desc_release: unsafe extern "C" fn(*mut *mut ChapterDescription, c_uint),
    fn_audio_get_track: unsafe extern "C" fn(*mut c_void) -> c_int,
    fn_audio_set_track: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    fn_audio_get_track_desc: unsafe extern "C" fn(*mut c_void) -> *mut TrackDescription,
    fn_video_get_spu: unsafe extern "C" fn(*mut c_void) -> c_int,
    fn_video_set_spu: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    fn_video_get_spu_desc: unsafe extern "C" fn(*mut c_void) -> *mut TrackDescription,
    fn_track_desc_release: unsafe extern "C" fn(*mut TrackDescription),
    fn_audio_set_mute: unsafe extern "C" fn(*mut c_void, c_int),
    fn_audio_set_volume: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    fn_video_get_size:
        unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint, *mut c_uint) -> c_int,
    fn_video_take_snapshot:
        unsafe extern "C" fn(*mut c_void, c_uint, *const c_char, c_uint, c_uint) -> c_int,
}

impl VlcEngine {
    fn new(opts: &EngineOptions) -> Result<Self, String> {
        let vlc_dir = find_vlc_dir(opts.custom_vlc.as_deref())
            .ok_or_else(|| "未找到 VLC 运行时（Windows 需 libvlc.dll，Linux 需 libvlc.so.5）".to_string())?;
        let java_home = find_java_home(opts.custom_java.as_deref());

        let plugins = if vlc_dir.join("plugins").is_dir() {
            vlc_dir.join("plugins")
        } else if vlc_dir.join("vlc").join("plugins").is_dir() {
            vlc_dir.join("vlc").join("plugins")
        } else {
            vlc_dir.join("plugins")
        };
        if plugins.is_dir() {
            sync_env_var("VLC_PLUGIN_PATH", &plugins.to_string_lossy());
        }

        // 为 BD-J Java 原盘配置高速本地便携缓存与持久化根目录，消除 Java SecurityManager 权限告警
        let root = project_root();
        let bdj_cache = root.join("runtime").join("bdj_cache");
        let bdj_storage = root.join("runtime").join("bdj_storage");
        let _ = fs::create_dir_all(&bdj_cache);
        let _ = fs::create_dir_all(&bdj_storage);
        sync_env_var("LIBBLURAY_CACHE_ROOT", &bdj_cache.to_string_lossy());
        sync_env_var("LIBBLURAY_PERSISTENT_ROOT", &bdj_storage.to_string_lossy());
        sync_env_var("LIBBLURAY_PERSISTENT_STORAGE", "1");
        // 阻断 BD-J 嵌入式 JVM 外网 BD-Live 探测，同时施加轻量堆、单线程 SerialGC/C1 JIT 与禁用冗余 Java2D GPU 管线约束：
        // - BD-ROM 规范单盘 Java 堆上限仅 32~64MB，128MB 兼顾复杂商业 4K 菜单并消除大内存主机默认 1~2GB 预占；
        // - -Dsun.java2d.d3d=false/-noddraw=true 避免 AWT 偷偷拉起冗余 D3D9 驱动上下文（BD-J 由 libbluray 软绘至内存缓冲）；
        // - UseSerialGC + Min/MaxHeapFreeRatio 会在切盘/空闲时主动将多余堆页归还操作系统。
        if std::env::var("_JAVA_OPTIONS").unwrap_or_default().is_empty() {
            sync_env_var(
                "_JAVA_OPTIONS",
                "-Xms8m -Xmx128m -XX:+UseSerialGC -XX:NewRatio=2 -XX:MaxMetaspaceSize=48m -XX:CompressedClassSpaceSize=32m -XX:ReservedCodeCacheSize=16m -XX:TieredStopAtLevel=1 -XX:CICompilerCount=1 -Xss384k -XX:MinHeapFreeRatio=15 -XX:MaxHeapFreeRatio=35 -Dsun.java2d.d3d=false -Dsun.java2d.noddraw=true -Dsun.java2d.opengl=false -Dhttp.proxyHost=127.0.0.1 -Dhttp.proxyPort=1 -Dhttps.proxyHost=127.0.0.1 -Dhttps.proxyPort=1",
            );
        }

        // 定位 libbluray-j2se-*.jar（兼容便携目录与 Linux /usr/share/java）
        let jar_search_dirs = [
            plugins.join("access"),
            PathBuf::from("/usr/share/java"),
            root.join("runtime").join("bdj"),
        ];
        'jar_loop: for dir in &jar_search_dirs {
            if let Ok(rd) = fs::read_dir(dir) {
                if let Some(jar) = rd.filter_map(|e| e.ok().map(|x| x.path())).find(|p| {
                    p.file_name()
                        .and_then(|s| s.to_str())
                        .map(|s| s.starts_with("libbluray-j2se-") && s.ends_with(".jar"))
                        .unwrap_or(false)
                }) {
                    sync_env_var("LIBBLURAY_CP", &jar.to_string_lossy());
                    break 'jar_loop;
                }
            }
        }

        #[cfg(windows)]
        {
            let mut path_parts = vec![vlc_dir.to_string_lossy().to_string()];
            if let Some(ref jh) = java_home {
                sync_env_var("JAVA_HOME", &jh.to_string_lossy());
                let jbin = jh.join("bin");
                let jsrv = jbin.join("server");
                if jsrv.is_dir() {
                    path_parts.push(jsrv.to_string_lossy().to_string());
                }
                if jbin.is_dir() {
                    path_parts.push(jbin.to_string_lossy().to_string());
                }
            }
            let orig_path = std::env::var("PATH").unwrap_or_default();
            if !orig_path.contains(&path_parts[0]) {
                sync_env_var("PATH", &format!("{};{orig_path}", path_parts.join(";")));
            }
            unsafe {
                let mut wide: Vec<u16> = vlc_dir.to_string_lossy().encode_utf16().collect();
                wide.push(0);
                windows_sys::Win32::System::LibraryLoader::SetDllDirectoryW(wide.as_ptr());
            }
            crate::d3d11_spu_fix::install_for_vlc_dir(&vlc_dir);
        }

        #[cfg(not(windows))]
        if let Some(ref jh) = java_home {
            sync_env_var("JAVA_HOME", &jh.to_string_lossy());
        }

        #[cfg(windows)]
        let lib = {
            let dll_path = vlc_dir.join("libvlc.dll");
            unsafe { Library::new(&dll_path) }.map_err(|e| format!("加载 libvlc.dll 失败: {e}"))?
        };
        #[cfg(not(windows))]
        let lib = {
            let so5 = vlc_dir.join("libvlc.so.5");
            let so = vlc_dir.join("libvlc.so");
            let path = if so5.is_file() { so5 } else { so };
            unsafe { Library::new(&path) }
                .or_else(|_| unsafe { Library::new("libvlc.so.5") })
                .map_err(|e| format!("加载 libvlc.so 失败: {e}"))?
        };

        macro_rules! load_sym {
            ($name:literal, $ty:ty) => {{
                let sym: Symbol<$ty> = unsafe { lib.get($name) }
                    .map_err(|e| format!("缺少符号 {}: {e}", String::from_utf8_lossy($name)))?;
                *sym
            }};
        }

        let fn_get_version: unsafe extern "C" fn() -> *const c_char =
            load_sym!(b"libvlc_get_version\0", unsafe extern "C" fn() -> *const c_char);
        let vlc_version = unsafe {
            let p = fn_get_version();
            if p.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(p).to_string_lossy().to_string()
            }
        };

        let fn_new = load_sym!(
            b"libvlc_new\0",
            unsafe extern "C" fn(c_int, *const *const c_char) -> *mut c_void
        );
        let fn_mp_new = load_sym!(
            b"libvlc_media_player_new\0",
            unsafe extern "C" fn(*mut c_void) -> *mut c_void
        );
        let fn_set_mouse = load_sym!(
            b"libvlc_video_set_mouse_input\0",
            unsafe extern "C" fn(*mut c_void, c_uint)
        );
        let fn_set_key = load_sym!(
            b"libvlc_video_set_key_input\0",
            unsafe extern "C" fn(*mut c_void, c_uint)
        );

        // 针对本地 / NAS 蓝光与 DVD 菜单切页精准同步调优：
        // 严禁 --drop-late-frames / --skip-frames（会导致切页首 I 帧与 Still 静态菜单背景被丢弃，造成按钮先出、背景黑屏或停在旧页）
        let region = match opts.bluray_region.trim().to_ascii_uppercase().as_str() {
            "B" => "B",
            "C" => "C",
            _ => "A",
        };
        let disc_cache = opts.disc_caching_ms.clamp(150, 2000);
        let file_cache = disc_cache.min(400);

        let mut args_str = vec![
            "--no-video-title-show".to_string(),
            "--bluray-menu".to_string(),
            format!("--bluray-region={region}"),
            "--no-osd".to_string(),
            "--no-snapshot-preview".to_string(),
            format!("--file-caching={file_cache}"),
            format!("--disc-caching={disc_cache}"),
            "--no-drop-late-frames".to_string(),
            "--no-skip-frames".to_string(),
            "--no-lua".to_string(),
            "--no-stats".to_string(),
            "--no-audio-time-stretch".to_string(),
            // 限制 FFmpeg 帧并行解码线程上限，防止高核数 CPU 下 4K HEVC 多线程 DPB 帧缓冲暴增
            "--avcodec-threads=3".to_string(),
            "--mouse-hide-timeout=2500".to_string(),
            "--quiet".to_string(),
        ];

        #[cfg(windows)]
        {
            args_str.push(opts.hw_decode.vlc_arg().to_string());
            args_str.push("--vout=direct3d11".to_string());
            args_str.push(opts.hdr_output_mode.vlc_arg().to_string());
        }
        #[cfg(not(windows))]
        {
            args_str.push("--avcodec-hw=none".to_string());
            args_str.push("--vout=xcb_x11".to_string());
        }
        if opts.headless_audio_dummy {
            args_str.push("--aout=dummy".to_string());
        }

        let lang = opts.menu_language.trim();
        if !lang.is_empty() {
            args_str.push(format!("--menu-language={lang}"));
            args_str.push(format!("--sub-language={lang}"));
        }

        let args_c: Vec<CString> = args_str
            .iter()
            .filter_map(|s| CString::new(s.as_str()).ok())
            .collect();
        let ptrs: Vec<*const c_char> = args_c.iter().map(|c| c.as_ptr()).collect();

        let inst = unsafe { fn_new(ptrs.len() as c_int, ptrs.as_ptr()) };
        if inst.is_null() {
            return Err("libvlc_new 初始化失败".to_string());
        }
        let mp = unsafe { fn_mp_new(inst) };
        if mp.is_null() {
            return Err("libvlc_media_player_new 创建失败".to_string());
        }

        unsafe {
            fn_set_mouse(mp, 1);
            fn_set_key(mp, 0);
        }

        Ok(Self {
            inst,
            mp,
            vlc_dir,
            java_home,
            vlc_version,
            fn_release: load_sym!(b"libvlc_release\0", unsafe extern "C" fn(*mut c_void)),
            fn_media_new_location: load_sym!(
                b"libvlc_media_new_location\0",
                unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void
            ),
            fn_media_release: load_sym!(b"libvlc_media_release\0", unsafe extern "C" fn(*mut c_void)),
            fn_mp_set_media: load_sym!(
                b"libvlc_media_player_set_media\0",
                unsafe extern "C" fn(*mut c_void, *mut c_void)
            ),
            fn_mp_release: load_sym!(
                b"libvlc_media_player_release\0",
                unsafe extern "C" fn(*mut c_void)
            ),
            #[cfg(windows)]
            fn_mp_set_hwnd: load_sym!(
                b"libvlc_media_player_set_hwnd\0",
                unsafe extern "C" fn(*mut c_void, *mut c_void)
            ),
            #[cfg(not(windows))]
            fn_mp_set_xwindow: load_sym!(
                b"libvlc_media_player_set_xwindow\0",
                unsafe extern "C" fn(*mut c_void, u32)
            ),
            fn_mp_play: load_sym!(
                b"libvlc_media_player_play\0",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            fn_mp_stop: load_sym!(
                b"libvlc_media_player_stop\0",
                unsafe extern "C" fn(*mut c_void)
            ),
            fn_mp_pause: load_sym!(
                b"libvlc_media_player_pause\0",
                unsafe extern "C" fn(*mut c_void)
            ),
            fn_mp_is_playing: load_sym!(
                b"libvlc_media_player_is_playing\0",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            fn_mp_get_state: load_sym!(
                b"libvlc_media_player_get_state\0",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            fn_mp_get_time: load_sym!(
                b"libvlc_media_player_get_time\0",
                unsafe extern "C" fn(*mut c_void) -> i64
            ),
            fn_mp_set_time: load_sym!(
                b"libvlc_media_player_set_time\0",
                unsafe extern "C" fn(*mut c_void, i64)
            ),
            fn_mp_get_length: load_sym!(
                b"libvlc_media_player_get_length\0",
                unsafe extern "C" fn(*mut c_void) -> i64
            ),
            fn_mp_get_position: load_sym!(
                b"libvlc_media_player_get_position\0",
                unsafe extern "C" fn(*mut c_void) -> c_float
            ),
            fn_mp_set_position: load_sym!(
                b"libvlc_media_player_set_position\0",
                unsafe extern "C" fn(*mut c_void, c_float)
            ),
            fn_mp_set_rate: load_sym!(
                b"libvlc_media_player_set_rate\0",
                unsafe extern "C" fn(*mut c_void, c_float) -> c_int
            ),
            fn_mp_get_rate: load_sym!(
                b"libvlc_media_player_get_rate\0",
                unsafe extern "C" fn(*mut c_void) -> c_float
            ),
            fn_mp_next_frame: load_sym!(
                b"libvlc_media_player_next_frame\0",
                unsafe extern "C" fn(*mut c_void)
            ),
            fn_mp_navigate: load_sym!(
                b"libvlc_media_player_navigate\0",
                unsafe extern "C" fn(*mut c_void, c_uint)
            ),
            fn_mp_get_title: load_sym!(
                b"libvlc_media_player_get_title\0",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            fn_mp_set_title: load_sym!(
                b"libvlc_media_player_set_title\0",
                unsafe extern "C" fn(*mut c_void, c_int)
            ),
            fn_mp_get_title_count: load_sym!(
                b"libvlc_media_player_get_title_count\0",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            fn_mp_get_full_titles: load_sym!(
                b"libvlc_media_player_get_full_title_descriptions\0",
                unsafe extern "C" fn(*mut c_void, *mut *mut *mut TitleDescription) -> c_int
            ),
            fn_title_desc_release: load_sym!(
                b"libvlc_title_descriptions_release\0",
                unsafe extern "C" fn(*mut *mut TitleDescription, c_uint)
            ),
            fn_mp_get_chapter: load_sym!(
                b"libvlc_media_player_get_chapter\0",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            fn_mp_set_chapter: load_sym!(
                b"libvlc_media_player_set_chapter\0",
                unsafe extern "C" fn(*mut c_void, c_int)
            ),
            fn_mp_get_full_chapters: load_sym!(
                b"libvlc_media_player_get_full_chapter_descriptions\0",
                unsafe extern "C" fn(*mut c_void, c_int, *mut *mut *mut ChapterDescription) -> c_int
            ),
            fn_chapter_desc_release: load_sym!(
                b"libvlc_chapter_descriptions_release\0",
                unsafe extern "C" fn(*mut *mut ChapterDescription, c_uint)
            ),
            fn_audio_get_track: load_sym!(
                b"libvlc_audio_get_track\0",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            fn_audio_set_track: load_sym!(
                b"libvlc_audio_set_track\0",
                unsafe extern "C" fn(*mut c_void, c_int) -> c_int
            ),
            fn_audio_get_track_desc: load_sym!(
                b"libvlc_audio_get_track_description\0",
                unsafe extern "C" fn(*mut c_void) -> *mut TrackDescription
            ),
            fn_video_get_spu: load_sym!(
                b"libvlc_video_get_spu\0",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            fn_video_set_spu: load_sym!(
                b"libvlc_video_set_spu\0",
                unsafe extern "C" fn(*mut c_void, c_int) -> c_int
            ),
            fn_video_get_spu_desc: load_sym!(
                b"libvlc_video_get_spu_description\0",
                unsafe extern "C" fn(*mut c_void) -> *mut TrackDescription
            ),
            fn_track_desc_release: load_sym!(
                b"libvlc_track_description_list_release\0",
                unsafe extern "C" fn(*mut TrackDescription)
            ),
            fn_audio_set_mute: load_sym!(
                b"libvlc_audio_set_mute\0",
                unsafe extern "C" fn(*mut c_void, c_int)
            ),
            fn_audio_set_volume: load_sym!(
                b"libvlc_audio_set_volume\0",
                unsafe extern "C" fn(*mut c_void, c_int) -> c_int
            ),
            fn_video_get_size: load_sym!(
                b"libvlc_video_get_size\0",
                unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint, *mut c_uint) -> c_int
            ),
            fn_video_take_snapshot: load_sym!(
                b"libvlc_video_take_snapshot\0",
                unsafe extern "C" fn(*mut c_void, c_uint, *const c_char, c_uint, c_uint) -> c_int
            ),
            _lib: lib,
        })
    }

    fn set_hwnd(&self, hwnd: isize) {
        #[cfg(windows)]
        unsafe {
            (self.fn_mp_set_hwnd)(self.mp, hwnd as *mut c_void);
        }
        #[cfg(not(windows))]
        unsafe {
            (self.fn_mp_set_xwindow)(self.mp, hwnd as u32);
        }
    }

    fn open_mrl(&self, mrl: &str) -> Result<(), String> {
        unsafe { (self.fn_mp_stop)(self.mp) };
        let cs = CString::new(mrl).map_err(|_| "MRL 包含非法字符".to_string())?;
        let media = unsafe { (self.fn_media_new_location)(self.inst, cs.as_ptr()) };
        if media.is_null() {
            return Err(format!("无法创建媒体对象: {mrl}"));
        }
        unsafe {
            (self.fn_mp_set_media)(self.mp, media);
            (self.fn_media_release)(media);
            (self.fn_mp_play)(self.mp);
        }
        Ok(())
    }

    fn read_track_list(&self, head: *mut TrackDescription) -> Vec<TrackItem> {
        let mut out = Vec::new();
        let mut cur = head;
        while !cur.is_null() {
            let t = unsafe { &*cur };
            let name = if t.psz_name.is_null() {
                format!("Track {}", t.i_id)
            } else {
                unsafe { CStr::from_ptr(t.psz_name).to_string_lossy().to_string() }
            };
            out.push(TrackItem { id: t.i_id, name });
            cur = t.p_next;
        }
        if !head.is_null() {
            unsafe { (self.fn_track_desc_release)(head) };
        }
        out
    }

    fn get_titles(&self) -> Vec<TitleItem> {
        let mut out = Vec::new();
        let mut arr: *mut *mut TitleDescription = std::ptr::null_mut();
        let count = unsafe { (self.fn_mp_get_full_titles)(self.mp, &mut arr) };
        if count > 0 && !arr.is_null() {
            for i in 0..count as usize {
                let p = unsafe { *arr.add(i) };
                if !p.is_null() {
                    let td = unsafe { &*p };
                    let name = if td.psz_name.is_null() {
                        format!("Title {i}")
                    } else {
                        unsafe { CStr::from_ptr(td.psz_name).to_string_lossy().to_string() }
                    };
                    out.push(TitleItem {
                        index: i as i32,
                        name,
                        duration_ms: td.i_duration,
                        is_menu: (td.i_flags & 0x01) != 0,
                    });
                }
            }
            unsafe { (self.fn_title_desc_release)(arr, count as c_uint) };
        } else {
            let cnt = unsafe { (self.fn_mp_get_title_count)(self.mp) };
            for i in 0..cnt.max(0) {
                out.push(TitleItem {
                    index: i,
                    name: if i == 0 {
                        "Top Menu".to_string()
                    } else {
                        format!("Title {i}")
                    },
                    duration_ms: 0,
                    is_menu: i == 0,
                });
            }
        }
        out
    }

    fn get_chapters(&self, cur_title: i32) -> Vec<ChapterItem> {
        let mut out = Vec::new();
        let mut arr: *mut *mut ChapterDescription = std::ptr::null_mut();
        let count = unsafe { (self.fn_mp_get_full_chapters)(self.mp, cur_title, &mut arr) };
        if count > 0 && !arr.is_null() {
            for i in 0..count as usize {
                let p = unsafe { *arr.add(i) };
                if !p.is_null() {
                    let cd = unsafe { &*p };
                    let name = if cd.psz_name.is_null() {
                        format!("Chapter {:02}", i + 1)
                    } else {
                        unsafe { CStr::from_ptr(cd.psz_name).to_string_lossy().to_string() }
                    };
                    out.push(ChapterItem {
                        index: i as i32,
                        name,
                        time_offset_ms: cd.i_time_offset,
                    });
                }
            }
            unsafe { (self.fn_chapter_desc_release)(arr, count as c_uint) };
        }
        out
    }

    /// 智能定位 Top Menu / Root Menu 标题索引，而非硬编码 0。
    fn find_top_menu_title(&self, cached_titles: &[TitleItem]) -> i32 {
        let list = if cached_titles.is_empty() {
            self.get_titles()
        } else {
            cached_titles.to_vec()
        };
        if let Some(t) = list.iter().find(|t| {
            t.is_menu && {
                let l = t.name.to_ascii_lowercase();
                l.contains("top") || l.contains("root") || l.contains("title") || l.contains("menu")
            }
        }) {
            return t.index;
        }
        if let Some(t) = list.iter().find(|t| t.is_menu) {
            return t.index;
        }
        0
    }

    fn take_snapshot_file(&self, dest: &Path) -> Result<PathBuf, String> {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建截图目录失败: {e}"))?;
        }
        let tmp = std::env::temp_dir().join(format!(
            "bdms_{}_{}.png",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let cs =
            CString::new(tmp.to_string_lossy().to_string()).map_err(|_| "临时路径非法".to_string())?;
        let rc = unsafe { (self.fn_video_take_snapshot)(self.mp, 0, cs.as_ptr(), 0, 0) };
        if rc != 0 || !tmp.is_file() || fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0) == 0 {
            let _ = fs::remove_file(&tmp);
            return Err("当前尚无有效视频帧，无法截图".to_string());
        }
        if fs::rename(&tmp, dest).is_err() {
            fs::copy(&tmp, dest).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("保存截图失败: {e}")
            })?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(dest.to_path_buf())
    }

    fn poll_snapshot(&self, prev: &mut PlaybackSnapshot, refresh_lists: bool) {
        unsafe {
            prev.state = PlayerState::from_libvlc((self.fn_mp_get_state)(self.mp));
            prev.playing = (self.fn_mp_is_playing)(self.mp) != 0;
            let (mut w, mut h) = (0u32, 0u32);
            if (self.fn_video_get_size)(self.mp, 0, &mut w, &mut h) == 0 && w > 0 && h > 0 {
                prev.video_size = (w, h);
            } else if matches!(prev.state, PlayerState::Idle | PlayerState::Stopped | PlayerState::Error) {
                prev.video_size = (0, 0);
            }
            prev.time_ms = (self.fn_mp_get_time)(self.mp).max(0);
            prev.length_ms = (self.fn_mp_get_length)(self.mp).max(0);
            let raw_pos = (self.fn_mp_get_position)(self.mp);
            prev.position = if raw_pos.is_finite() {
                raw_pos.clamp(0.0, 1.0)
            } else {
                0.0
            };
            prev.rate = (self.fn_mp_get_rate)(self.mp);
            prev.cur_title = (self.fn_mp_get_title)(self.mp);
            prev.cur_chapter = (self.fn_mp_get_chapter)(self.mp);
            prev.cur_audio = (self.fn_audio_get_track)(self.mp);
            prev.cur_spu = (self.fn_video_get_spu)(self.mp);
        }
        if refresh_lists {
            prev.titles = self.get_titles();
            prev.chapters = self.get_chapters(prev.cur_title);
            let a_head = unsafe { (self.fn_audio_get_track_desc)(self.mp) };
            prev.audio_tracks = self.read_track_list(a_head);
            let s_head = unsafe { (self.fn_video_get_spu_desc)(self.mp) };
            prev.spu_tracks = self.read_track_list(s_head);
        }
    }
}

impl Drop for VlcEngine {
    fn drop(&mut self) {
        unsafe {
            if !self.mp.is_null() {
                (self.fn_mp_stop)(self.mp);
                (self.fn_mp_release)(self.mp);
            }
            if !self.inst.is_null() {
                (self.fn_release)(self.inst);
            }
        }
    }
}

/// 异步后台控制器，独占 libVLC 实例与命令队列。
pub struct VlcWorker {
    cmd_tx: Sender<VlcCmd>,
    pub event_rx: Receiver<VlcEvent>,
    evt_tx_for_helpers: Sender<VlcEvent>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
    pub state: Arc<Mutex<PlaybackSnapshot>>,
    handle: Option<JoinHandle<()>>,
}

impl VlcWorker {
    pub fn spawn(
        hwnd: isize,
        opts: EngineOptions,
        wake_ui: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<VlcCmd>();
        let (evt_tx, event_rx) = mpsc::channel::<VlcEvent>();
        let evt_tx_helpers = evt_tx.clone();
        let wake_clone = Arc::clone(&wake_ui);
        let state = Arc::new(Mutex::new(PlaybackSnapshot::default()));
        let state_bg = Arc::clone(&state);

        let handle = std::thread::spawn(move || {
            let mut eng_opt = match VlcEngine::new(&opts) {
                Ok(e) => {
                    if hwnd != 0 {
                        e.set_hwnd(hwnd);
                    }
                    let _ = evt_tx.send(VlcEvent::EngineReady {
                        vlc_version: e.vlc_version.clone(),
                        vlc_dir: e.vlc_dir.clone(),
                        bdj_ready: e.java_home.is_some(),
                    });
                    wake_ui();
                    Some(e)
                }
                Err(err) => {
                    let _ = evt_tx.send(VlcEvent::EngineError(err));
                    wake_ui();
                    None
                }
            };

            let mut local_snap = PlaybackSnapshot::default();
            let mut has_media = false;
            let mut last_poll = Instant::now();
            let mut last_list_poll = Instant::now();
            let mut force_list_refresh = false;

            loop {
                match cmd_rx.recv_timeout(Duration::from_millis(80)) {
                    Ok(cmd) => {
                        let mut shutdown = false;
                        let mut batch = vec![cmd];
                        while let Ok(more) = cmd_rx.try_recv() {
                            batch.push(more);
                        }
                        for c in batch {
                            match c {
                                VlcCmd::Shutdown => {
                                    shutdown = true;
                                    break;
                                }
                                VlcCmd::ReloadEngine {
                                    opts: new_opts,
                                    reopen_mrl,
                                    volume,
                                    muted,
                                } => {
                                    // 先释放旧实例再重建，避免句柄冲突
                                    crate::d3d11_spu_fix::reset_hdr_signal();
                                    eng_opt = None;
                                    local_snap = PlaybackSnapshot::default();
                                    has_media = false;
                                    if let Ok(mut g) = state_bg.lock() {
                                        *g = local_snap.clone();
                                    }
                                    match VlcEngine::new(&new_opts) {
                                        Ok(e) => {
                                            if hwnd != 0 {
                                                e.set_hwnd(hwnd);
                                            }
                                            let _ = evt_tx.send(VlcEvent::EngineReady {
                                                vlc_version: e.vlc_version.clone(),
                                                vlc_dir: e.vlc_dir.clone(),
                                                bdj_ready: e.java_home.is_some(),
                                            });
                                            if let Some(mrl) = reopen_mrl {
                                                if e.open_mrl(&mrl).is_ok() {
                                                    unsafe {
                                                        (e.fn_audio_set_volume)(
                                                            e.mp,
                                                            volume.clamp(0, 100),
                                                        );
                                                        (e.fn_audio_set_mute)(
                                                            e.mp,
                                                            if muted { 1 } else { 0 },
                                                        );
                                                    }
                                                    has_media = true;
                                                    force_list_refresh = true;
                                                }
                                            }
                                            eng_opt = Some(e);
                                            let _ = evt_tx.send(VlcEvent::Toast {
                                                msg: "已应用新配置并重启播放引擎".into(),
                                                warn: false,
                                                secs: 3,
                                            });
                                        }
                                        Err(err) => {
                                            let _ = evt_tx.send(VlcEvent::EngineError(err));
                                        }
                                    }
                                    wake_ui();
                                }
                                other => {
                                    let Some(ref eng) = eng_opt else { continue };
                                    match other {
                                        VlcCmd::OpenMrl { mrl, volume, muted } => {
                                            crate::d3d11_spu_fix::reset_hdr_signal();
                                            local_snap = PlaybackSnapshot {
                                                state: PlayerState::Opening,
                                                rate: 1.0,
                                                ..Default::default()
                                            };
                                            if let Ok(mut g) = state_bg.lock() {
                                                *g = local_snap.clone();
                                            }
                                            match eng.open_mrl(&mrl) {
                                                Ok(()) => {
                                                    unsafe {
                                                        (eng.fn_audio_set_volume)(
                                                            eng.mp,
                                                            volume.clamp(0, 100),
                                                        );
                                                        (eng.fn_audio_set_mute)(
                                                            eng.mp,
                                                            if muted { 1 } else { 0 },
                                                        );
                                                    }
                                                    has_media = true;
                                                    force_list_refresh = true;
                                                }
                                                Err(e) => {
                                                    local_snap.state = PlayerState::Error;
                                                    let _ = evt_tx.send(VlcEvent::Toast {
                                                        msg: format!("打开失败: {e}"),
                                                        warn: true,
                                                        secs: 4,
                                                    });
                                                }
                                            }
                                            wake_ui();
                                        }
                                        VlcCmd::Stop => {
                                            unsafe {
                                                (eng.fn_mp_stop)(eng.mp);
                                                // 显式解除 media 绑定，立即释放 libbluray / demuxer / 帧缓冲占用
                                                (eng.fn_mp_set_media)(eng.mp, std::ptr::null_mut());
                                            }
                                            crate::d3d11_spu_fix::reset_hdr_signal();
                                            trim_process_memory();
                                            has_media = false;
                                            local_snap = PlaybackSnapshot::default();
                                            if let Ok(mut g) = state_bg.lock() {
                                                *g = local_snap.clone();
                                            }
                                            wake_ui();
                                        }
                                        VlcCmd::TogglePause => {
                                            unsafe { (eng.fn_mp_pause)(eng.mp) };
                                            wake_ui();
                                        }
                                        VlcCmd::SetPosition(p) => {
                                            unsafe {
                                                (eng.fn_mp_set_position)(eng.mp, p.clamp(0.0, 1.0))
                                            };
                                        }
                                        VlcCmd::SetTimeMs(ms) => {
                                            unsafe { (eng.fn_mp_set_time)(eng.mp, ms.max(0)) };
                                        }
                                        VlcCmd::SeekDeltaMs(delta) => unsafe {
                                            let cur = (eng.fn_mp_get_time)(eng.mp);
                                            (eng.fn_mp_set_time)(eng.mp, (cur + delta).max(0));
                                        },
                                        VlcCmd::SetRate(r) => {
                                            unsafe { (eng.fn_mp_set_rate)(eng.mp, r) };
                                            wake_ui();
                                        }
                                        VlcCmd::NextFrame => {
                                            unsafe { (eng.fn_mp_next_frame)(eng.mp) };
                                        }
                                        VlcCmd::Navigate(mode) => {
                                            unsafe { (eng.fn_mp_navigate)(eng.mp, mode) };
                                        }
                                        VlcCmd::GotoTopMenu => {
                                            let target = eng.find_top_menu_title(&local_snap.titles);
                                            unsafe { (eng.fn_mp_set_title)(eng.mp, target) };
                                            force_list_refresh = true;
                                        }
                                        VlcCmd::SetTitle(t) => {
                                            unsafe { (eng.fn_mp_set_title)(eng.mp, t) };
                                            force_list_refresh = true;
                                        }
                                        VlcCmd::SetChapter(ch) => {
                                            unsafe { (eng.fn_mp_set_chapter)(eng.mp, ch) };
                                        }
                                        VlcCmd::SetAudioTrack(id) => {
                                            unsafe { (eng.fn_audio_set_track)(eng.mp, id) };
                                            force_list_refresh = true;
                                        }
                                        VlcCmd::SetSpuTrack(id) => {
                                            unsafe { (eng.fn_video_set_spu)(eng.mp, id) };
                                            force_list_refresh = true;
                                        }
                                        VlcCmd::SetMute(m) => {
                                            unsafe {
                                                (eng.fn_audio_set_mute)(
                                                    eng.mp,
                                                    if m { 1 } else { 0 },
                                                )
                                            };
                                        }
                                        VlcCmd::SetVolume(v) => {
                                            unsafe {
                                                (eng.fn_audio_set_volume)(eng.mp, v.clamp(0, 100))
                                            };
                                        }
                                        VlcCmd::TakeSnapshot {
                                            dest,
                                            copy_clipboard,
                                            hdr_tonemap,
                                        } => {
                                            let hdr_job = if hdr_tonemap {
                                                let kind = crate::d3d11_spu_fix::current_hdr_kind();
                                                let params =
                                                    crate::d3d11_spu_fix::get_hdr_tonemap_params();
                                                if kind.is_hdr()
                                                    && params.algo
                                                        != crate::config::HdrToneMapAlgo::Off
                                                {
                                                    Some((kind, params))
                                                } else {
                                                    None
                                                }
                                            } else {
                                                None
                                            };
                                            match eng.take_snapshot_file(&dest) {
                                                Ok(saved) => {
                                                    let evt_clone = evt_tx.clone();
                                                    let wake_c = Arc::clone(&wake_ui);
                                                    std::thread::spawn(move || {
                                                        process_snapshot_async(
                                                            saved,
                                                            copy_clipboard,
                                                            hdr_job,
                                                            evt_clone,
                                                            wake_c,
                                                        );
                                                    });
                                                }
                                                Err(e) => {
                                                    let _ = evt_tx.send(VlcEvent::Toast {
                                                        msg: e,
                                                        warn: true,
                                                        secs: 3,
                                                    });
                                                    wake_ui();
                                                }
                                            }
                                        }
                                        VlcCmd::Shutdown | VlcCmd::ReloadEngine { .. } => {}
                                    }
                                }
                            }
                        }
                        if shutdown {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }

                if let Some(ref eng) = eng_opt {
                    if has_media
                        && (last_poll.elapsed() >= Duration::from_millis(220) || force_list_refresh)
                    {
                        let do_lists = force_list_refresh
                            || last_list_poll.elapsed() >= Duration::from_millis(1200);
                        eng.poll_snapshot(&mut local_snap, do_lists);
                        last_poll = Instant::now();
                        if do_lists {
                            last_list_poll = Instant::now();
                            force_list_refresh = false;
                        }
                        if let Ok(mut g) = state_bg.lock() {
                            *g = local_snap.clone();
                        }
                    }
                }
            }
        });

        Self {
            cmd_tx,
            event_rx,
            evt_tx_for_helpers: evt_tx_helpers,
            wake_ui: wake_clone,
            state,
            handle: Some(handle),
        }
    }

    pub fn send(&self, cmd: VlcCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn submit_external_snapshot(&self, path: PathBuf, copy_clipboard: bool) {
        let evt_clone = self.evt_tx_for_helpers.clone();
        let wake_c = Arc::clone(&self.wake_ui);
        std::thread::spawn(move || {
            process_snapshot_async(path, copy_clipboard, None, evt_clone, wake_c);
        });
    }

    /// 直接接收内存 RGBA8 原分辨率帧，后台一步完成无损 PNG 落盘、剪贴板写入与缩略图生成（免二次 PNG 解码）。
    pub fn submit_external_rgba_snapshot(
        &self,
        path: PathBuf,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        hdr_mapped: bool,
        copy_clipboard: bool,
    ) {
        let evt_clone = self.evt_tx_for_helpers.clone();
        let wake_c = Arc::clone(&self.wake_ui);
        std::thread::spawn(move || {
            let time_label = Local::now().format("%H:%M:%S").to_string();
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let Some(img) = image::RgbaImage::from_raw(width, height, rgba) else {
                let _ = evt_clone.send(VlcEvent::Toast {
                    msg: "构造原生分辨率截图缓冲失败".into(),
                    warn: true,
                    secs: 3,
                });
                wake_c();
                return;
            };
            let tmp_dest = path.with_extension("png.tmp");
            if let Err(e) = img.save_with_format(&tmp_dest, image::ImageFormat::Png) {
                let _ = fs::remove_file(&tmp_dest);
                let _ = evt_clone.send(VlcEvent::Toast {
                    msg: format!("保存截图失败: {e}"),
                    warn: true,
                    secs: 3,
                });
                wake_c();
                return;
            }
            if fs::rename(&tmp_dest, &path).is_err() {
                if let Err(e) = fs::copy(&tmp_dest, &path) {
                    let _ = fs::remove_file(&tmp_dest);
                    let _ = evt_clone.send(VlcEvent::Toast {
                        msg: format!("落盘截图失败: {e}"),
                        warn: true,
                        secs: 3,
                    });
                    wake_c();
                    return;
                }
                let _ = fs::remove_file(&tmp_dest);
            }
            let file_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

            #[allow(unused_mut)]
            let mut copied = false;
            #[cfg(feature = "gui")]
            if copy_clipboard {
                if let Ok(mut cb) = Clipboard::new() {
                    if cb
                        .set_image(ImageData {
                            width: width as usize,
                            height: height as usize,
                            bytes: Cow::Borrowed(img.as_raw()),
                        })
                        .is_ok()
                    {
                        copied = true;
                    }
                }
            }
            #[cfg(not(feature = "gui"))]
            let _ = copy_clipboard;

            let thumb = image::imageops::thumbnail(&img, 320, 180);
            let (thumb_w, thumb_h) = thumb.dimensions();
            drop(img);
            trim_process_memory();
            let _ = evt_clone.send(VlcEvent::SnapshotDone(SnapshotResult {
                path,
                width,
                height,
                file_bytes,
                thumb_w,
                thumb_h,
                thumb_rgba: thumb.into_raw(),
                copied_clipboard: copied,
                hdr_mapped,
                time_label,
            }));
            wake_c();
        });
    }

    /// 异步加载某原盘目录下已有的历史 PNG 截图缩略图（最多 24 张，按修改时间倒序）。
    pub fn load_existing_shots(&self, disc_key: String, dir: PathBuf) {
        let tx = self.evt_tx_for_helpers.clone();
        let wake = Arc::clone(&self.wake_ui);
        std::thread::spawn(move || {
            let Ok(rd) = fs::read_dir(&dir) else { return };
            let mut files: Vec<(PathBuf, std::time::SystemTime, u64)> = rd
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    let is_png = p
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.eq_ignore_ascii_case("png"))
                        .unwrap_or(false);
                    if !is_png {
                        return None;
                    }
                    let meta = e.metadata().ok()?;
                    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    Some((p, mtime, meta.len()))
                })
                .collect();
            files.sort_by(|a, b| b.1.cmp(&a.1));
            files.truncate(24);

            let mut items = Vec::with_capacity(files.len());
            for (path, mtime, file_bytes) in files {
                let Ok(dyn_img) = image::open(&path) else {
                    continue;
                };
                let width = dyn_img.width();
                let height = dyn_img.height();
                let thumb = dyn_img.thumbnail(320, 180).to_rgba8();
                let (thumb_w, thumb_h) = thumb.dimensions();
                let dt: chrono::DateTime<Local> = mtime.into();
                items.push(ExistingShotItem {
                    path,
                    width,
                    height,
                    file_bytes,
                    thumb_w,
                    thumb_h,
                    thumb_rgba: thumb.into_raw(),
                    time_label: dt.format("%m-%d %H:%M").to_string(),
                });
            }
            if !items.is_empty() {
                let _ = tx.send(VlcEvent::ExistingShotsLoaded { disc_key, items });
                wake();
            }
        });
    }
}

impl Drop for VlcWorker {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(VlcCmd::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// 跨平台主动归还进程已释放的空闲堆页给操作系统（用于卸载原盘、4K 截图落盘后或 WebUI 空闲休眠）。
pub fn trim_process_memory() {
    #[cfg(target_env = "gnu")]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::os::raw::c_int;
        }
        unsafe {
            let _ = malloc_trim(0);
        }
    }
    #[cfg(windows)]
    {
        // 温和修剪未使用的物理工作集页（不破坏活跃缓冲，可显著降低空闲驻留内存）
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn SetProcessWorkingSetSize(
                h_process: *mut std::ffi::c_void,
                min_size: usize,
                max_size: usize,
            ) -> i32;
        }
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }
}

/// 异步单次 PNG 解码：按需执行原生 HDR→SDR 同源色调映射 + 写剪贴板 + 生成高清 320×180 缩略图。
fn process_snapshot_async(
    path: PathBuf,
    copy_clipboard: bool,
    hdr_job: Option<(HdrSignalKind, HdrToneMapParams)>,
    evt_tx: Sender<VlcEvent>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
) {
    let time_label = Local::now().format("%H:%M:%S").to_string();
    let Ok(dyn_img) = image::open(&path) else {
        let _ = evt_tx.send(VlcEvent::Toast {
            msg: "截图已保存（读取预览失败）".into(),
            warn: false,
            secs: 2,
        });
        wake_ui();
        return;
    };

    let mut rgba = dyn_img.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut hdr_mapped = false;

    if let Some((kind, params)) = hdr_job {
        tonemap_rgba8_inplace(rgba.as_mut(), width, kind, params);
        // 覆写保存已映射的清晰 SDR 无损 PNG
        if rgba.save(&path).is_ok() {
            hdr_mapped = true;
        }
    }

    let file_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

    #[allow(unused_mut)]
    let mut copied = false;
    #[cfg(feature = "gui")]
    if copy_clipboard {
        if let Ok(mut cb) = Clipboard::new() {
            if cb
                .set_image(ImageData {
                    width: width as usize,
                    height: height as usize,
                    bytes: Cow::Borrowed(rgba.as_raw()),
                })
                .is_ok()
            {
                copied = true;
            }
        }
    }
    #[cfg(not(feature = "gui"))]
    let _ = copy_clipboard;

    let thumb = image::imageops::thumbnail(&rgba, 320, 180);
    let (thumb_w, thumb_h) = thumb.dimensions();
    drop(rgba);
    trim_process_memory();

    let _ = evt_tx.send(VlcEvent::SnapshotDone(SnapshotResult {
        path,
        width,
        height,
        file_bytes,
        thumb_w,
        thumb_h,
        thumb_rgba: thumb.into_raw(),
        copied_clipboard: copied,
        hdr_mapped,
        time_label,
    }));
    wake_ui();
}
