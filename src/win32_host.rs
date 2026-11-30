//! Win32 原生宿主集成：
//! - 内嵌子 HWND 承载 D3D11 libVLC 硬件视频与原生蓝光/DVD 菜单点击
//! - 线程局部 WH_MOUSE Hook：捕获视频区右键、滚轮调音、可选防 `auto_action` 鼠标悬停误触
//! - 线程局部 WH_KEYBOARD Hook：严格校验 Ctrl/Alt/Shift 修饰键，放行系统组合键，转发全量快捷键
//! - Airspace 协调：正交管理 `disc_active` 与 `modal_occluded`，确保 egui 模态层永不被视频遮挡
//! - 原生暗/亮色 TrackPopupMenuEx 与 Win32 回收站删除（SHFileOperationW）

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows_sys::Win32::Foundation::{
    BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC,
    DeleteObject, GetDIBits, GetWindowDC, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HDC,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyState};
use windows_sys::Win32::UI::Shell::{
    SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
    SHFILEOPSTRUCTW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, EnumChildWindows,
    GetClientRect, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsChild, MoveWindow,
    RegisterClassW, SetWindowLongPtrW, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx,
    CS_HREDRAW, CS_VREDRAW, GWL_STYLE, HHOOK, MSG, PM_REMOVE, SW_HIDE, SW_SHOWNA, WH_GETMESSAGE,
    WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NULL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
};

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: u32) -> i32;
}

// 虚拟键码
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12; // Alt
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const VK_SPACE: usize = 0x20;
const VK_LEFT: usize = 0x25;
const VK_UP: usize = 0x26;
const VK_RIGHT: usize = 0x27;
const VK_DOWN: usize = 0x28;
const VK_C: usize = 0x43;
const VK_E: usize = 0x45;
const VK_F: usize = 0x46;
const VK_K: usize = 0x4B;
const VK_M: usize = 0x4D;
const VK_N: usize = 0x4E;
const VK_O: usize = 0x4F;
const VK_P: usize = 0x50;
const VK_S: usize = 0x53;
const VK_V: usize = 0x56;
const VK_X: usize = 0x58;
const VK_F1: usize = 0x70;
const VK_F11: usize = 0x7A;
const VK_F12: usize = 0x7B;
const VK_OEM_4: usize = 0xDB; // [
const VK_OEM_6: usize = 0xDD; // ]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardedKey {
    Snap,
    SnapComposite,
    Pause,
    NextFrame,
    TopMenu,
    PopupMenu,
    SkipIntro,
    ToggleFast,
    ToggleMute,
    ToggleFullscreen,
    ToggleHelp,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Enter,
    SeekBack,
    SeekForward,
    OpenFile,
    OpenFolder,
    PasteOpen,
    CopyLatestShot,
    CommandPalette,
}

static VIDEO_HWND_GLOBAL: AtomicIsize = AtomicIsize::new(0);
static SUPPRESS_VIDEO_HOVER: AtomicBool = AtomicBool::new(false);
static PENDING_WHEEL_STEPS: AtomicI32 = AtomicI32::new(0);
static VIDEO_LEFT_CLICKED: AtomicBool = AtomicBool::new(false);
static PENDING_RIGHT_CLICK: OnceLock<Mutex<Option<(i32, i32)>>> = OnceLock::new();
static PENDING_KEYS: OnceLock<Mutex<VecDeque<ForwardedKey>>> = OnceLock::new();
static WAKE_CB: OnceLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();

fn wake_ui_now() {
    if let Some(lock) = WAKE_CB.get() {
        if let Ok(g) = lock.lock() {
            if let Some(ref f) = *g {
                f();
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[inline]
unsafe fn is_vk_down(vk: i32) -> bool {
    (GetKeyState(vk) as u16 & 0x8000) != 0
}

/// 同步窗口标题栏与原生 Win32 菜单的深/浅色主题。
pub fn apply_window_theme(parent_hwnd: HWND, dark: bool) {
    unsafe {
        let dark_val: i32 = if dark { 1 } else { 0 };
        // DWMWA_USE_IMMERSIVE_DARK_MODE = 20
        let _ = DwmSetWindowAttribute(
            parent_hwnd,
            20,
            &dark_val as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let ux = LoadLibraryW(wide("uxtheme.dll").as_ptr());
        if !ux.is_null() {
            // SetPreferredAppMode: 2 = ForceDark, 3 = ForceLight
            if let Some(f) = GetProcAddress(ux, 135usize as *const u8) {
                let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                let _ = set_mode(if dark { 2 } else { 3 });
            }
            if let Some(f) = GetProcAddress(ux, 136usize as *const u8) {
                let flush: unsafe extern "system" fn() = std::mem::transmute(f);
                flush();
            }
        }
    }
}

/// 将文件安全移入 Windows 回收站，避免误删不可逆。
pub fn move_to_recycle_bin(path: &Path) -> Result<(), String> {
    let mut from: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    from.push(0);
    from.push(0); // 双零结尾

    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!("移入回收站失败 (code={rc})"))
    }
}

unsafe extern "system" fn child_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn getmsg_hook_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode >= 0 && wparam as u32 == PM_REMOVE && lparam != 0 {
        let target = VIDEO_HWND_GLOBAL.load(Ordering::Relaxed) as HWND;
        if !target.is_null() {
            let m = &mut *(lparam as *mut MSG);
            let msg_hwnd = m.hwnd;
            let in_video =
                !msg_hwnd.is_null() && (msg_hwnd == target || IsChild(target, msg_hwnd) != 0);

            if in_video {
                match m.message {
                    WM_RBUTTONDOWN | WM_RBUTTONUP => {
                        if m.message == WM_RBUTTONUP {
                            let lock = PENDING_RIGHT_CLICK.get_or_init(|| Mutex::new(None));
                            if let Ok(mut g) = lock.lock() {
                                *g = Some((m.pt.x, m.pt.y));
                            }
                            wake_ui_now();
                        }
                        m.message = WM_NULL;
                        return CallNextHookEx(std::ptr::null_mut(), ncode, wparam, lparam);
                    }
                    WM_LBUTTONUP => {
                        // 完整放行左键给 VLC / libbluray / BD-J，同时通知 UI 层
                        VIDEO_LEFT_CLICKED.store(true, Ordering::Relaxed);
                        wake_ui_now();
                    }
                    WM_MOUSEWHEEL => {
                        let delta = ((m.wParam >> 16) as u16) as i16;
                        if delta != 0 {
                            let step = if delta > 0 { 1 } else { -1 };
                            PENDING_WHEEL_STEPS.fetch_add(step, Ordering::Relaxed);
                            wake_ui_now();
                        }
                        m.message = WM_NULL;
                        return CallNextHookEx(std::ptr::null_mut(), ncode, wparam, lparam);
                    }
                    WM_MOUSEMOVE if SUPPRESS_VIDEO_HOVER.load(Ordering::Relaxed) => {
                        // 防 auto_action 悬停误触：拦截移入事件，仍允许点击与键盘遥控
                        m.message = WM_NULL;
                        return CallNextHookEx(std::ptr::null_mut(), ncode, wparam, lparam);
                    }
                    WM_KEYDOWN => {
                        let focused = GetFocus();
                        let focus_in_video = !focused.is_null()
                            && (focused == target || IsChild(target, focused) != 0);
                        if focus_in_video || in_video {
                            let alt = is_vk_down(VK_MENU);
                            if !alt {
                                let ctrl = is_vk_down(VK_CONTROL);
                                let shift = is_vk_down(VK_SHIFT);
                                let vk = m.wParam;
                                let mapped = if ctrl {
                                    match vk {
                                        VK_O if shift => Some(ForwardedKey::OpenFolder),
                                        VK_O => Some(ForwardedKey::OpenFile),
                                        VK_V => Some(ForwardedKey::PasteOpen),
                                        VK_C => Some(ForwardedKey::CopyLatestShot),
                                        VK_K => Some(ForwardedKey::CommandPalette),
                                        _ => None,
                                    }
                                } else if shift {
                                    match vk {
                                        VK_LEFT => Some(ForwardedKey::SeekBack),
                                        VK_RIGHT => Some(ForwardedKey::SeekForward),
                                        VK_F12 => Some(ForwardedKey::SnapComposite),
                                        _ => None,
                                    }
                                } else {
                                    match vk {
                                        VK_F12 | VK_S => Some(ForwardedKey::Snap),
                                        VK_SPACE => Some(ForwardedKey::Pause),
                                        VK_E => Some(ForwardedKey::NextFrame),
                                        VK_M => Some(ForwardedKey::TopMenu),
                                        VK_N => Some(ForwardedKey::SkipIntro),
                                        VK_P => Some(ForwardedKey::PopupMenu),
                                        VK_F => Some(ForwardedKey::ToggleFast),
                                        VK_X => Some(ForwardedKey::ToggleMute),
                                        VK_F11 => Some(ForwardedKey::ToggleFullscreen),
                                        VK_F1 => Some(ForwardedKey::ToggleHelp),
                                        VK_ESCAPE => Some(ForwardedKey::Escape),
                                        VK_UP => Some(ForwardedKey::Up),
                                        VK_DOWN => Some(ForwardedKey::Down),
                                        VK_LEFT => Some(ForwardedKey::Left),
                                        VK_RIGHT => Some(ForwardedKey::Right),
                                        VK_RETURN => Some(ForwardedKey::Enter),
                                        VK_OEM_4 => Some(ForwardedKey::SeekBack),
                                        VK_OEM_6 => Some(ForwardedKey::SeekForward),
                                        _ => None,
                                    }
                                };
                                if let Some(k) = mapped {
                                    let lock =
                                        PENDING_KEYS.get_or_init(|| Mutex::new(VecDeque::new()));
                                    if let Ok(mut q) = lock.lock() {
                                        q.push_back(k);
                                    }
                                    wake_ui_now();
                                    m.message = WM_NULL;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), ncode, wparam, lparam)
}

unsafe extern "system" fn collect_child_tids_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let tids = &mut *(lparam as *mut Vec<u32>);
    let mut pid = 0u32;
    let tid = GetWindowThreadProcessId(hwnd, &mut pid);
    if tid != 0 && pid == GetCurrentProcessId() && !tids.contains(&tid) {
        tids.push(tid);
    }
    1
}

pub struct VideoHost {
    pub parent_hwnd: HWND,
    pub video_hwnd: HWND,
    last_rect: (i32, i32, i32, i32),
    disc_active: bool,
    modal_occluded: bool,
    actually_visible: bool,
    /// 同进程各视频窗口线程的 WH_GETMESSAGE 钩子表（自动覆盖主线程与 VLC 后台 vout 渲染子线程）
    thread_hooks: HashMap<u32, HHOOK>,
    last_hook_scan: std::time::Instant,
}

impl VideoHost {
    pub fn create(
        parent_hwnd: HWND,
        dark_theme: bool,
        wake_cb: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        apply_window_theme(parent_hwnd, dark_theme);
        if let Ok(mut g) = WAKE_CB.get_or_init(|| Mutex::new(None)).lock() {
            *g = Some(wake_cb);
        }

        let hinst: HINSTANCE = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class_name = wide("BDMenuSnapVideoHost");

        unsafe {
            let cur_style = GetWindowLongPtrW(parent_hwnd, GWL_STYLE);
            if (cur_style as u32 & WS_CLIPCHILDREN) == 0 {
                SetWindowLongPtrW(parent_hwnd, GWL_STYLE, cur_style | (WS_CLIPCHILDREN as isize));
            }

            let bg = CreateSolidBrush(0x00100D0B as COLORREF);
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(child_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: bg,
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let child = CreateWindowExW(
                0,
                class_name.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_VISIBLE,
                0,
                0,
                10,
                10,
                parent_hwnd,
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if child.is_null() {
                return Err("创建 VLC 视频宿主子窗口失败".to_string());
            }
            ShowWindow(child, SW_HIDE);

            VIDEO_HWND_GLOBAL.store(child as isize, Ordering::SeqCst);
            let tid = GetCurrentThreadId();
            let ghook = SetWindowsHookExW(
                WH_GETMESSAGE,
                Some(getmsg_hook_proc),
                std::ptr::null_mut(),
                tid,
            );
            let mut thread_hooks = HashMap::new();
            if !ghook.is_null() {
                thread_hooks.insert(tid, ghook);
            }

            Ok(Self {
                parent_hwnd,
                video_hwnd: child,
                last_rect: (0, 0, 0, 0),
                disc_active: false,
                modal_occluded: false,
                actually_visible: false,
                thread_hooks,
                last_hook_scan: std::time::Instant::now() - std::time::Duration::from_secs(5),
            })
        }
    }

    pub fn set_suppress_hover(&self, suppress: bool) {
        SUPPRESS_VIDEO_HOVER.store(suppress, Ordering::Relaxed);
    }

    pub fn set_theme(&self, dark: bool) {
        apply_window_theme(self.parent_hwnd, dark);
    }

    fn refresh_visibility(&mut self) {
        let should_show = self.disc_active && !self.modal_occluded;
        if self.actually_visible != should_show {
            self.actually_visible = should_show;
            unsafe {
                ShowWindow(
                    self.video_hwnd,
                    if should_show { SW_SHOWNA } else { SW_HIDE },
                );
            }
        }
    }

    pub fn set_disc_active(&mut self, active: bool) {
        self.disc_active = active;
        self.refresh_visibility();
    }

    /// 当 egui 模态窗（设置、灯箱、命令面板等）打开时，临时隐藏子 HWND，防止 Airspace 遮挡。
    pub fn set_modal_occluded(&mut self, occluded: bool) {
        self.modal_occluded = occluded;
        self.refresh_visibility();
    }

    pub fn client_size(&self) -> (i32, i32) {
        unsafe {
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetClientRect(self.parent_hwnd, &mut rc) != 0 {
                return ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
            }
        }
        (1, 1)
    }

    /// 将 egui 逻辑坐标矩形精确映射为 Win32 屏幕物理像素锚点，用于浮层菜单贴齐按钮弹出。
    pub fn egui_rect_to_anchor(
        &self,
        rect: eframe::egui::Rect,
        screen_rect: eframe::egui::Rect,
        prefer_above: bool,
    ) -> crate::popup_menu::MenuAnchor {
        let (cw, ch) = self.client_size();
        let sx = cw as f32 / screen_rect.width().max(1.0);
        let sy = ch as f32 / screen_rect.height().max(1.0);
        let mut origin = POINT { x: 0, y: 0 };
        unsafe {
            ClientToScreen(self.parent_hwnd, &mut origin);
        }
        let left = origin.x + (rect.min.x * sx).round() as i32;
        let top = origin.y + (rect.min.y * sy).round() as i32;
        let bottom = origin.y + (rect.max.y * sy).round() as i32;
        if prefer_above {
            crate::popup_menu::MenuAnchor::AboveOrBelow { left, top, bottom }
        } else {
            crate::popup_menu::MenuAnchor::BelowOrAbove { left, top, bottom }
        }
    }

    pub fn dpi_scale(&self, screen_rect: eframe::egui::Rect) -> f32 {
        let (cw, _) = self.client_size();
        (cw as f32 / screen_rect.width().max(1.0)).clamp(1.0, 2.5)
    }

    /// 捕获包含 HDMV IGS / BD-J Java / Pop-up 菜单叠加层的所见即所得无损画面：
    /// 经由顶层窗口 DWM PrintWindow(PW_RENDERFULLCONTENT) 裁取视频区并按视频真实宽高比去除窗口黑边。
    pub fn capture_composite_png(
        &self,
        dest: &Path,
        video_size: (u32, u32),
    ) -> Result<(), String> {
        if !self.actually_visible {
            return Err("当前视频画面不可见".to_string());
        }
        unsafe {
            let mut wrc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let mut vrc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(self.parent_hwnd, &mut wrc) == 0
                || GetWindowRect(self.video_hwnd, &mut vrc) == 0
            {
                return Err("获取视频窗口坐标失败".to_string());
            }
            let ww = (wrc.right - wrc.left).max(1);
            let wh = (wrc.bottom - wrc.top).max(1);

            let hdc = GetWindowDC(self.parent_hwnd);
            if hdc.is_null() {
                return Err("获取窗口设备上下文失败".to_string());
            }
            let mdc = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, ww, wh);
            let old = SelectObject(mdc, bmp);
            // PW_RENDERFULLCONTENT = 2：直接从 DWM 合成器捕获 D3D11 + 硬件 SPU/IGS/BD-J 菜单图层
            let ok = PrintWindow(self.parent_hwnd, mdc, 2);

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ww,
                biHeight: -wh,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut bgra = vec![0u8; (ww as usize) * (wh as usize) * 4];
            GetDIBits(
                mdc,
                bmp,
                0,
                wh as u32,
                bgra.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );
            SelectObject(mdc, old);
            DeleteObject(bmp);
            DeleteDC(mdc);
            ReleaseDC(self.parent_hwnd, hdc);

            if ok == 0 {
                return Err("DWM 捕获菜单叠加层失败".to_string());
            }

            // 定位视频子窗口在顶层窗口内的矩形
            let vx0 = (vrc.left - wrc.left).clamp(0, ww - 1);
            let vy0 = (vrc.top - wrc.top).clamp(0, wh - 1);
            let vx1 = (vrc.right - wrc.left).clamp(vx0 + 1, ww);
            let vy1 = (vrc.bottom - wrc.top).clamp(vy0 + 1, wh);
            let mut cx = vx0;
            let mut cy = vy0;
            let mut cw = vx1 - vx0;
            let mut ch = vy1 - vy0;

            // 按视频真实宽高比数学精确裁除容器黑边（letterbox / pillarbox），保留纯净内容帧
            if video_size.0 > 0 && video_size.1 > 0 && cw > 4 && ch > 4 {
                let target_ar = video_size.0 as f64 / video_size.1 as f64;
                let box_ar = cw as f64 / ch as f64;
                if box_ar > target_ar * 1.005 {
                    let fit_w = (ch as f64 * target_ar).round() as i32;
                    let pad = (cw - fit_w) / 2;
                    cx += pad.max(0);
                    cw = fit_w.clamp(1, cw);
                } else if target_ar > box_ar * 1.005 {
                    let fit_h = (cw as f64 / target_ar).round() as i32;
                    let pad = (ch - fit_h) / 2;
                    cy += pad.max(0);
                    ch = fit_h.clamp(1, ch);
                }
            }

            let mut rgba = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
            for row in cy..(cy + ch) {
                let row_base = (row as usize) * (ww as usize) * 4;
                for col in cx..(cx + cw) {
                    let off = row_base + (col as usize) * 4;
                    rgba.push(bgra[off + 2]);
                    rgba.push(bgra[off + 1]);
                    rgba.push(bgra[off]);
                    rgba.push(255);
                }
            }

            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("创建截图目录失败: {e}"))?;
            }
            let img = image::RgbaImage::from_raw(cw as u32, ch as u32, rgba)
                .ok_or_else(|| "构造截图缓冲失败".to_string())?;
            img.save(dest).map_err(|e| format!("保存截图失败: {e}"))?;
            Ok(())
        }
    }

    pub fn sync_rect(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let rect = (x, y, w.max(1), h.max(1));
        if rect != self.last_rect {
            self.last_rect = rect;
            unsafe {
                MoveWindow(self.video_hwnd, rect.0, rect.1, rect.2, rect.3, 1);
            }
        }
    }

    /// 自动检测并挂载 VLC 动态创建的后台 vout 渲染子窗口线程钩子（500ms 节流避免每帧重复 EnumChildWindows）。
    pub fn ensure_child_hooks(&mut self) {
        if !self.disc_active || self.video_hwnd.is_null() {
            return;
        }
        if self.last_hook_scan.elapsed() < std::time::Duration::from_millis(500) {
            return;
        }
        self.last_hook_scan = std::time::Instant::now();
        unsafe {
            let main_tid = GetCurrentThreadId();
            let mut live_tids: Vec<u32> = vec![main_tid];
            EnumChildWindows(
                self.video_hwnd,
                Some(collect_child_tids_proc),
                &mut live_tids as *mut Vec<u32> as LPARAM,
            );
            // 为新出现的同进程 VLC 渲染线程补装 WH_GETMESSAGE 钩子
            for &tid in &live_tids {
                if !self.thread_hooks.contains_key(&tid) {
                    let gh = SetWindowsHookExW(
                        WH_GETMESSAGE,
                        Some(getmsg_hook_proc),
                        std::ptr::null_mut(),
                        tid,
                    );
                    if !gh.is_null() {
                        self.thread_hooks.insert(tid, gh);
                    }
                }
            }
            // 清理已销毁的旧 VLC 渲染线程钩子（始终保留主 UI 线程）
            let stale: Vec<u32> = self
                .thread_hooks
                .keys()
                .copied()
                .filter(|tid| *tid != main_tid && !live_tids.contains(tid))
                .collect();
            for tid in stale {
                if let Some(gh) = self.thread_hooks.remove(&tid) {
                    if !gh.is_null() {
                        UnhookWindowsHookEx(gh);
                    }
                }
            }
        }
    }

    pub fn take_right_click(&self) -> Option<(i32, i32)> {
        let lock = PENDING_RIGHT_CLICK.get_or_init(|| Mutex::new(None));
        lock.lock().ok().and_then(|mut g| g.take())
    }

    pub fn take_video_left_click(&self) -> bool {
        VIDEO_LEFT_CLICKED.swap(false, Ordering::Relaxed)
    }

    pub fn take_wheel_steps(&self) -> i32 {
        PENDING_WHEEL_STEPS.swap(0, Ordering::Relaxed)
    }

    pub fn drain_forwarded_keys(&self) -> Vec<ForwardedKey> {
        let lock = PENDING_KEYS.get_or_init(|| Mutex::new(VecDeque::new()));
        if let Ok(mut q) = lock.lock() {
            q.drain(..).collect()
        } else {
            Vec::new()
        }
    }
}

impl Drop for VideoHost {
    fn drop(&mut self) {
        unsafe {
            for (_, gh) in self.thread_hooks.drain() {
                if !gh.is_null() {
                    UnhookWindowsHookEx(gh);
                }
            }
            VIDEO_HWND_GLOBAL.store(0, Ordering::SeqCst);
            if !self.video_hwnd.is_null() {
                DestroyWindow(self.video_hwnd);
            }
        }
    }
}
