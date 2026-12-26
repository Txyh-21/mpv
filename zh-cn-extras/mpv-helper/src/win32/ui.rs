//! Win11 Fluent light palette, double-buffered owner-drawn rounded buttons,
//! Win11 checkbox, rounded progress bar, hover/press subclassing, and RAII GDI handles.

use std::cell::Cell;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawFocusRect, DrawTextW, ExtCreatePen, FillRect, InvalidateRect,
    Polyline, RoundRect, SelectObject, SetBkMode, SetTextColor, BS_SOLID, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_NORMAL, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN,
    LOGBRUSH, OUT_DEFAULT_PRECIS, PS_ENDCAP_ROUND, PS_GEOMETRIC, PS_JOIN_ROUND, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED, WM_MOUSELEAVE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowTextW, LoadCursorW, SetCursor, IDC_HAND, WM_CAPTURECHANGED, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_SETCURSOR,
};

use super::{dpi_scale, to_wide};

#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

// Win11 Fluent Light Palette
pub const CLR_BG: COLORREF = rgb(243, 243, 243);
pub const CLR_TEXT: COLORREF = rgb(27, 27, 27);
pub const CLR_TEXT_MUTED: COLORREF = rgb(95, 95, 95);
pub const CLR_OK: COLORREF = rgb(16, 124, 16);
pub const CLR_ERR: COLORREF = rgb(196, 43, 28);

pub const CLR_PRIMARY: COLORREF = rgb(0, 103, 192);
pub const CLR_PRIMARY_HOV: COLORREF = rgb(25, 117, 197);
pub const CLR_PRIMARY_PRS: COLORREF = rgb(0, 90, 158);
pub const CLR_PRIMARY_DIS: COLORREF = rgb(204, 204, 204);

pub const CLR_SEC_BG: COLORREF = rgb(255, 255, 255);
pub const CLR_SEC_HOV: COLORREF = rgb(249, 249, 249);
pub const CLR_SEC_PRS: COLORREF = rgb(242, 242, 242);
pub const CLR_SEC_DIS: COLORREF = rgb(245, 245, 245);
pub const CLR_SEC_BD: COLORREF = rgb(208, 208, 208);
pub const CLR_SEC_BD_HOV: COLORREF = rgb(180, 180, 180);
pub const CLR_SEC_BD_PRS: COLORREF = rgb(192, 192, 192);
pub const CLR_SEC_TEXT_DIS: COLORREF = rgb(154, 154, 154);

pub const CLR_CHK_BD: COLORREF = rgb(134, 134, 134);
pub const CLR_CHK_BD_HOV: COLORREF = rgb(70, 70, 70);
pub const CLR_CHK_BD_DIS: COLORREF = rgb(198, 198, 198);

pub const CLR_PROG_TRACK: COLORREF = rgb(224, 224, 224);

/// RAII wrapper for GDI objects (`HFONT`, `HBRUSH`, `HPEN`, `HBITMAP`).
pub struct OwnedGdi(pub HGDIOBJ);

impl OwnedGdi {
    pub fn font(pt_size: i32, dpi: u32) -> Self {
        let face = to_wide("Microsoft YaHei UI");
        let h = unsafe {
            CreateFontW(
                -dpi_scale(pt_size, dpi),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_SWISS) as u32,
                face.as_ptr(),
            )
        };
        Self(h as HGDIOBJ)
    }

    pub fn solid_brush(color: COLORREF) -> Self {
        Self(unsafe { CreateSolidBrush(color) as HGDIOBJ })
    }

    #[inline]
    pub fn as_font(&self) -> HFONT {
        self.0 as HFONT
    }

    #[inline]
    pub fn as_brush(&self) -> HBRUSH {
        self.0 as HBRUSH
    }
}

impl Drop for OwnedGdi {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DeleteObject(self.0);
            }
            self.0 = null_mut();
        }
    }
}

#[derive(Default)]
pub struct CtrlState {
    pub hover: Cell<bool>,
    pub pressed: Cell<bool>,
}

pub unsafe extern "system" fn ctrl_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    subclass_id: usize,
    ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(ctrl_subclass_proc), subclass_id);
        return DefSubclassProc(hwnd, msg, wp, lp);
    }
    if msg == WM_SETCURSOR && IsWindowEnabled(hwnd) != 0 {
        SetCursor(LoadCursorW(null_mut(), IDC_HAND));
        return 1;
    }
    let st_ptr = ref_data as *const CtrlState;
    if !st_ptr.is_null() {
        let st = &*st_ptr;
        match msg {
            WM_MOUSEMOVE => {
                if !st.hover.get() {
                    st.hover.set(true);
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            WM_MOUSELEAVE => {
                st.hover.set(false);
                st.pressed.set(false);
                InvalidateRect(hwnd, null(), 0);
            }
            WM_LBUTTONDOWN => {
                st.pressed.set(true);
                InvalidateRect(hwnd, null(), 0);
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                if st.pressed.get() {
                    st.pressed.set(false);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            _ => {}
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

pub unsafe fn attach_hover_subclass(hwnd: HWND, id: usize, st: *const CtrlState) {
    SetWindowSubclass(hwnd, Some(ctrl_subclass_proc), id, st as usize);
}

#[inline]
fn mul_div(n: i32, num: i32, den: i32) -> i32 {
    if den == 0 {
        return 0;
    }
    let prod = n as i64 * num as i64;
    let half = (den as i64).abs() / 2;
    let rounded = if (prod >= 0) == (den > 0) {
        prod + half
    } else {
        prod - half
    };
    (rounded / den as i64) as i32
}

pub unsafe fn draw_rounded_button(
    dis: &DRAWITEMSTRUCT,
    primary: bool,
    st: Option<&CtrlState>,
    bg_brush: HBRUSH,
    font: HFONT,
    dpi: u32,
) {
    let rc = dis.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let mem: HDC = CreateCompatibleDC(dis.hDC);
    let bmp: HBITMAP = CreateCompatibleBitmap(dis.hDC, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let local = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    FillRect(mem, &local, bg_brush);

    let disabled = (dis.itemState & ODS_DISABLED) != 0;
    let pressed =
        !disabled && ((dis.itemState & ODS_SELECTED) != 0 || st.is_some_and(|s| s.pressed.get()));
    let hover = !disabled && !pressed && st.is_some_and(|s| s.hover.get());

    let (fill, border, text_clr) = if primary {
        if disabled {
            (CLR_PRIMARY_DIS, CLR_PRIMARY_DIS, CLR_TEXT_MUTED)
        } else if pressed {
            (CLR_PRIMARY_PRS, CLR_PRIMARY_PRS, rgb(255, 255, 255))
        } else if hover {
            (CLR_PRIMARY_HOV, CLR_PRIMARY_HOV, rgb(255, 255, 255))
        } else {
            (CLR_PRIMARY, CLR_PRIMARY, rgb(255, 255, 255))
        }
    } else if disabled {
        (CLR_SEC_DIS, CLR_SEC_BD, CLR_SEC_TEXT_DIS)
    } else if pressed {
        (CLR_SEC_PRS, CLR_SEC_BD_PRS, CLR_TEXT)
    } else if hover {
        (CLR_SEC_HOV, CLR_SEC_BD_HOV, CLR_TEXT)
    } else {
        (CLR_SEC_BG, CLR_SEC_BD, CLR_TEXT)
    };

    let rad = dpi_scale(12, dpi);
    let pen: HPEN = CreatePen(PS_SOLID as i32, 1, border);
    let brush: HBRUSH = CreateSolidBrush(fill);
    let old_pen = SelectObject(mem, pen as HGDIOBJ);
    let old_brush = SelectObject(mem, brush as HGDIOBJ);

    RoundRect(mem, 0, 0, w, h, rad, rad);

    SelectObject(mem, old_pen);
    SelectObject(mem, old_brush);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(brush as HGDIOBJ);

    let mut text = [0u16; 128];
    let tlen = GetWindowTextW(dis.hwndItem, text.as_mut_ptr(), text.len() as i32);

    let old_font = SelectObject(mem, font as HGDIOBJ);
    SetBkMode(mem, TRANSPARENT as i32);
    SetTextColor(mem, text_clr);
    let mut trc = local;
    DrawTextW(
        mem,
        text.as_ptr(),
        tlen,
        &mut trc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(mem, old_font);

    if (dis.itemState & ODS_FOCUS) != 0 && (dis.itemState & ODS_NOFOCUSRECT) == 0 && !disabled {
        let inset = dpi_scale(3, dpi).max(2);
        let mut frc = RECT {
            left: inset,
            top: inset,
            right: (w - inset).max(inset + 1),
            bottom: (h - inset).max(inset + 1),
        };
        DrawFocusRect(mem, &mut frc);
    }

    BitBlt(dis.hDC, rc.left, rc.top, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
}

pub unsafe fn draw_win11_checkbox(
    dis: &DRAWITEMSTRUCT,
    checked: bool,
    st: &CtrlState,
    bg_brush: HBRUSH,
    font: HFONT,
    dpi: u32,
) {
    let rc = dis.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let mem: HDC = CreateCompatibleDC(dis.hDC);
    let bmp: HBITMAP = CreateCompatibleBitmap(dis.hDC, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let local = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    FillRect(mem, &local, bg_brush);

    let disabled = (dis.itemState & ODS_DISABLED) != 0;
    let pressed = !disabled && ((dis.itemState & ODS_SELECTED) != 0 || st.pressed.get());
    let hover = !disabled && !pressed && st.hover.get();

    let box_sz = dpi_scale(18, dpi);
    let box_x = 1;
    let box_y = (h - box_sz) / 2;
    let box_diam = dpi_scale(6, dpi);

    let (fill, border) = if checked {
        let c = if disabled {
            CLR_PRIMARY_DIS
        } else if pressed {
            CLR_PRIMARY_PRS
        } else if hover {
            CLR_PRIMARY_HOV
        } else {
            CLR_PRIMARY
        };
        (c, c)
    } else if disabled {
        (CLR_SEC_DIS, CLR_CHK_BD_DIS)
    } else if pressed {
        (rgb(229, 229, 229), CLR_CHK_BD_HOV)
    } else if hover {
        (rgb(248, 248, 248), CLR_CHK_BD_HOV)
    } else {
        (CLR_SEC_BG, CLR_CHK_BD)
    };

    let pen = CreatePen(PS_SOLID as i32, 1, border);
    let brush = CreateSolidBrush(fill);
    let old_pen = SelectObject(mem, pen as HGDIOBJ);
    let old_brush = SelectObject(mem, brush as HGDIOBJ);
    RoundRect(mem, box_x, box_y, box_x + box_sz, box_y + box_sz, box_diam, box_diam);
    SelectObject(mem, old_pen);
    SelectObject(mem, old_brush);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(brush as HGDIOBJ);

    if checked {
        let lb = LOGBRUSH {
            lbStyle: BS_SOLID,
            lbColor: if disabled { CLR_TEXT_MUTED } else { rgb(255, 255, 255) },
            lbHatch: 0,
        };
        let stroke_w = dpi_scale(2, dpi).max(1) as u32;
        let chk_pen = ExtCreatePen(
            (PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND) as u32,
            stroke_w,
            &lb,
            0,
            null(),
        );
        if !chk_pen.is_null() {
            let op = SelectObject(mem, chk_pen as HGDIOBJ);
            let pts = [
                POINT {
                    x: box_x + mul_div(box_sz, 24, 100),
                    y: box_y + mul_div(box_sz, 52, 100),
                },
                POINT {
                    x: box_x + mul_div(box_sz, 43, 100),
                    y: box_y + mul_div(box_sz, 71, 100),
                },
                POINT {
                    x: box_x + mul_div(box_sz, 76, 100),
                    y: box_y + mul_div(box_sz, 31, 100),
                },
            ];
            Polyline(mem, pts.as_ptr(), 3);
            SelectObject(mem, op);
            DeleteObject(chk_pen as HGDIOBJ);
        }
    }

    let mut text = [0u16; 128];
    let tlen = GetWindowTextW(dis.hwndItem, text.as_mut_ptr(), text.len() as i32);

    let mut trc = RECT {
        left: box_x + box_sz + dpi_scale(8, dpi),
        top: 0,
        right: w,
        bottom: h,
    };
    let old_font = SelectObject(mem, font as HGDIOBJ);
    SetBkMode(mem, TRANSPARENT as i32);
    SetTextColor(mem, if disabled { CLR_SEC_TEXT_DIS } else { CLR_TEXT });
    DrawTextW(
        mem,
        text.as_ptr(),
        tlen,
        &mut trc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(mem, old_font);

    if (dis.itemState & ODS_FOCUS) != 0 && (dis.itemState & ODS_NOFOCUSRECT) == 0 && !disabled {
        let mut frc = local;
        DrawFocusRect(mem, &mut frc);
    }

    BitBlt(dis.hDC, rc.left, rc.top, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
}

/// Draws a smooth rounded Win11 Fluent horizontal progress bar directly onto an HDC.
pub unsafe fn draw_rounded_progress_bar(hdc: HDC, rc: RECT, percent: u32, bg_brush: HBRUSH) {
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let local = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    FillRect(mem, &local, bg_brush);

    let rad = h;
    // Track
    let t_pen = CreatePen(PS_SOLID as i32, 1, CLR_PROG_TRACK);
    let t_brush = CreateSolidBrush(CLR_PROG_TRACK);
    let op = SelectObject(mem, t_pen as HGDIOBJ);
    let ob = SelectObject(mem, t_brush as HGDIOBJ);
    RoundRect(mem, 0, 0, w, h, rad, rad);
    SelectObject(mem, op);
    SelectObject(mem, ob);
    DeleteObject(t_pen as HGDIOBJ);
    DeleteObject(t_brush as HGDIOBJ);

    // Fill
    let pct = percent.min(100);
    if pct > 0 {
        let fill_w = ((w as u64 * pct as u64) / 100) as i32;
        let fill_w = fill_w.max(h.min(w));
        let f_pen = CreatePen(PS_SOLID as i32, 1, CLR_PRIMARY);
        let f_brush = CreateSolidBrush(CLR_PRIMARY);
        let op2 = SelectObject(mem, f_pen as HGDIOBJ);
        let ob2 = SelectObject(mem, f_brush as HGDIOBJ);
        RoundRect(mem, 0, 0, fill_w, h, rad, rad);
        SelectObject(mem, op2);
        SelectObject(mem, ob2);
        DeleteObject(f_pen as HGDIOBJ);
        DeleteObject(f_brush as HGDIOBJ);
    }

    BitBlt(hdc, rc.left, rc.top, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
}
