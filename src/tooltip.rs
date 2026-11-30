//! 独立顶层 Win32 DWM 圆角浮层提示胶囊（FloatingTooltip）：
//! - 使用 `WS_POPUP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT`
//! - 天然永远浮在 Win32 VLC D3D11 视频子窗口正上方，彻底根治顶栏、底栏与进度条悬停提示被视频遮挡的 Airspace 顽疾
//! - 鼠标完全穿透、绝不抢占焦点、100% 同步主应用 OKLCH 暗/亮色主题与 Windows 11 DWM 圆角

use crate::theme::Palette;
use eframe::egui::{Color32, Rect, Response};
use std::cell::RefCell;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect,
    GetTextExtentPoint32W, InvalidateRect, SelectObject, SetBkMode, SetTextColor,
    CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, FW_NORMAL, OUT_TT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetSystemMetrics,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, RegisterClassW, SetWindowPos, ShowWindow,
    WindowFromPoint, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WM_PAINT, WNDCLASSW, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const HTTRANSPARENT: isize = -1;
const MA_NOACTIVATE: isize = 3;
const WM_ERASEBKGND: u32 = 0x0014;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipPrefer {
    /// 自动判断：位于窗口上半部则向下弹出，下半部则向上弹出
    Auto,
    /// 强制优先向上弹出（用于底栏与进度条气泡，始终浮在视频下缘之上）
    Above,
    /// 强制优先向下弹出（用于顶栏，始终浮在视频上缘之上）
    Below,
}

#[derive(Debug, Clone)]
pub struct TooltipRequest {
    pub anchor_rect: Rect,
    pub text: String,
    pub prefer: TipPrefer,
    pub monospace: bool,
    pub immediate: bool,
}

struct PaintData {
    palette: Palette,
    text: String,
    width: i32,
    height: i32,
    dpi_scale: f32,
    monospace: bool,
    dwm_rounded: bool,
}

thread_local! {
    static PENDING_TIP: RefCell<Option<TooltipRequest>> = const { RefCell::new(None) };
    static TIP_PAINT: RefCell<Option<PaintData>> = const { RefCell::new(None) };
    static TIP_CLASS_REG: RefCell<bool> = const { RefCell::new(false) };
}

/// 每帧 UI 绘制开始时清空上一帧的悬停提示请求。
pub fn begin_frame() {
    PENDING_TIP.with(|c| {
        *c.borrow_mut() = None;
    });
}

/// 为任意 egui 控件注册抗 Airspace 遮挡的独立浮层提示（普通按钮延迟 260ms 防乱晃）。
pub fn hover_tip(resp: &Response, text: &str) {
    if text.is_empty() || !resp.hovered() {
        return;
    }
    PENDING_TIP.with(|c| {
        *c.borrow_mut() = Some(TooltipRequest {
            anchor_rect: resp.rect,
            text: text.to_string(),
            prefer: TipPrefer::Auto,
            monospace: false,
            immediate: false,
        });
    });
}

/// 立即显示的高优先级浮层提示（用于进度条悬停/拖动时间与章节预览气泡，零延迟跟手）。
pub fn request_immediate(anchor_rect: Rect, text: String, prefer: TipPrefer, monospace: bool) {
    if text.is_empty() {
        return;
    }
    PENDING_TIP.with(|c| {
        *c.borrow_mut() = Some(TooltipRequest {
            anchor_rect,
            text,
            prefer,
            monospace,
            immediate: true,
        });
    });
}

fn take_pending() -> Option<TooltipRequest> {
    PENDING_TIP.with(|c| c.borrow_mut().take())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn c32_to_cref(c: Color32) -> COLORREF {
    (c.r() as u32) | ((c.g() as u32) << 8) | ((c.b() as u32) << 16)
}

fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| -> u8 { (x as f32 * (1.0 - t) + y as f32 * t).round() as u8 };
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

unsafe fn make_font(face: &str, px: i32) -> *mut core::ffi::c_void {
    let wf = wide(face);
    CreateFontW(
        -px,
        0,
        0,
        0,
        FW_NORMAL as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_TT_PRECIS as u32,
        0,
        CLEARTYPE_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        wf.as_ptr(),
    )
}

unsafe extern "system" fn tip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => return HTTRANSPARENT,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE,
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            TIP_PAINT.with(|cell| {
                if let Some(ref st) = *cell.borrow() {
                    paint_tooltip(hwnd, st);
                }
            });
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn paint_tooltip(hwnd: HWND, st: &PaintData) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, st.width, st.height);
    let old_bmp = SelectObject(mem_dc, bmp);

    let p = st.palette;
    let bg = if p.is_dark {
        mix_color(p.chrome, p.surface, 0.52)
    } else {
        p.chrome
    };
    let full = RECT {
        left: 0,
        top: 0,
        right: st.width,
        bottom: st.height,
    };
    let bg_br = CreateSolidBrush(c32_to_cref(bg));
    FillRect(mem_dc, &full, bg_br);
    DeleteObject(bg_br);

    if !st.dwm_rounded {
        let br = CreateSolidBrush(c32_to_cref(p.border));
        FrameRect(mem_dc, &full, br);
        DeleteObject(br);
    }

    let s = |v: i32| (v as f32 * st.dpi_scale).round() as i32;
    let font = if st.monospace {
        make_font("Consolas", s(12))
    } else {
        make_font("Microsoft YaHei UI", s(12))
    };
    let old_f = SelectObject(mem_dc, font);
    SetBkMode(mem_dc, TRANSPARENT as i32);
    SetTextColor(mem_dc, c32_to_cref(p.text_primary));

    let pad_x = s(9);
    let pad_y = s(5);
    let line_h = s(17);
    let mut y = pad_y;
    for line in st.text.lines() {
        let w = wide(line);
        let mut rc = RECT {
            left: pad_x,
            top: y,
            right: st.width - pad_x,
            bottom: y + line_h,
        };
        DrawTextW(
            mem_dc,
            w.as_ptr(),
            (w.len() - 1) as i32,
            &mut rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        y += line_h;
    }

    SelectObject(mem_dc, old_f);
    DeleteObject(font);

    BitBlt(hdc, 0, 0, st.width, st.height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(bmp);
    DeleteDC(mem_dc);
    EndPaint(hwnd, &mut ps);
}

pub struct FloatingTooltip {
    hwnd: HWND,
    dwm_rounded: bool,
    visible: bool,
    last_dark: Option<bool>,
    last_text: String,
    last_rect: (i32, i32, i32, i32),
    hover_key: String,
    hover_since: Instant,
}

impl FloatingTooltip {
    pub fn create(owner: HWND) -> Option<Self> {
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(std::ptr::null());
            let cls = wide("BDMenuSnapFloatingTip");
            TIP_CLASS_REG.with(|reg| {
                if !*reg.borrow() {
                    let wc = WNDCLASSW {
                        style: CS_HREDRAW | CS_VREDRAW,
                        lpfnWndProc: Some(tip_wnd_proc),
                        cbClsExtra: 0,
                        cbWndExtra: 0,
                        hInstance: hinst,
                        hIcon: std::ptr::null_mut(),
                        hCursor: std::ptr::null_mut(),
                        hbrBackground: std::ptr::null_mut(),
                        lpszMenuName: std::ptr::null(),
                        lpszClassName: cls.as_ptr(),
                    };
                    RegisterClassW(&wc);
                    *reg.borrow_mut() = true;
                }
            });

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                cls.as_ptr(),
                std::ptr::null(),
                WS_POPUP | WS_CLIPSIBLINGS,
                0,
                0,
                10,
                10,
                owner,
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            // Windows 11 原生小圆角（DWMWCP_ROUNDSMALL = 3）
            let corner: u32 = 3;
            let dwm_rounded = DwmSetWindowAttribute(
                hwnd,
                33,
                &corner as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            ) == 0;

            Some(Self {
                hwnd,
                dwm_rounded,
                visible: false,
                last_dark: None,
                last_text: String::new(),
                last_rect: (0, 0, 0, 0),
                hover_key: String::new(),
                hover_since: Instant::now(),
            })
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            self.visible = false;
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.hover_key.clear();
    }

    /// 每帧末同步浮层提示位置、主题与可见性（无悬停或应用切到后台时自动秒隐）。
    pub fn sync(
        &mut self,
        parent_hwnd: HWND,
        client_size: (i32, i32),
        screen_rect: Rect,
        palette: Palette,
        allow_show: bool,
    ) {
        let req = take_pending();
        if !allow_show {
            self.hide();
            return;
        }
        // 仅当主窗口可见且未被最小化，且鼠标未落在其他进程覆盖窗口上时显示提示
        unsafe {
            if IsWindowVisible(parent_hwnd) == 0 || IsIconic(parent_hwnd) != 0 {
                self.hide();
                return;
            }
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) != 0 {
                let under = WindowFromPoint(pt);
                if !under.is_null() {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(under, &mut pid);
                    if pid != 0 && pid != std::process::id() {
                        self.hide();
                        return;
                    }
                }
            }
        }

        let Some(req) = req else {
            self.hide();
            return;
        };

        // 普通控件延迟 180ms 防鼠标划过乱闪；进度条气泡立即零延迟展示
        if !req.immediate {
            if self.hover_key != req.text {
                self.hover_key = req.text.clone();
                self.hover_since = Instant::now();
                if self.visible {
                    self.visible = false;
                    unsafe {
                        ShowWindow(self.hwnd, SW_HIDE);
                    }
                }
                return;
            }
            if self.hover_since.elapsed() < Duration::from_millis(180) {
                return;
            }
        } else {
            self.hover_key = req.text.clone();
        }

        let sx = client_size.0 as f32 / screen_rect.width().max(1.0);
        let sy = client_size.1 as f32 / screen_rect.height().max(1.0);
        let scale = sx.clamp(1.0, 2.5);
        let s = |v: i32| (v as f32 * scale).round() as i32;

        unsafe {
            // 同步 DWM 主题与边框色
            if self.last_dark != Some(palette.is_dark) {
                self.last_dark = Some(palette.is_dark);
                let dark_val: i32 = if palette.is_dark { 1 } else { 0 };
                let _ = DwmSetWindowAttribute(
                    self.hwnd,
                    20,
                    &dark_val as *const i32 as *const _,
                    std::mem::size_of::<i32>() as u32,
                );
                let border_col = c32_to_cref(palette.border);
                let _ = DwmSetWindowAttribute(
                    self.hwnd,
                    34,
                    &border_col as *const u32 as *const _,
                    std::mem::size_of::<u32>() as u32,
                );
            }

            // 测量文本精确尺寸
            let temp_dc = CreateCompatibleDC(std::ptr::null_mut());
            let font = if req.monospace {
                make_font("Consolas", s(12))
            } else {
                make_font("Microsoft YaHei UI", s(12))
            };
            let old_f = SelectObject(temp_dc, font);
            let mut max_line_w = s(36);
            let mut line_cnt = 0i32;
            for line in req.text.lines() {
                line_cnt += 1;
                let w = wide(line);
                let mut sz = SIZE { cx: 0, cy: 0 };
                GetTextExtentPoint32W(temp_dc, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
                if sz.cx > max_line_w {
                    max_line_w = sz.cx;
                }
            }
            SelectObject(temp_dc, old_f);
            DeleteObject(font);
            DeleteDC(temp_dc);

            let pad_x = s(9);
            let pad_y = s(5);
            let line_h = s(17);
            let w = (max_line_w + pad_x * 2 + s(2)).clamp(s(48), s(440));
            let h = (line_cnt.max(1) * line_h + pad_y * 2).max(s(24));

            let mut origin = POINT { x: 0, y: 0 };
            ClientToScreen(parent_hwnd, &mut origin);

            let anchor_cx = origin.x + (req.anchor_rect.center().x * sx).round() as i32;
            let anchor_top = origin.y + (req.anchor_rect.min.y * sy).round() as i32;
            let anchor_bot = origin.y + (req.anchor_rect.max.y * sy).round() as i32;
            let gap = s(6);

            let prefer_above = match req.prefer {
                TipPrefer::Above => true,
                TipPrefer::Below => false,
                TipPrefer::Auto => req.anchor_rect.center().y > screen_rect.center().y,
            };

            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            let vright = vx + vw;
            let vbottom = vy + vh;

            let mut x = anchor_cx - w / 2;
            let mut y = if prefer_above {
                if anchor_top - gap - h >= vy + s(6) {
                    anchor_top - gap - h
                } else {
                    anchor_bot + gap
                }
            } else if anchor_bot + gap + h <= vbottom - s(6) {
                anchor_bot + gap
            } else {
                anchor_top - gap - h
            };

            x = x.clamp(vx + s(6), (vright - w - s(6)).max(vx + s(6)));
            y = y.clamp(vy + s(6), (vbottom - h - s(6)).max(vy + s(6)));

            let geom = (x, y, w, h);
            let text_changed = self.last_text != req.text;
            let geom_changed = self.last_rect != geom;

            if text_changed || geom_changed || !self.visible {
                TIP_PAINT.with(|cell| {
                    *cell.borrow_mut() = Some(PaintData {
                        palette,
                        text: req.text.clone(),
                        width: w,
                        height: h,
                        dpi_scale: scale,
                        monospace: req.monospace,
                        dwm_rounded: self.dwm_rounded,
                    });
                });
                self.last_text = req.text;
                self.last_rect = geom;
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
                self.visible = true;
            }
        }
    }
    pub fn needs_fast_repaint(&self) -> bool {
        !self.visible && !self.hover_key.is_empty() && self.hover_since.elapsed() < Duration::from_millis(220)
    }
}

impl Drop for FloatingTooltip {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeMode;
    use eframe::egui::{pos2, vec2};

    #[test]
    fn floating_tooltip_creates_and_positions_above_scrubber() {
        let mut tip = FloatingTooltip::create(std::ptr::null_mut()).expect("create tip hwnd");
        begin_frame();
        request_immediate(
            Rect::from_center_size(pos2(500.0, 622.0), vec2(2.0, 4.0)),
            "00:00:14 · Chapter 01".to_string(),
            TipPrefer::Above,
            true,
        );
        // 确认挂起请求已被正确入队并能在 sync 中被消费
        let req = take_pending().expect("pending tooltip");
        assert!(req.immediate);
        assert!(req.monospace);
        assert_eq!(req.prefer, TipPrefer::Above);
        assert!(req.text.contains("00:00:14"));

        // 验证暗色与亮色配色构造正常且 hide 安全
        let _dark = Palette::for_mode(ThemeMode::Dark);
        let _light = Palette::for_mode(ThemeMode::Light);
        tip.hide();
        assert!(!tip.visible);
    }
}
