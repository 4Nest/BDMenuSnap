//! 统一现代风格 Win32 DWM 圆角自绘弹出菜单：
//! - 独立顶层 WS_POPUP 窗口，天然永远浮在 Win32 VLC D3D11 视频子窗口正上方（零黑屏、零闪烁、零 Airspace 裁切）
//! - 100% 同步主应用 OKLCH `Palette`（暗色 / 亮色实时一致）
//! - Windows 11 原生 DWM 圆角 + 原生 1px 描边 + 双缓冲 ClearType 字体 + 滚轮滚动 + 键盘 ↑/↓/Enter/Esc
//! - 安全焦点与外部点击生命周期：杜绝创建期失焦/后台焦点锁导致的闪退，确保点击外部、切应用、按 Esc 均秒关

use crate::theme::Palette;
use eframe::egui::Color32;
use std::cell::RefCell;
use windows_sys::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect,
    GetStockObject, GetTextExtentPoint32W, InvalidateRect, LineTo, MoveToEx, RoundRect,
    SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_PITCH,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_MEDIUM, FW_NORMAL,
    FW_SEMIBOLD, NULL_PEN, OUT_TT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, LoadCursorW, RegisterClassW, SetForegroundWindow, SetWindowPos, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, MSG, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_SHOW, WM_ACTIVATE, WM_CAPTURECHANGED, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSW,
    WS_CLIPSIBLINGS, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_ACTIVATEAPP: u32 = 0x001C;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const WM_NCRBUTTONDOWN: u32 = 0x00A4;
const WM_MBUTTONDOWN: u32 = 0x0207;
const DT_END_ELLIPSIS: u32 = 0x0000_8000;

const VK_ESCAPE: usize = 0x1B;
const VK_RETURN: usize = 0x0D;
const VK_UP: usize = 0x26;
const VK_DOWN: usize = 0x28;

#[derive(Debug, Clone)]
pub enum MenuEntry {
    Action {
        id: u32,
        label: String,
        /// 右侧弱化副文本（如时长 `01:42:10`、快捷键 `F12`、碟片标签 `UHD`）
        meta: String,
        checked: bool,
        enabled: bool,
    },
    Header(String),
    Separator,
}

#[derive(Debug, Clone, Copy)]
pub enum MenuAnchor {
    /// 屏幕物理像素点（右键菜单使用）
    Cursor(i32, i32),
    /// 优先贴齐按钮下方弹出（顶栏按钮用）
    BelowOrAbove { left: i32, top: i32, bottom: i32 },
    /// 优先贴齐按钮上方弹出（底栏按钮用，浮在画面之上不掉出窗口外）
    AboveOrBelow { left: i32, top: i32, bottom: i32 },
}

fn c32_to_cref(c: Color32) -> COLORREF {
    (c.r() as u32) | ((c.g() as u32) << 8) | ((c.b() as u32) << 16)
}

fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| -> u8 { (x as f32 * (1.0 - t) + y as f32 * t).round() as u8 };
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct MenuRowLayout {
    entry_idx: usize,
    y: i32,
    h: i32,
}

struct PopupState {
    palette: Palette,
    entries: Vec<MenuEntry>,
    rows: Vec<MenuRowLayout>,
    total_content_h: i32,
    scroll_y: i32,
    width: i32,
    height: i32,
    dpi_scale: f32,
    dwm_rounded: bool,
    armed: bool,
    active_seen: bool,
    has_capture: bool,
    pressed_in_menu: bool,
    hovered_idx: Option<usize>,
    selected_id: Option<u32>,
    done: bool,
    tracking_leave: bool,
    font_main: *mut core::ffi::c_void,
    font_bold: *mut core::ffi::c_void,
    font_meta: *mut core::ffi::c_void,
    font_hdr: *mut core::ffi::c_void,
}

thread_local! {
    static ACTIVE_POPUP: RefCell<Option<PopupState>> = const { RefCell::new(None) };
    static POPUP_CLASS_REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

impl PopupState {
    fn is_selectable(&self, idx: usize) -> bool {
        matches!(
            self.entries.get(idx),
            Some(MenuEntry::Action { enabled: true, .. })
        )
    }

    fn hit_test(&self, px: i32, py: i32) -> Option<usize> {
        let pad = self.s(6);
        if px < pad || px > self.width - pad || py < pad || py > self.height - pad {
            return None;
        }
        let content_y = py - pad + self.scroll_y;
        for r in &self.rows {
            if content_y >= r.y && content_y < r.y + r.h {
                if self.is_selectable(r.entry_idx) {
                    return Some(r.entry_idx);
                }
                return None;
            }
        }
        None
    }

    fn s(&self, v: i32) -> i32 {
        (v as f32 * self.dpi_scale).round() as i32
    }

    fn max_scroll(&self) -> i32 {
        let pad = self.s(6);
        (self.total_content_h - (self.height - pad * 2)).max(0)
    }

    fn move_selection(&mut self, dir: i32) {
        let valid: Vec<usize> = (0..self.entries.len())
            .filter(|&i| self.is_selectable(i))
            .collect();
        if valid.is_empty() {
            return;
        }
        let next = match self
            .hovered_idx
            .and_then(|cur| valid.iter().position(|&v| v == cur))
        {
            Some(pos) => {
                let len = valid.len() as i32;
                valid[((pos as i32 + dir).rem_euclid(len)) as usize]
            }
            None => {
                if dir >= 0 {
                    valid[0]
                } else {
                    *valid.last().unwrap()
                }
            }
        };
        self.hovered_idx = Some(next);
        if let Some(row) = self.rows.iter().find(|r| r.entry_idx == next) {
            let pad = self.s(6);
            let view_h = self.height - pad * 2;
            if row.y < self.scroll_y {
                self.scroll_y = row.y;
            } else if row.y + row.h > self.scroll_y + view_h {
                self.scroll_y = (row.y + row.h - view_h).min(self.max_scroll());
            }
        }
    }

    fn paint(&self, hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc.is_null() {
                return;
            }
            let mem_dc = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, self.width, self.height);
            let old_bmp = SelectObject(mem_dc, bmp);

            let p = self.palette;
            // 浮层底色略微抬升 1 级亮度，在暗色影院背景上层次更清晰
            let panel_bg = if p.is_dark {
                mix_color(p.chrome, p.surface, 0.35)
            } else {
                p.chrome
            };
            let full = RECT {
                left: 0,
                top: 0,
                right: self.width,
                bottom: self.height,
            };
            let bg_brush = CreateSolidBrush(c32_to_cref(panel_bg));
            FillRect(mem_dc, &full, bg_brush);
            DeleteObject(bg_brush);

            // Windows 11 由 DWM 原生绘制精确圆角与 1px 边框；仅在旧系统未启用 DWM 圆角时绘制矩形描边兜底
            if !self.dwm_rounded {
                let border_br = CreateSolidBrush(c32_to_cref(p.border));
                FrameRect(mem_dc, &full, border_br);
                DeleteObject(border_br);
            }

            SetBkMode(mem_dc, TRANSPARENT as i32);

            let pad = self.s(6);
            let rad = self.s(6);
            let has_any_check = self
                .entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Action { checked: true, .. }));
            let check_col_w = if has_any_check { self.s(24) } else { self.s(10) };
            let text_pad_r = self.s(10);
            let checked_bg = mix_color(panel_bg, p.accent_soft, if p.is_dark { 0.65 } else { 0.78 });

            for row in &self.rows {
                let ry = pad + row.y - self.scroll_y;
                if ry + row.h < pad || ry > self.height - pad {
                    continue;
                }
                match &self.entries[row.entry_idx] {
                    MenuEntry::Separator => {
                        let ly = ry + row.h / 2;
                        let pen = CreatePen(PS_SOLID, 1, c32_to_cref(p.hairline));
                        let op = SelectObject(mem_dc, pen);
                        MoveToEx(mem_dc, pad + self.s(6), ly, std::ptr::null_mut());
                        LineTo(mem_dc, self.width - pad - self.s(6), ly);
                        SelectObject(mem_dc, op);
                        DeleteObject(pen);
                    }
                    MenuEntry::Header(title) => {
                        let old_f = SelectObject(mem_dc, self.font_hdr);
                        SetTextColor(mem_dc, c32_to_cref(p.text_muted));
                        let mut tr = RECT {
                            left: pad + self.s(10),
                            top: ry,
                            right: self.width - pad - self.s(10),
                            bottom: ry + row.h,
                        };
                        let w = wide(title);
                        DrawTextW(
                            mem_dc,
                            w.as_ptr(),
                            (w.len() - 1) as i32,
                            &mut tr,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                        );
                        SelectObject(mem_dc, old_f);
                    }
                    MenuEntry::Action {
                        label,
                        meta,
                        checked,
                        enabled,
                        ..
                    } => {
                        let hovered = self.hovered_idx == Some(row.entry_idx) && *enabled;
                        let item_rc = RECT {
                            left: pad,
                            top: ry + self.s(1),
                            right: self.width - pad,
                            bottom: ry + row.h - self.s(1),
                        };

                        if hovered || *checked {
                            let fill = if hovered {
                                p.surface_hover
                            } else {
                                checked_bg
                            };
                            let br = CreateSolidBrush(c32_to_cref(fill));
                            let np = GetStockObject(NULL_PEN as i32);
                            let ob = SelectObject(mem_dc, br);
                            let op = SelectObject(mem_dc, np);
                            RoundRect(
                                mem_dc,
                                item_rc.left,
                                item_rc.top,
                                item_rc.right + 1,
                                item_rc.bottom + 1,
                                rad,
                                rad,
                            );
                            SelectObject(mem_dc, ob);
                            SelectObject(mem_dc, op);
                            DeleteObject(br);
                        }

                        // 左侧选中指示器（精致勾选折线）
                        if *checked {
                            let cx = item_rc.left + self.s(12);
                            let cy = (item_rc.top + item_rc.bottom) / 2;
                            let pen = CreatePen(
                                PS_SOLID,
                                self.s(2).max(1),
                                c32_to_cref(if *enabled { p.accent } else { p.text_muted }),
                            );
                            let op = SelectObject(mem_dc, pen);
                            MoveToEx(mem_dc, cx - self.s(4), cy, std::ptr::null_mut());
                            LineTo(mem_dc, cx - self.s(1), cy + self.s(3));
                            LineTo(mem_dc, cx + self.s(4), cy - self.s(3));
                            SelectObject(mem_dc, op);
                            DeleteObject(pen);
                        }

                        // 主标签与右侧副文本
                        let fg = if !*enabled {
                            p.text_muted
                        } else if *checked && !hovered {
                            p.accent_text
                        } else {
                            p.text_primary
                        };
                        let old_f = SelectObject(
                            mem_dc,
                            if *checked { self.font_bold } else { self.font_main },
                        );
                        SetTextColor(mem_dc, c32_to_cref(fg));

                        let mut meta_w = 0i32;
                        if !meta.is_empty() {
                            SelectObject(mem_dc, self.font_meta);
                            let wm = wide(meta);
                            let mut sz = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
                            GetTextExtentPoint32W(
                                mem_dc,
                                wm.as_ptr(),
                                (wm.len() - 1) as i32,
                                &mut sz,
                            );
                            meta_w = sz.cx + self.s(12);
                            SetTextColor(mem_dc, c32_to_cref(p.text_muted));
                            let mut mr = RECT {
                                left: item_rc.right - text_pad_r - sz.cx - self.s(2),
                                top: item_rc.top,
                                right: item_rc.right - text_pad_r,
                                bottom: item_rc.bottom,
                            };
                            DrawTextW(
                                mem_dc,
                                wm.as_ptr(),
                                (wm.len() - 1) as i32,
                                &mut mr,
                                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                            SelectObject(
                                mem_dc,
                                if *checked { self.font_bold } else { self.font_main },
                            );
                            SetTextColor(mem_dc, c32_to_cref(fg));
                        }

                        let mut tr = RECT {
                            left: item_rc.left + check_col_w,
                            top: item_rc.top,
                            right: (item_rc.right - text_pad_r - meta_w)
                                .max(item_rc.left + check_col_w + 16),
                            bottom: item_rc.bottom,
                        };
                        let wl = wide(label);
                        DrawTextW(
                            mem_dc,
                            wl.as_ptr(),
                            (wl.len() - 1) as i32,
                            &mut tr,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                        );
                        SelectObject(mem_dc, old_f);
                    }
                }
            }

            // 超长列表右侧极细滚动条指示
            let max_sc = self.max_scroll();
            if max_sc > 0 {
                let view_h = (self.height - pad * 2) as f32;
                let bar_h = ((view_h / self.total_content_h as f32) * view_h)
                    .clamp(self.s(22) as f32, view_h);
                let ratio = self.scroll_y as f32 / max_sc as f32;
                let bar_y = pad as f32 + ratio * (view_h - bar_h);
                let sb_w = self.s(3).max(2);
                let sb_rc = RECT {
                    left: self.width - sb_w - self.s(2),
                    top: bar_y.round() as i32,
                    right: self.width - self.s(2),
                    bottom: (bar_y + bar_h).round() as i32,
                };
                let br = CreateSolidBrush(c32_to_cref(p.border));
                FillRect(mem_dc, &sb_rc, br);
                DeleteObject(br);
            }

            BitBlt(hdc, 0, 0, self.width, self.height, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old_bmp);
            DeleteObject(bmp);
            DeleteDC(mem_dc);
            EndPaint(hwnd, &ps);
        }
    }
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            ACTIVE_POPUP.with(|cell| {
                if let Some(ref st) = *cell.borrow() {
                    st.paint(hwnd);
                }
            });
            return 0;
        }
        WM_MOUSEMOVE => {
            let px = (lparam & 0xFFFF) as i16 as i32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut need_repaint = false;
            ACTIVE_POPUP.with(|cell| {
                if let Some(ref mut st) = *cell.borrow_mut() {
                    if !st.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        TrackMouseEvent(&mut tme);
                        st.tracking_leave = true;
                    }
                    let hit = st.hit_test(px, py);
                    if hit != st.hovered_idx {
                        st.hovered_idx = hit;
                        need_repaint = true;
                    }
                }
            });
            if need_repaint {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            ACTIVE_POPUP.with(|cell| {
                if let Some(ref mut st) = *cell.borrow_mut() {
                    st.tracking_leave = false;
                    if st.hovered_idx.is_some() {
                        st.hovered_idx = None;
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
            });
            return 0;
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16) as i16;
            let mut need_repaint = false;
            ACTIVE_POPUP.with(|cell| {
                if let Some(ref mut st) = *cell.borrow_mut() {
                    let max_sc = st.max_scroll();
                    if max_sc > 0 {
                        let step = st.s(34);
                        let new_sc = (st.scroll_y - if delta > 0 { step } else { -step })
                            .clamp(0, max_sc);
                        if new_sc != st.scroll_y {
                            st.scroll_y = new_sc;
                            need_repaint = true;
                        }
                    }
                }
            });
            if need_repaint {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            return 0;
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            let px = (lparam & 0xFFFF) as i16 as i32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let outside = ACTIVE_POPUP.with(|cell| {
                if let Some(ref mut st) = *cell.borrow_mut() {
                    let out = px < 0 || py < 0 || px >= st.width || py >= st.height;
                    if out {
                        st.done = true;
                    } else if msg == WM_LBUTTONDOWN {
                        st.pressed_in_menu = true;
                    }
                    out
                } else {
                    true
                }
            });
            if outside {
                return 0;
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let px = (lparam & 0xFFFF) as i16 as i32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            ACTIVE_POPUP.with(|cell| {
                if let Some(ref mut st) = *cell.borrow_mut() {
                    if px < 0 || py < 0 || px >= st.width || py >= st.height {
                        if st.pressed_in_menu {
                            st.done = true;
                        }
                    } else if st.pressed_in_menu {
                        if let Some(idx) = st.hit_test(px, py) {
                            if let Some(MenuEntry::Action {
                                id, enabled: true, ..
                            }) = st.entries.get(idx)
                            {
                                st.selected_id = Some(*id);
                                st.done = true;
                            }
                        }
                    }
                    st.pressed_in_menu = false;
                }
            });
            return 0;
        }
        WM_KEYDOWN => {
            let mut need_repaint = false;
            ACTIVE_POPUP.with(|cell| {
                if let Some(ref mut st) = *cell.borrow_mut() {
                    match wparam {
                        VK_ESCAPE => st.done = true,
                        VK_UP => {
                            st.move_selection(-1);
                            need_repaint = true;
                        }
                        VK_DOWN => {
                            st.move_selection(1);
                            need_repaint = true;
                        }
                        VK_RETURN => {
                            if let Some(idx) = st.hovered_idx {
                                if let Some(MenuEntry::Action {
                                    id, enabled: true, ..
                                }) = st.entries.get(idx)
                                {
                                    st.selected_id = Some(*id);
                                    st.done = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            });
            if need_repaint {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            return 0;
        }
        WM_ACTIVATE => {
            let state = (wparam & 0xFFFF) as u16;
            ACTIVE_POPUP.with(|cell| {
                if let Some(ref mut st) = *cell.borrow_mut() {
                    if state != 0 {
                        st.active_seen = true;
                    } else if st.armed && st.active_seen {
                        st.done = true;
                    }
                }
            });
            return 0;
        }
        WM_ACTIVATEAPP => {
            if wparam == 0 {
                ACTIVE_POPUP.with(|cell| {
                    if let Some(ref mut st) = *cell.borrow_mut() {
                        if st.armed {
                            st.done = true;
                        }
                    }
                });
            }
            return 0;
        }
        WM_CAPTURECHANGED => {
            if lparam as HWND != hwnd {
                ACTIVE_POPUP.with(|cell| {
                    if let Some(ref mut st) = *cell.borrow_mut() {
                        if st.armed && st.has_capture {
                            st.done = true;
                        }
                    }
                });
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn make_font(face: &str, px: i32, weight: u32) -> *mut core::ffi::c_void {
    let wf = wide(face);
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight as i32,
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

/// 弹出与主界面完全统一视觉风格的现代圆角浮层菜单（零闪烁、永不被视频遮挡）。
pub fn show_styled_popup(
    owner: HWND,
    palette: Palette,
    entries: &[MenuEntry],
    anchor: MenuAnchor,
    dpi_scale: f32,
) -> Option<u32> {
    if entries.is_empty() {
        return None;
    }
    let scale = dpi_scale.clamp(1.0, 2.5);
    let s = |v: i32| (v as f32 * scale).round() as i32;

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(std::ptr::null());
        let cls = wide("BDMenuSnapStyledPopup");

        POPUP_CLASS_REGISTERED.with(|reg| {
            if !*reg.borrow() {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(popup_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: cls.as_ptr(),
                };
                RegisterClassW(&wc);
                *reg.borrow_mut() = true;
            }
        });

        let font_main = make_font("Microsoft YaHei UI", s(13), FW_NORMAL);
        let font_bold = make_font("Microsoft YaHei UI", s(13), FW_SEMIBOLD);
        let font_meta = make_font("Consolas", s(12), FW_NORMAL);
        let font_hdr = make_font("Microsoft YaHei UI", s(11), FW_MEDIUM);

        // 测量精确弹窗宽高
        let has_any_check = entries
            .iter()
            .any(|e| matches!(e, MenuEntry::Action { checked: true, .. }));
        let check_w_measure = if has_any_check { s(26) } else { s(12) };
        let temp_dc = CreateCompatibleDC(std::ptr::null_mut());
        let mut max_w = s(192);
        let mut rows = Vec::with_capacity(entries.len());
        let mut cur_y = 0i32;

        for (i, e) in entries.iter().enumerate() {
            let rh = match e {
                MenuEntry::Separator => s(9),
                MenuEntry::Header(title) => {
                    SelectObject(temp_dc, font_hdr);
                    let wh = wide(title);
                    let mut sh = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
                    GetTextExtentPoint32W(temp_dc, wh.as_ptr(), (wh.len() - 1) as i32, &mut sh);
                    let row_w = s(28) + sh.cx;
                    if row_w > max_w {
                        max_w = row_w;
                    }
                    s(24)
                }
                MenuEntry::Action { label, meta, .. } => {
                    SelectObject(temp_dc, font_main);
                    let wl = wide(label);
                    let mut sl = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
                    GetTextExtentPoint32W(temp_dc, wl.as_ptr(), (wl.len() - 1) as i32, &mut sl);

                    let mut mw = 0;
                    if !meta.is_empty() {
                        SelectObject(temp_dc, font_meta);
                        let wm = wide(meta);
                        let mut sm = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
                        GetTextExtentPoint32W(
                            temp_dc,
                            wm.as_ptr(),
                            (wm.len() - 1) as i32,
                            &mut sm,
                        );
                        mw = sm.cx + s(18);
                    }
                    let row_w = s(12) + check_w_measure + sl.cx + mw + s(18);
                    if row_w > max_w {
                        max_w = row_w;
                    }
                    s(30)
                }
            };
            rows.push(MenuRowLayout {
                entry_idx: i,
                y: cur_y,
                h: rh,
            });
            cur_y += rh;
        }
        DeleteDC(temp_dc);

        let pad = s(6);
        let width = max_w.clamp(s(192), s(460));
        let max_h = s(420);
        let height = (cur_y + pad * 2).min(max_h);

        // 智能屏幕边界防裁切
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let vright = vx + vw;
        let vbottom = vy + vh;

        let (mut x, mut y) = match anchor {
            MenuAnchor::Cursor(px, py) => (px, py),
            MenuAnchor::BelowOrAbove { left, top, bottom } => {
                if bottom + s(4) + height <= vbottom - s(8) {
                    (left, bottom + s(4))
                } else {
                    (left, (top - s(4) - height).max(vy + s(8)))
                }
            }
            MenuAnchor::AboveOrBelow { left, top, bottom } => {
                if top - s(4) - height >= vy + s(8) {
                    (left, top - s(4) - height)
                } else {
                    (left, (bottom + s(4)).min(vbottom - height - s(8)))
                }
            }
        };
        if x + width > vright - s(8) {
            x = (vright - width - s(8)).max(vx + s(8));
        }
        if y + height > vbottom - s(8) {
            y = (vbottom - height - s(8)).max(vy + s(8));
        }

        let init_hover = entries.iter().position(|e| {
            matches!(
                e,
                MenuEntry::Action {
                    checked: true,
                    enabled: true,
                    ..
                }
            )
        });

        ACTIVE_POPUP.with(|cell| {
            *cell.borrow_mut() = Some(PopupState {
                palette,
                entries: entries.to_vec(),
                rows,
                total_content_h: cur_y,
                scroll_y: 0,
                width,
                height,
                dpi_scale: scale,
                dwm_rounded: false,
                armed: false,
                active_seen: false,
                has_capture: false,
                pressed_in_menu: false,
                hovered_idx: init_hover,
                selected_id: None,
                done: false,
                tracking_leave: false,
                font_main,
                font_bold,
                font_meta,
                font_hdr,
            });
        });

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            cls.as_ptr(),
            std::ptr::null(),
            WS_POPUP | WS_CLIPSIBLINGS,
            x,
            y,
            width,
            height,
            owner,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );

        let result = if !hwnd.is_null() {
            // Windows 11 原生 DWM 暗/亮投影 + 精确圆角 + 1px 精致描边
            let dark_pref: i32 = if palette.is_dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                20,
                &dark_pref as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            let round_pref: i32 = 2; // DWMWCP_ROUND
            let hr_round = DwmSetWindowAttribute(
                hwnd,
                33,
                &round_pref as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            let bcol = c32_to_cref(palette.border);
            let _ = DwmSetWindowAttribute(
                hwnd,
                34,
                &bcol as *const COLORREF as *const _,
                std::mem::size_of::<COLORREF>() as u32,
            );

            ShowWindow(hwnd, SW_SHOW);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetForegroundWindow(hwnd);
            SetCapture(hwnd);
            let got_capture = GetCapture() == hwnd;

            ACTIVE_POPUP.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.dwm_rounded = hr_round == 0;
                    st.has_capture = got_capture;
                    st.armed = true;
                }
            });
            InvalidateRect(hwnd, std::ptr::null(), 1);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                // 当点击落在本线程其他窗口（如主窗顶栏或视频区）时立即收起菜单
                if msg.hwnd != hwnd
                    && matches!(
                        msg.message,
                        WM_LBUTTONDOWN
                            | WM_RBUTTONDOWN
                            | WM_MBUTTONDOWN
                            | WM_NCLBUTTONDOWN
                            | WM_NCRBUTTONDOWN
                    )
                {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                let is_done =
                    ACTIVE_POPUP.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true));
                if is_done {
                    break;
                }
            }

            if GetCapture() == hwnd {
                ReleaseCapture();
            }
            DestroyWindow(hwnd);
            if !owner.is_null() {
                SetForegroundWindow(owner);
            }
            ACTIVE_POPUP.with(|c| c.borrow().as_ref().and_then(|s| s.selected_id))
        } else {
            None
        };

        ACTIVE_POPUP.with(|c| {
            *c.borrow_mut() = None;
        });
        DeleteObject(font_main);
        DeleteObject(font_bold);
        DeleteObject(font_meta);
        DeleteObject(font_hdr);

        result
    }
}

/// 获取当前光标屏幕坐标（用于右键/快捷菜单定位）。
pub fn cursor_screen_pos() -> (i32, i32) {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}
