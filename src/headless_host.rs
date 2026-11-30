//! 跨平台无头视频宿主（WebUI / Linux VPS / Docker 专用）：
//! - **Linux**：自动检测或拉起受托管 `Xvfb` 虚拟显示，通过 `libloading` 动态加载 `libX11.so.6`
//!   与 `libXtst.so.6`（零编译期 X11 头文件依赖），创建托管 `Window` 绑定 `libvlc_media_player_set_xwindow`，
//!   使用 `XGetImage` 抓取含 BD-J / HDMV / DVD 叠加层的合成帧，并透传真实 X11 鼠标悬停与点击事件。
//! - **Windows**：后台独立消息泵线程创建离屏 `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` 托管窗，
//!   使用 `PrintWindow(..., PW_RENDERFULLCONTENT)` 捕获 D3D11 合成画面（天然继承 GPU 实时 HDR→SDR
//!   与 4K 菜单层映射及零切割线修复），并向 `VLC video output` 子窗口透传鼠标移动与点击。

/// 捕获到的一帧 RGBA8 图像。
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct HeadlessHost {
    #[cfg(windows)]
    inner: win_imp::WinHeadless,
    #[cfg(not(windows))]
    inner: x11_imp::X11Headless,
}

impl HeadlessHost {
    pub fn create(width: u32, height: u32) -> Result<Self, String> {
        let w = width.clamp(640, 3840);
        let h = height.clamp(360, 2160);
        #[cfg(windows)]
        let inner = win_imp::WinHeadless::create(w, h)?;
        #[cfg(not(windows))]
        let inner = x11_imp::X11Headless::create(w, h)?;
        Ok(Self { inner })
    }

    /// 供 `VlcWorker::spawn` 绑定的平台窗口句柄（Windows 为 `HWND`，Linux 为 X11 `Window` ID）。
    pub fn window_handle(&self) -> isize {
        self.inner.window_handle()
    }

    /// 抓取当前宿主窗口内完整合成画面并写入调用方复用的 RGBA8 缓冲（零每帧大块堆分配）。
    pub fn capture_rgba_into(&self, dst: &mut Vec<u8>) -> Option<(u32, u32)> {
        self.inner.capture_rgba_into(dst)
    }

    /// 休眠或卸载原盘时释放预览抓帧持有的临时平台位图资源。
    pub fn release_preview_cache(&self) {
        self.inner.release_preview_cache();
    }

    /// 按片源原始分辨率抓取完整合成无损画面（含视频与全部菜单/字幕图层）：
    /// - Windows：直通 D3D11 GPU 离屏按原始分辨率渲染回读（不改动窗口、含 4K HDR10 与 SPU 映射）；
    /// - Linux：在 4K Xvfb 虚拟根屏内临时将 X11 宿主窗切换至片源原始分辨率抓图后瞬时恢复轻量预览尺寸。
    pub fn capture_native_rgba(&self, video_size: (u32, u32)) -> Option<CapturedFrame> {
        self.inner.capture_native_rgba(video_size)
    }

    /// 按归一化 `[0, 1]` 坐标透传鼠标悬停事件。
    pub fn send_mouse_move(&self, norm_x: f32, norm_y: f32) {
        self.inner
            .send_mouse_move(norm_x.clamp(0.0, 1.0), norm_y.clamp(0.0, 1.0));
    }

    /// 按归一化 `[0, 1]` 坐标透传鼠标左键点击事件。
    pub fn send_mouse_click(&self, norm_x: f32, norm_y: f32) {
        self.inner
            .send_mouse_click(norm_x.clamp(0.0, 1.0), norm_y.clamp(0.0, 1.0));
    }
}

// ============================================================================
// Windows 实现：离屏 Win32 宿主窗 + PrintWindow(PW_RENDERFULLCONTENT)
// ============================================================================
#[cfg(windows)]
mod win_imp {
    use super::CapturedFrame;
    use std::ffi::c_void;
    use std::sync::{mpsc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
        SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::Graphics::Gdi::{GetWindowDC, ReleaseDC};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumChildWindows,
        GetClassNameW, GetClientRect, GetMessageW, GetWindowRect, PostMessageW, PostQuitMessage,
        RegisterClassW, ShowWindow, TranslateMessage, MSG, SW_SHOWNOACTIVATE, WM_CLOSE,
        WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WNDCLASSW, WS_CLIPCHILDREN,
        WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    #[link(name = "user32")]
    extern "system" {
        fn PrintWindow(hwnd: HWND, hdc_blt: *mut c_void, n_flags: u32) -> i32;
    }

    const PW_RENDERFULLCONTENT: u32 = 2;
    const MK_LBUTTON: usize = 0x0001;

    /// 复用的 GDI 内存位图缓冲，避免 WebUI 预览每秒十余次创建/销毁内核 HBITMAP。
    struct GdiScratch {
        hdc_m: isize,
        hbmp: isize,
        old_obj: isize,
        w: u32,
        h: u32,
    }

    impl GdiScratch {
        const fn empty() -> Self {
            Self {
                hdc_m: 0,
                hbmp: 0,
                old_obj: 0,
                w: 0,
                h: 0,
            }
        }

        unsafe fn clear(&mut self) {
            if self.hdc_m != 0 {
                if self.old_obj != 0 {
                    SelectObject(self.hdc_m as *mut c_void, self.old_obj as *mut c_void);
                    self.old_obj = 0;
                }
                if self.hbmp != 0 {
                    DeleteObject(self.hbmp as *mut c_void);
                    self.hbmp = 0;
                }
                DeleteDC(self.hdc_m as *mut c_void);
                self.hdc_m = 0;
            }
            self.w = 0;
            self.h = 0;
        }
    }

    impl Drop for GdiScratch {
        fn drop(&mut self) {
            unsafe {
                self.clear();
            }
        }
    }

    pub struct WinHeadless {
        hwnd: isize,
        thread: Option<JoinHandle<()>>,
        gdi: Mutex<GdiScratch>,
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    impl WinHeadless {
        pub fn create(width: u32, height: u32) -> Result<Self, String> {
            let (tx, rx) = mpsc::channel::<Result<isize, String>>();
            let thread = thread::spawn(move || unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());
                let cls_name: Vec<u16> = "BDMenuSnapHeadlessHost\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: cls_name.as_ptr(),
                };
                RegisterClassW(&wc);

                // 置于屏幕外但保持 WS_VISIBLE，确保 D3D11 SwapChain 正常合成且不打扰用户桌面
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    cls_name.as_ptr(),
                    cls_name.as_ptr(),
                    WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                    -32000,
                    -32000,
                    width as i32,
                    height as i32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinst,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    let _ = tx.send(Err("创建离屏 Win32 视频宿主窗口失败".to_string()));
                    return;
                }
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = tx.send(Ok(hwnd as isize));

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            });

            let hwnd = rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| "离屏 Win32 宿主窗口启动超时".to_string())??;
            Ok(Self {
                hwnd,
                thread: Some(thread),
                gdi: Mutex::new(GdiScratch::empty()),
            })
        }

        pub fn window_handle(&self) -> isize {
            self.hwnd
        }

        fn find_vlc_child(&self) -> HWND {
            struct Search {
                best: HWND,
                best_score: i64,
            }
            unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
                let s = &mut *(lparam as *mut Search);
                let mut cls = [0u16; 128];
                let n = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
                let name = if n > 0 {
                    String::from_utf16_lossy(&cls[..n as usize])
                } else {
                    String::new()
                };
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let area = ((rc.right - rc.left).max(0) as i64)
                    * ((rc.bottom - rc.top).max(0) as i64);
                let score = if name.contains("VLC video output") {
                    10_000_000_000 + area
                } else {
                    area
                };
                if area > 100 && score > s.best_score {
                    s.best_score = score;
                    s.best = hwnd;
                }
                1
            }
            let parent = self.hwnd as HWND;
            let mut search = Search {
                best: parent,
                best_score: 0,
            };
            unsafe {
                EnumChildWindows(parent, Some(cb), &mut search as *mut Search as LPARAM);
            }
            search.best
        }

        pub fn release_preview_cache(&self) {
            if let Ok(mut g) = self.gdi.lock() {
                unsafe {
                    g.clear();
                }
            }
        }

        pub fn capture_rgba_into(&self, dst: &mut Vec<u8>) -> Option<(u32, u32)> {
            let target = self.find_vlc_child();
            if target.is_null() {
                return None;
            }
            unsafe {
                let mut rc: RECT = std::mem::zeroed();
                if GetWindowRect(target, &mut rc) == 0 {
                    return None;
                }
                let w = (rc.right - rc.left).max(0) as u32;
                let h = (rc.bottom - rc.top).max(0) as u32;
                if w < 16 || h < 16 || w > 4096 || h > 2160 {
                    return None;
                }
                let hdc_w = GetWindowDC(target);
                if hdc_w.is_null() {
                    return None;
                }
                let mut g = match self.gdi.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        ReleaseDC(target, hdc_w);
                        return None;
                    }
                };
                if g.hdc_m == 0 || g.hbmp == 0 || g.w != w || g.h != h {
                    g.clear();
                    let hdc_m = CreateCompatibleDC(hdc_w);
                    if hdc_m.is_null() {
                        ReleaseDC(target, hdc_w);
                        return None;
                    }
                    let hbmp = CreateCompatibleBitmap(hdc_w, w as i32, h as i32);
                    if hbmp.is_null() {
                        DeleteDC(hdc_m);
                        ReleaseDC(target, hdc_w);
                        return None;
                    }
                    let old = SelectObject(hdc_m, hbmp);
                    g.hdc_m = hdc_m as isize;
                    g.hbmp = hbmp as isize;
                    g.old_obj = old as isize;
                    g.w = w;
                    g.h = h;
                }

                let ok = PrintWindow(target, g.hdc_m as *mut c_void, PW_RENDERFULLCONTENT) != 0;

                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                };
                let need = (w as usize) * (h as usize) * 4;
                dst.resize(need, 0);
                let lines = if ok {
                    GetDIBits(
                        g.hdc_m as *mut c_void,
                        g.hbmp as *mut c_void,
                        0,
                        h,
                        dst.as_mut_ptr() as *mut c_void,
                        &mut bmi,
                        DIB_RGB_COLORS,
                    )
                } else {
                    0
                };
                ReleaseDC(target, hdc_w);

                if lines <= 0 {
                    return None;
                }
                // BGRA -> RGBA（不透明 Alpha）
                for px in dst.chunks_exact_mut(4) {
                    px.swap(0, 2);
                    px[3] = 255;
                }
                Some((w, h))
            }
        }

        pub fn capture_rgba(&self) -> Option<CapturedFrame> {
            let mut rgba = Vec::new();
            let (width, height) = self.capture_rgba_into(&mut rgba)?;
            Some(CapturedFrame {
                width,
                height,
                rgba,
            })
        }

        pub fn capture_native_rgba(&self, video_size: (u32, u32)) -> Option<CapturedFrame> {
            if let Ok(frame) = crate::d3d11_spu_fix::capture_d3d11_native_rgba(
                video_size,
                Duration::from_millis(900),
            ) {
                return Some(CapturedFrame {
                    width: frame.width,
                    height: frame.height,
                    rgba: frame.rgba,
                });
            }
            self.capture_rgba()
        }

        fn map_client_xy(&self, target: HWND, nx: f32, ny: f32) -> (i32, i32) {
            unsafe {
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(target, &mut rc);
                let w = (rc.right - rc.left).max(1) as f32;
                let h = (rc.bottom - rc.top).max(1) as f32;
                ((nx * w).round() as i32, (ny * h).round() as i32)
            }
        }

        pub fn send_mouse_move(&self, nx: f32, ny: f32) {
            let target = self.find_vlc_child();
            if target.is_null() {
                return;
            }
            let (x, y) = self.map_client_xy(target, nx, ny);
            let lparam = ((y as isize) << 16) | ((x as isize) & 0xFFFF);
            unsafe {
                PostMessageW(target, WM_MOUSEMOVE, 0, lparam);
            }
        }

        pub fn send_mouse_click(&self, nx: f32, ny: f32) {
            let target = self.find_vlc_child();
            if target.is_null() {
                return;
            }
            let (x, y) = self.map_client_xy(target, nx, ny);
            let lparam = ((y as isize) << 16) | ((x as isize) & 0xFFFF);
            unsafe {
                PostMessageW(target, WM_MOUSEMOVE, 0, lparam);
                thread::sleep(Duration::from_millis(25));
                PostMessageW(target, WM_LBUTTONDOWN, MK_LBUTTON, lparam);
                thread::sleep(Duration::from_millis(45));
                PostMessageW(target, WM_LBUTTONUP, 0, lparam);
            }
        }
    }

    impl Drop for WinHeadless {
        fn drop(&mut self) {
            if self.hwnd != 0 {
                unsafe {
                    PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
                }
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }
}

// ============================================================================
// Linux 实现：自动托管 Xvfb + 动态加载 libX11 / libXtst 抓屏与鼠标注入
// ============================================================================
#[cfg(not(windows))]
mod x11_imp {
    use super::CapturedFrame;
    use libloading::{Library, Symbol};
    use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;
    use std::thread;
    use std::time::{Duration, Instant};

    const ZPIXMAP: c_int = 2;
    const ALL_PLANES: c_ulong = !0;

    #[repr(C)]
    struct XImage {
        width: c_int,
        height: c_int,
        xoffset: c_int,
        format: c_int,
        data: *mut u8,
        byte_order: c_int,
        bitmap_unit: c_int,
        bitmap_bit_order: c_int,
        bitmap_pad: c_int,
        depth: c_int,
        bytes_per_line: c_int,
        bits_per_pixel: c_int,
        red_mask: c_ulong,
        green_mask: c_ulong,
        blue_mask: c_ulong,
        obdata: *mut c_void,
        funcs: XImageFuncs,
    }

    #[repr(C)]
    struct XImageFuncs {
        create_image: *const c_void,
        destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
        get_pixel: *const c_void,
        put_pixel: *const c_void,
        sub_image: *const c_void,
        add_pixel: *const c_void,
    }

    struct X11State {
        _x11: Library,
        _xtst: Option<Library>,
        dpy: *mut c_void,
        win: c_ulong,
        width: u32,
        height: u32,
        xvfb: Option<Child>,

        fn_close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
        fn_destroy_window: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int,
        fn_resize_window: unsafe extern "C" fn(*mut c_void, c_ulong, c_uint, c_uint) -> c_int,
        fn_flush: unsafe extern "C" fn(*mut c_void) -> c_int,
        fn_sync: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
        fn_get_image: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            c_int,
            c_int,
            c_uint,
            c_uint,
            c_ulong,
            c_int,
        ) -> *mut XImage,
        fn_warp_pointer: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            c_ulong,
            c_int,
            c_int,
            c_uint,
            c_uint,
            c_int,
            c_int,
        ) -> c_int,
        fn_xtest_motion: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_ulong) -> c_int>,
        fn_xtest_button: Option<unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int>,
    }

    unsafe impl Send for X11State {}

    pub struct X11Headless {
        win_id: isize,
        state: Mutex<X11State>,
    }

    fn spawn_xvfb_if_needed(width: u32, height: u32) -> Result<(String, Option<Child>), String> {
        if let Ok(disp) = std::env::var("DISPLAY") {
            if !disp.trim().is_empty() {
                return Ok((disp, None));
            }
        }
        // 查找空闲 X11 display 编号（:99 .. :120）
        for num in 99..120 {
            let sock = format!("/tmp/.X11-unix/X{num}");
            if Path::new(&sock).exists() {
                continue;
            }
            let disp = format!(":{num}");
            let screen_w = width.max(3840);
            let screen_h = height.max(2160);
            let child = Command::new("Xvfb")
                .args([
                    &disp,
                    "-screen",
                    "0",
                    &format!("{screen_w}x{screen_h}x24"),
                    "-ac",
                    "-nolisten",
                    "tcp",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("无法启动 Xvfb（请安装 xvfb 包或设置 DISPLAY）: {e}"))?;

            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                if Path::new(&sock).exists() {
                    std::env::set_var("DISPLAY", &disp);
                    return Ok((disp, Some(child)));
                }
                thread::sleep(Duration::from_millis(40));
            }
            let mut c = child;
            let _ = c.kill();
            let _ = c.wait();
            return Err("等待 Xvfb 虚拟显示就绪超时".to_string());
        }
        Err("未能分配空闲的 Xvfb Display 编号".to_string())
    }

    impl X11Headless {
        pub fn create(width: u32, height: u32) -> Result<Self, String> {
            let (disp_name, mut xvfb) = spawn_xvfb_if_needed(width, height)?;

            let x11 = unsafe { Library::new("libX11.so.6") }
                .or_else(|_| unsafe { Library::new("libX11.so") })
                .map_err(|e| {
                    if let Some(ref mut c) = xvfb {
                        let _ = c.kill();
                    }
                    format!("加载 libX11.so.6 失败（请安装 libx11-6）: {e}")
                })?;

            macro_rules! sym {
                ($lib:expr, $name:literal, $ty:ty) => {{
                    let s: Symbol<$ty> = unsafe { $lib.get($name) }
                        .map_err(|e| format!("缺少 X11 符号: {e}"))?;
                    *s
                }};
            }

            // 开启 X11 多线程支持（必须在任何 X11 调用之前）
            if let Ok(init_threads) =
                unsafe { x11.get::<unsafe extern "C" fn() -> c_int>(b"XInitThreads\0") }
            {
                unsafe { init_threads() };
            }

            let fn_open: unsafe extern "C" fn(*const c_char) -> *mut c_void =
                sym!(x11, b"XOpenDisplay\0", unsafe extern "C" fn(*const c_char) -> *mut c_void);
            let fn_default_screen: unsafe extern "C" fn(*mut c_void) -> c_int =
                sym!(x11, b"XDefaultScreen\0", unsafe extern "C" fn(*mut c_void) -> c_int);
            let fn_root_window: unsafe extern "C" fn(*mut c_void, c_int) -> c_ulong =
                sym!(x11, b"XRootWindow\0", unsafe extern "C" fn(*mut c_void, c_int) -> c_ulong);
            let fn_create_simple: unsafe extern "C" fn(
                *mut c_void,
                c_ulong,
                c_int,
                c_int,
                c_uint,
                c_uint,
                c_uint,
                c_ulong,
                c_ulong,
            ) -> c_ulong = sym!(
                x11,
                b"XCreateSimpleWindow\0",
                unsafe extern "C" fn(
                    *mut c_void,
                    c_ulong,
                    c_int,
                    c_int,
                    c_uint,
                    c_uint,
                    c_uint,
                    c_ulong,
                    c_ulong,
                ) -> c_ulong
            );
            let fn_map_window: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int =
                sym!(x11, b"XMapWindow\0", unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int);
            let fn_flush: unsafe extern "C" fn(*mut c_void) -> c_int =
                sym!(x11, b"XFlush\0", unsafe extern "C" fn(*mut c_void) -> c_int);
            let fn_sync: unsafe extern "C" fn(*mut c_void, c_int) -> c_int =
                sym!(x11, b"XSync\0", unsafe extern "C" fn(*mut c_void, c_int) -> c_int);
            let fn_close_display =
                sym!(x11, b"XCloseDisplay\0", unsafe extern "C" fn(*mut c_void) -> c_int);
            let fn_destroy_window = sym!(
                x11,
                b"XDestroyWindow\0",
                unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int
            );
            let fn_resize_window = sym!(
                x11,
                b"XResizeWindow\0",
                unsafe extern "C" fn(*mut c_void, c_ulong, c_uint, c_uint) -> c_int
            );
            let fn_get_image = sym!(
                x11,
                b"XGetImage\0",
                unsafe extern "C" fn(
                    *mut c_void,
                    c_ulong,
                    c_int,
                    c_int,
                    c_uint,
                    c_uint,
                    c_ulong,
                    c_int,
                ) -> *mut XImage
            );
            let fn_warp_pointer = sym!(
                x11,
                b"XWarpPointer\0",
                unsafe extern "C" fn(
                    *mut c_void,
                    c_ulong,
                    c_ulong,
                    c_int,
                    c_int,
                    c_uint,
                    c_uint,
                    c_int,
                    c_int,
                ) -> c_int
            );

            let c_disp = CString::new(disp_name.as_str()).ok();
            let dpy = unsafe {
                fn_open(c_disp.as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null()))
            };
            if dpy.is_null() {
                if let Some(ref mut c) = xvfb {
                    let _ = c.kill();
                }
                return Err(format!("无法连接 X11 Display ({disp_name})"));
            }

            let screen = unsafe { fn_default_screen(dpy) };
            let root = unsafe { fn_root_window(dpy, screen) };
            let win = unsafe { fn_create_simple(dpy, root, 0, 0, width, height, 0, 0, 0) };
            unsafe {
                fn_map_window(dpy, win);
                fn_sync(dpy, 0);
            }

            // 可选加载 libXtst.so.6 以支持真实鼠标悬停与点击注入
            let xtst = unsafe { Library::new("libXtst.so.6") }
                .or_else(|_| unsafe { Library::new("libXtst.so") })
                .ok();
            let (fn_xtest_motion, fn_xtest_button) = if let Some(ref lib) = xtst {
                let m = unsafe {
                    lib.get::<unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_ulong) -> c_int>(
                        b"XTestFakeMotionEvent\0",
                    )
                    .ok()
                    .map(|s| *s)
                };
                let b = unsafe {
                    lib.get::<unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int>(
                        b"XTestFakeButtonEvent\0",
                    )
                    .ok()
                    .map(|s| *s)
                };
                (m, b)
            } else {
                (None, None)
            };

            let state = X11State {
                _x11: x11,
                _xtst: xtst,
                dpy,
                win,
                width,
                height,
                xvfb,
                fn_close_display,
                fn_destroy_window,
                fn_resize_window,
                fn_flush,
                fn_sync,
                fn_get_image,
                fn_warp_pointer,
                fn_xtest_motion,
                fn_xtest_button,
            };

            Ok(Self {
                win_id: win as isize,
                state: Mutex::new(state),
            })
        }

        pub fn window_handle(&self) -> isize {
            self.win_id
        }

        pub fn release_preview_cache(&self) {}

        pub fn capture_rgba_into(&self, dst: &mut Vec<u8>) -> Option<(u32, u32)> {
            let st = self.state.lock().ok()?;
            Self::grab_x11_image_into(&st, st.width, st.height, dst)
        }

        pub fn capture_native_rgba(&self, video_size: (u32, u32)) -> Option<CapturedFrame> {
            let mut st = self.state.lock().ok()?;
            let orig_w = st.width;
            let orig_h = st.height;
            let (tw, th) = if video_size.0 >= 16 && video_size.1 >= 16 {
                (video_size.0.clamp(320, 3840), video_size.1.clamp(180, 2160))
            } else {
                (orig_w, orig_h)
            };

            let resized = tw != orig_w || th != orig_h;
            if resized {
                unsafe {
                    (st.fn_resize_window)(st.dpy, st.win, tw, th);
                    (st.fn_sync)(st.dpy, 0);
                }
                st.width = tw;
                st.height = th;
                // 等待 VLC xcb_x11 在原始分辨率窗口完成至少 2 帧重绘
                thread::sleep(Duration::from_millis(320));
            }

            let mut rgba = Vec::new();
            let dims = Self::grab_x11_image_into(&st, tw, th, &mut rgba);

            if resized {
                unsafe {
                    (st.fn_resize_window)(st.dpy, st.win, orig_w, orig_h);
                    (st.fn_sync)(st.dpy, 0);
                }
                st.width = orig_w;
                st.height = orig_h;
            }
            dims.map(|(width, height)| CapturedFrame {
                width,
                height,
                rgba,
            })
        }

        fn grab_x11_image_into(
            st: &X11State,
            w_req: u32,
            h_req: u32,
            rgba: &mut Vec<u8>,
        ) -> Option<(u32, u32)> {
            unsafe {
                let img = (st.fn_get_image)(
                    st.dpy,
                    st.win,
                    0,
                    0,
                    w_req,
                    h_req,
                    ALL_PLANES,
                    ZPIXMAP,
                );
                if img.is_null() {
                    return None;
                }
                let im = &*img;
                let w = im.width.max(0) as u32;
                let h = im.height.max(0) as u32;
                let bpp = (im.bits_per_pixel / 8).max(1) as usize;
                let stride = im.bytes_per_line.max(0) as usize;
                let need = (w * h * 4) as usize;
                rgba.resize(need, 0);

                if !im.data.is_null() && bpp >= 3 && stride >= (w as usize) * bpp {
                    let r_shift = im.red_mask.trailing_zeros();
                    let g_shift = im.green_mask.trailing_zeros();
                    let b_shift = im.blue_mask.trailing_zeros();
                    for y in 0..h as usize {
                        let row = std::slice::from_raw_parts(im.data.add(y * stride), stride);
                        for x in 0..w as usize {
                            let off = x * bpp;
                            let pix = if bpp >= 4 {
                                u32::from_ne_bytes([row[off], row[off + 1], row[off + 2], row[off + 3]])
                                    as c_ulong
                            } else {
                                (row[off] as c_ulong)
                                    | ((row[off + 1] as c_ulong) << 8)
                                    | ((row[off + 2] as c_ulong) << 16)
                            };
                            let dst = (y * (w as usize) + x) * 4;
                            rgba[dst] = ((pix & im.red_mask) >> r_shift) as u8;
                            rgba[dst + 1] = ((pix & im.green_mask) >> g_shift) as u8;
                            rgba[dst + 2] = ((pix & im.blue_mask) >> b_shift) as u8;
                            rgba[dst + 3] = 255;
                        }
                    }
                }
                if let Some(destroy) = im.funcs.destroy_image {
                    destroy(img);
                }
                Some((w, h))
            }
        }

        pub fn send_mouse_move(&self, nx: f32, ny: f32) {
            let Ok(st) = self.state.lock() else { return };
            let x = (nx * st.width as f32).round() as c_int;
            let y = (ny * st.height as f32).round() as c_int;
            unsafe {
                if let Some(motion) = st.fn_xtest_motion {
                    motion(st.dpy, -1, x, y, 0);
                } else {
                    (st.fn_warp_pointer)(st.dpy, 0, st.win, 0, 0, 0, 0, x, y);
                }
                (st.fn_flush)(st.dpy);
            }
        }

        pub fn send_mouse_click(&self, nx: f32, ny: f32) {
            let Ok(st) = self.state.lock() else { return };
            let x = (nx * st.width as f32).round() as c_int;
            let y = (ny * st.height as f32).round() as c_int;
            unsafe {
                if let Some(motion) = st.fn_xtest_motion {
                    motion(st.dpy, -1, x, y, 0);
                } else {
                    (st.fn_warp_pointer)(st.dpy, 0, st.win, 0, 0, 0, 0, x, y);
                }
                (st.fn_flush)(st.dpy);
                if let Some(btn) = st.fn_xtest_button {
                    thread::sleep(Duration::from_millis(25));
                    btn(st.dpy, 1, 1, 0);
                    (st.fn_flush)(st.dpy);
                    thread::sleep(Duration::from_millis(45));
                    btn(st.dpy, 1, 0, 0);
                    (st.fn_flush)(st.dpy);
                }
            }
        }
    }

    impl Drop for X11State {
        fn drop(&mut self) {
            unsafe {
                if !self.dpy.is_null() {
                    if self.win != 0 {
                        (self.fn_destroy_window)(self.dpy, self.win);
                    }
                    (self.fn_close_display)(self.dpy);
                }
            }
            if let Some(ref mut child) = self.xvfb {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}
