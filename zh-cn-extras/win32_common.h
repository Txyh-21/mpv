/*
 * win32_common.h — Shared Win32 helpers for mpv-zh-CN native helper executables
 * (mpv-open-dialog.c, mpv-updater-gui.c, mpv-ai-sub.c).
 *
 * Feature macros (define before including if needed):
 *   MPV_WIN32_COMMON_UI   - Win11 Fluent light palette, double-buffered rounded
 *                           button drawing, hover/press subclassing, UI font
 *   MPV_WIN32_COMMON_NET  - Windows system proxy detection, WinHTTP TLS setup,
 *                           hidden child-process stdout capture
 */

#ifndef MPV_WIN32_COMMON_H
#define MPV_WIN32_COMMON_H

#ifndef UNICODE
#define UNICODE
#endif
#ifndef _UNICODE
#define _UNICODE
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0601
#endif
#ifndef _WIN32_IE
#define _WIN32_IE 0x0700
#endif

#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

#ifdef MPV_WIN32_COMMON_UI
#include <commctrl.h>
#endif

#ifdef MPV_WIN32_COMMON_NET
#include <winhttp.h>
#endif

#ifndef WM_DPICHANGED
#define WM_DPICHANGED 0x02E0
#endif
#ifndef WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2
#define WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 0x00000800
#endif
#ifndef WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3
#define WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3 0x00002000
#endif
#ifndef DWMWA_WINDOW_CORNER_PREFERENCE
#define DWMWA_WINDOW_CORNER_PREFERENCE 33
#endif
#ifndef DWMWCP_ROUND
#define DWMWCP_ROUND 2
#endif

/* ============================================================================
 * DPI Awareness, Window Corners & Owner Positioning
 * ========================================================================== */

typedef BOOL (WINAPI *PFN_Win32SetProcessDpiAwarenessContext)(HANDLE);
typedef HRESULT (WINAPI *PFN_Win32SetProcessDpiAwareness)(int);
typedef BOOL (WINAPI *PFN_Win32SetProcessDPIAware)(void);
typedef UINT (WINAPI *PFN_Win32GetDpiForWindow)(HWND);
typedef HRESULT (WINAPI *PFN_Win32DwmSetWindowAttribute)(HWND, DWORD, LPCVOID, DWORD);

static inline PFN_Win32GetDpiForWindow win32_get_dpi_for_window_fn(void)
{
    static PFN_Win32GetDpiForWindow fn = NULL;
    static BOOL initialized = FALSE;
    if (!initialized) {
        initialized = TRUE;
        HMODULE user32 = GetModuleHandleW(L"user32.dll");
        if (user32)
            fn = (PFN_Win32GetDpiForWindow)(void *)GetProcAddress(user32, "GetDpiForWindow");
    }
    return fn;
}

static inline void win32_enable_dpi_awareness(void)
{
    HMODULE user32 = GetModuleHandleW(L"user32.dll");
    if (user32) {
        PFN_Win32SetProcessDpiAwarenessContext pSetCtx =
            (PFN_Win32SetProcessDpiAwarenessContext)(void *)GetProcAddress(
                user32, "SetProcessDpiAwarenessContext");
        if (pSetCtx) {
            if (pSetCtx((HANDLE)(intptr_t)-4)) /* PER_MONITOR_AWARE_V2 */
                return;
            if (pSetCtx((HANDLE)(intptr_t)-3)) /* PER_MONITOR_AWARE */
                return;
        }
    }

    HMODULE shcore = LoadLibraryW(L"shcore.dll");
    if (shcore) {
        PFN_Win32SetProcessDpiAwareness pSetAw =
            (PFN_Win32SetProcessDpiAwareness)(void *)GetProcAddress(
                shcore, "SetProcessDpiAwareness");
        if (pSetAw) {
            HRESULT hr = pSetAw(2); /* PROCESS_PER_MONITOR_DPI_AWARE */
            if (SUCCEEDED(hr) || hr == E_ACCESSDENIED) {
                FreeLibrary(shcore);
                return;
            }
        }
        FreeLibrary(shcore);
    }

    if (user32) {
        PFN_Win32SetProcessDPIAware pSetAware =
            (PFN_Win32SetProcessDPIAware)(void *)GetProcAddress(
                user32, "SetProcessDPIAware");
        if (pSetAware)
            pSetAware();
    }
}

static inline UINT win32_query_window_dpi(HWND hwnd)
{
    PFN_Win32GetDpiForWindow fn = win32_get_dpi_for_window_fn();
    if (fn && hwnd) {
        UINT d = fn(hwnd);
        if (d > 0)
            return d;
    }
    HDC hdc = GetDC(hwnd);
    if (hdc) {
        int d = GetDeviceCaps(hdc, LOGPIXELSY);
        ReleaseDC(hwnd, hdc);
        if (d > 0)
            return (UINT)d;
    }
    return 96;
}

static inline int win32_dpi_scale(int px, UINT dpi)
{
    return MulDiv(px, (int)dpi, 96);
}

static inline void win32_enable_rounded_corners(HWND hwnd)
{
    HMODULE dwmapi = LoadLibraryW(L"dwmapi.dll");
    if (!dwmapi)
        return;
    PFN_Win32DwmSetWindowAttribute pfn =
        (PFN_Win32DwmSetWindowAttribute)(void *)GetProcAddress(dwmapi, "DwmSetWindowAttribute");
    if (pfn) {
        DWORD pref = DWMWCP_ROUND;
        pfn(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref, sizeof(pref));
    }
    FreeLibrary(dwmapi);
}

static inline HWND win32_parse_owner_hwnd(const WCHAR *arg)
{
    if (!arg || !arg[0])
        return NULL;
    unsigned long long val = _wcstoui64(arg, NULL, 10);
    if (val == 0)
        return NULL;
    HWND candidate = (HWND)(uintptr_t)val;
    return IsWindow(candidate) ? candidate : NULL;
}

static inline BOOL win32_calc_centered_pos(HWND owner, int win_w, int win_h,
                                           int *out_x, int *out_y)
{
    RECT owner_rc;
    BOOL has_owner = (owner && IsWindow(owner) && !IsIconic(owner) &&
                      GetWindowRect(owner, &owner_rc));
    HMONITOR mon = NULL;
    if (has_owner) {
        mon = MonitorFromRect(&owner_rc, MONITOR_DEFAULTTONEAREST);
    } else {
        POINT pt = { 0, 0 };
        GetCursorPos(&pt);
        mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    }

    MONITORINFO mi;
    mi.cbSize = sizeof(mi);
    if (!GetMonitorInfoW(mon, &mi)) {
        *out_x = (GetSystemMetrics(SM_CXSCREEN) - win_w) / 2;
        *out_y = (GetSystemMetrics(SM_CYSCREEN) - win_h) / 2;
        return FALSE;
    }

    int x, y;
    if (has_owner) {
        x = owner_rc.left + ((owner_rc.right - owner_rc.left) - win_w) / 2;
        y = owner_rc.top + ((owner_rc.bottom - owner_rc.top) - win_h) / 2;
    } else {
        x = mi.rcWork.left + ((mi.rcWork.right - mi.rcWork.left) - win_w) / 2;
        y = mi.rcWork.top + ((mi.rcWork.bottom - mi.rcWork.top) - win_h) / 2;
    }

    if (x + win_w > mi.rcWork.right)
        x = mi.rcWork.right - win_w;
    if (x < mi.rcWork.left)
        x = mi.rcWork.left;
    if (y + win_h > mi.rcWork.bottom)
        y = mi.rcWork.bottom - win_h;
    if (y < mi.rcWork.top)
        y = mi.rcWork.top;

    *out_x = x;
    *out_y = y;
    return TRUE;
}

/* ============================================================================
 * String, Encoding, Stdout & Filesystem Helpers
 * ========================================================================== */

static inline void win32_trim_utf8(char *s)
{
    if (!s)
        return;
    size_t len = strlen(s);
    while (len > 0 && (s[len - 1] == ' ' || s[len - 1] == '\t' || s[len - 1] == '\r' || s[len - 1] == '\n'))
        s[--len] = '\0';
    size_t start = 0;
    while (s[start] == ' ' || s[start] == '\t' || s[start] == '\r' || s[start] == '\n')
        start++;
    if (start > 0)
        memmove(s, s + start, len - start + 1);
}

static inline void win32_trim_wide(WCHAR *s)
{
    if (!s)
        return;
    size_t len = wcslen(s);
    while (len > 0 && (s[len - 1] == L' ' || s[len - 1] == L'\t' || s[len - 1] == L'\r' || s[len - 1] == L'\n'))
        s[--len] = L'\0';
    size_t start = 0;
    while (s[start] == L' ' || s[start] == L'\t' || s[start] == L'\r' || s[start] == L'\n')
        start++;
    if (start > 0)
        memmove(s, s + start, (len - start + 1) * sizeof(WCHAR));
}

static inline BOOL win32_starts_with_icase_w(const WCHAR *s, const WCHAR *prefix)
{
    if (!s || !prefix)
        return FALSE;
    return _wcsnicmp(s, prefix, wcslen(prefix)) == 0;
}

static inline void win32_strip_trailing_slashes_w(WCHAR *s)
{
    if (!s)
        return;
    size_t len = wcslen(s);
    while (len > 0 && (s[len - 1] == L'\\' || s[len - 1] == L'/')) {
        if (len == 3 && s[1] == L':')
            break;
        s[--len] = L'\0';
    }
}

static inline BOOL win32_utf8_to_wide_buf(const char *src, WCHAR *dst, size_t dst_count)
{
    if (!dst || dst_count == 0)
        return FALSE;
    dst[0] = L'\0';
    if (!src || !src[0])
        return TRUE;
    int n = MultiByteToWideChar(CP_UTF8, 0, src, -1, dst, (int)dst_count);
    if (n <= 0) {
        dst[0] = L'\0';
        return FALSE;
    }
    return TRUE;
}

static inline BOOL win32_wide_to_utf8_buf(const WCHAR *src, char *dst, size_t dst_size)
{
    if (!dst || dst_size == 0)
        return FALSE;
    dst[0] = '\0';
    if (!src || !src[0])
        return TRUE;
    int n = WideCharToMultiByte(CP_UTF8, 0, src, -1, dst, (int)dst_size, NULL, NULL);
    if (n <= 0) {
        dst[0] = '\0';
        return FALSE;
    }
    return TRUE;
}

static inline WCHAR *win32_utf8_to_wide_alloc(const char *s)
{
    if (!s)
        return NULL;
    int len = MultiByteToWideChar(CP_UTF8, 0, s, -1, NULL, 0);
    if (len <= 0)
        return NULL;
    WCHAR *out = (WCHAR *)malloc((size_t)len * sizeof(WCHAR));
    if (!out)
        return NULL;
    MultiByteToWideChar(CP_UTF8, 0, s, -1, out, len);
    return out;
}

static inline char *win32_wide_to_utf8_alloc(const WCHAR *ws)
{
    if (!ws)
        return NULL;
    int len = WideCharToMultiByte(CP_UTF8, 0, ws, -1, NULL, 0, NULL, NULL);
    if (len <= 0)
        return NULL;
    char *out = (char *)malloc((size_t)len);
    if (!out)
        return NULL;
    WideCharToMultiByte(CP_UTF8, 0, ws, -1, out, len, NULL, NULL);
    return out;
}

static inline BOOL win32_write_all(HANDLE h, const char *buf, DWORD len)
{
    DWORD total = 0;
    while (total < len) {
        DWORD written = 0;
        if (!WriteFile(h, buf + total, len - total, &written, NULL) || written == 0)
            return FALSE;
        total += written;
    }
    return TRUE;
}

static inline void win32_write_stdout_utf8(const char *s)
{
    if (!s || !s[0])
        return;
    HANDLE hOut = GetStdHandle(STD_OUTPUT_HANDLE);
    if (hOut && hOut != INVALID_HANDLE_VALUE) {
        win32_write_all(hOut, s, (DWORD)strlen(s));
    } else {
        fputs(s, stdout);
        fflush(stdout);
    }
}

static inline void win32_ensure_parent_dirs(const WCHAR *filepath)
{
    if (!filepath || !filepath[0])
        return;
    WCHAR buf[MAX_PATH * 4];
    wcsncpy(buf, filepath, (sizeof(buf) / sizeof(buf[0])) - 1);
    buf[(sizeof(buf) / sizeof(buf[0])) - 1] = L'\0';

    for (WCHAR *p = buf; *p; p++) {
        if (*p == L'/')
            *p = L'\\';
    }
    WCHAR *last_slash = wcsrchr(buf, L'\\');
    if (!last_slash)
        return;
    *last_slash = L'\0';

    for (WCHAR *p = buf; *p; p++) {
        if (*p == L'\\') {
            if (p == buf || (p - buf == 2 && buf[1] == L':'))
                continue;
            *p = L'\0';
            CreateDirectoryW(buf, NULL);
            *p = L'\\';
        }
    }
    CreateDirectoryW(buf, NULL);
}

static inline char *win32_read_file_wide(const WCHAR *path, size_t *out_len)
{
    if (out_len)
        *out_len = 0;
    if (!path || !path[0])
        return NULL;
    FILE *fp = _wfopen(path, L"rb");
    if (!fp)
        return NULL;
    if (fseek(fp, 0, SEEK_END) != 0) {
        fclose(fp);
        return NULL;
    }
    long sz = ftell(fp);
    if (sz < 0 || sz > 64 * 1024 * 1024) {
        fclose(fp);
        return NULL;
    }
    fseek(fp, 0, SEEK_SET);
    char *buf = (char *)malloc((size_t)sz + 1);
    if (!buf) {
        fclose(fp);
        return NULL;
    }
    size_t n = fread(buf, 1, (size_t)sz, fp);
    fclose(fp);
    buf[n] = '\0';
    if (out_len)
        *out_len = n;
    return buf;
}

/* ============================================================================
 * Win11 Fluent Light UI Helpers (opt-in via MPV_WIN32_COMMON_UI)
 * ========================================================================== */

#ifdef MPV_WIN32_COMMON_UI

#define CLR_BG            RGB(243, 243, 243)
#define CLR_TEXT          RGB(31, 31, 31)
#define CLR_TEXT_MUTED    RGB(102, 102, 102)
#define CLR_OK            RGB(16, 124, 16)
#define CLR_ERR           RGB(196, 43, 28)
#define CLR_PRIMARY       RGB(0, 103, 192)
#define CLR_PRIMARY_HOV   RGB(25, 117, 197)
#define CLR_PRIMARY_PRS   RGB(0, 90, 158)
#define CLR_PRIMARY_DIS   RGB(204, 204, 204)
#define CLR_SEC_BG        RGB(255, 255, 255)
#define CLR_SEC_HOV       RGB(249, 249, 249)
#define CLR_SEC_PRS       RGB(237, 237, 237)
#define CLR_SEC_DIS       RGB(245, 245, 245)
#define CLR_SEC_BD        RGB(214, 214, 214)
#define CLR_SEC_BD_HOV    RGB(191, 191, 191)
#define CLR_SEC_BD_PRS    RGB(176, 176, 176)
#define CLR_SEC_TEXT_DIS  RGB(158, 158, 158)
#define CLR_CHK_BD        RGB(134, 134, 134)
#define CLR_CHK_BD_HOV    RGB(92, 92, 92)
#define CLR_CHK_BD_DIS    RGB(189, 189, 189)

typedef struct {
    BOOL hover;
    BOOL pressed;
} Win32CtrlState;

static inline HFONT win32_create_ui_font(int px_at_96, UINT dpi)
{
    return CreateFontW(-MulDiv(px_at_96, (int)dpi, 96), 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                       DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                       CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_DONTCARE,
                       L"Microsoft YaHei UI");
}

static inline void win32_draw_rounded_button(const DRAWITEMSTRUCT *dis, BOOL primary,
                                             const Win32CtrlState *st,
                                             HBRUSH bg_brush, HFONT font, UINT dpi)
{
    RECT rc = dis->rcItem;
    int w = rc.right - rc.left;
    int h = rc.bottom - rc.top;
    if (w <= 0 || h <= 0)
        return;

    HDC mem = CreateCompatibleDC(dis->hDC);
    HBITMAP bmp = CreateCompatibleBitmap(dis->hDC, w, h);
    HBITMAP old_bmp = (HBITMAP)SelectObject(mem, bmp);

    RECT local = { 0, 0, w, h };
    FillRect(mem, &local, bg_brush);

    BOOL disabled = (dis->itemState & ODS_DISABLED) != 0;
    BOOL pressed = !disabled && ((dis->itemState & ODS_SELECTED) != 0 || (st && st->pressed));
    BOOL hover = !disabled && !pressed && (st && st->hover);

    COLORREF fill, border, text_clr;
    if (primary) {
        if (disabled) {
            fill = border = CLR_PRIMARY_DIS;
            text_clr = CLR_TEXT_MUTED;
        } else if (pressed) {
            fill = border = CLR_PRIMARY_PRS;
            text_clr = RGB(255, 255, 255);
        } else if (hover) {
            fill = border = CLR_PRIMARY_HOV;
            text_clr = RGB(255, 255, 255);
        } else {
            fill = border = CLR_PRIMARY;
            text_clr = RGB(255, 255, 255);
        }
    } else {
        if (disabled) {
            fill = CLR_SEC_DIS;
            border = CLR_SEC_BD;
            text_clr = CLR_SEC_TEXT_DIS;
        } else if (pressed) {
            fill = CLR_SEC_PRS;
            border = CLR_SEC_BD_PRS;
            text_clr = CLR_TEXT;
        } else if (hover) {
            fill = CLR_SEC_HOV;
            border = CLR_SEC_BD_HOV;
            text_clr = CLR_TEXT;
        } else {
            fill = CLR_SEC_BG;
            border = CLR_SEC_BD;
            text_clr = CLR_TEXT;
        }
    }

    int rad_diam = win32_dpi_scale(12, dpi);
    HPEN pen = CreatePen(PS_SOLID, 1, border);
    HBRUSH brush = CreateSolidBrush(fill);
    HPEN old_pen = (HPEN)SelectObject(mem, pen);
    HBRUSH old_brush = (HBRUSH)SelectObject(mem, brush);

    RoundRect(mem, 0, 0, w, h, rad_diam, rad_diam);

    SelectObject(mem, old_pen);
    SelectObject(mem, old_brush);
    DeleteObject(pen);
    DeleteObject(brush);

    WCHAR text[128] = {0};
    GetWindowTextW(dis->hwndItem, text, (int)(sizeof(text) / sizeof(text[0])) - 1);

    HFONT old_font = (HFONT)SelectObject(mem, font);
    SetBkMode(mem, TRANSPARENT);
    SetTextColor(mem, text_clr);
    DrawTextW(mem, text, -1, &local, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(mem, old_font);

    if ((dis->itemState & ODS_FOCUS) && !(dis->itemState & ODS_NOFOCUSRECT) && !disabled) {
        int pad = win32_dpi_scale(3, dpi);
        RECT frc = { pad, pad, w - pad, h - pad };
        DrawFocusRect(mem, &frc);
    }

    BitBlt(dis->hDC, rc.left, rc.top, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp);
    DeleteDC(mem);
}

static LRESULT CALLBACK win32_ctrl_subclass_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp,
                                                 UINT_PTR uid, DWORD_PTR ref_data)
{
    Win32CtrlState *st = (Win32CtrlState *)ref_data;
    switch (msg) {
    case WM_MOUSEMOVE:
        if (st && !st->hover) {
            st->hover = TRUE;
            TRACKMOUSEEVENT tme;
            tme.cbSize = sizeof(tme);
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            tme.dwHoverTime = 0;
            TrackMouseEvent(&tme);
            InvalidateRect(hwnd, NULL, FALSE);
        }
        break;
    case WM_MOUSELEAVE:
        if (st) {
            st->hover = FALSE;
            st->pressed = FALSE;
            InvalidateRect(hwnd, NULL, FALSE);
        }
        break;
    case WM_LBUTTONDOWN:
        if (st) {
            st->pressed = TRUE;
            InvalidateRect(hwnd, NULL, FALSE);
        }
        break;
    case WM_LBUTTONUP:
    case WM_CAPTURECHANGED:
        if (st && st->pressed) {
            st->pressed = FALSE;
            InvalidateRect(hwnd, NULL, FALSE);
        }
        break;
    case WM_SETCURSOR:
        if (IsWindowEnabled(hwnd)) {
            SetCursor(LoadCursorW(NULL, IDC_HAND));
            return TRUE;
        }
        break;
    case WM_NCDESTROY:
        RemoveWindowSubclass(hwnd, win32_ctrl_subclass_proc, uid);
        break;
    }
    return DefSubclassProc(hwnd, msg, wp, lp);
}

#endif /* MPV_WIN32_COMMON_UI */

/* ============================================================================
 * Windows Proxy, WinHTTP TLS & Hidden Command Capture (MPV_WIN32_COMMON_NET)
 * ========================================================================== */

#ifdef MPV_WIN32_COMMON_NET

static inline BOOL win32_read_system_proxy(WCHAR *out, size_t out_count)
{
    if (!out || out_count == 0)
        return FALSE;
    out[0] = L'\0';

    WCHAR server[1024];
    server[0] = L'\0';

    WINHTTP_CURRENT_USER_IE_PROXY_CONFIG ie_cfg;
    memset(&ie_cfg, 0, sizeof(ie_cfg));
    if (WinHttpGetIEProxyConfigForCurrentUser(&ie_cfg)) {
        if (ie_cfg.lpszProxy && ie_cfg.lpszProxy[0]) {
            wcsncpy(server, ie_cfg.lpszProxy, (sizeof(server) / sizeof(server[0])) - 1);
            server[(sizeof(server) / sizeof(server[0])) - 1] = L'\0';
        }
        if (ie_cfg.lpszAutoConfigUrl) GlobalFree(ie_cfg.lpszAutoConfigUrl);
        if (ie_cfg.lpszProxy) GlobalFree(ie_cfg.lpszProxy);
        if (ie_cfg.lpszProxyBypass) GlobalFree(ie_cfg.lpszProxyBypass);
    }

    if (server[0] == L'\0') {
        HKEY hKey = NULL;
        if (RegOpenKeyExW(HKEY_CURRENT_USER,
                          L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
                          0, KEY_READ, &hKey) == ERROR_SUCCESS) {
            DWORD enable = 0, sz = sizeof(enable), type = 0;
            if (RegQueryValueExW(hKey, L"ProxyEnable", NULL, &type, (LPBYTE)&enable, &sz) == ERROR_SUCCESS &&
                type == REG_DWORD && enable != 0) {
                sz = sizeof(server) - sizeof(WCHAR);
                type = 0;
                if (RegQueryValueExW(hKey, L"ProxyServer", NULL, &type, (LPBYTE)server, &sz) == ERROR_SUCCESS &&
                    (type == REG_SZ || type == REG_EXPAND_SZ)) {
                    server[sz / sizeof(WCHAR)] = L'\0';
                }
            }
            RegCloseKey(hKey);
        }
    }

    win32_trim_wide(server);
    if (server[0] == L'\0')
        return FALSE;

    WCHAR chosen[512];
    chosen[0] = L'\0';
    BOOL is_socks = FALSE;
    const WCHAR *found = wcsstr(server, L"https=");
    if (found) {
        found += 6;
    } else if ((found = wcsstr(server, L"http=")) != NULL) {
        found += 5;
    } else if ((found = wcsstr(server, L"socks=")) != NULL ||
               (found = wcsstr(server, L"SOCKS=")) != NULL) {
        found += 6;
        is_socks = TRUE;
    }

    if (found) {
        size_t i = 0;
        while (found[i] && found[i] != L';' && i + 1 < (sizeof(chosen) / sizeof(chosen[0]))) {
            chosen[i] = found[i];
            i++;
        }
        chosen[i] = L'\0';
    } else {
        wcsncpy(chosen, server, (sizeof(chosen) / sizeof(chosen[0])) - 1);
        chosen[(sizeof(chosen) / sizeof(chosen[0])) - 1] = L'\0';
    }

    win32_trim_wide(chosen);
    if (chosen[0] == L'\0')
        return FALSE;

    if (is_socks && !win32_starts_with_icase_w(chosen, L"socks")) {
        _snwprintf(out, out_count, L"socks5h://%s", chosen);
        out[out_count - 1] = L'\0';
    } else {
        wcsncpy(out, chosen, out_count - 1);
        out[out_count - 1] = L'\0';
    }
    return TRUE;
}

static inline BOOL win32_is_socks_proxy_w(const WCHAR *proxy)
{
    return proxy && win32_starts_with_icase_w(proxy, L"socks");
}

static inline void win32_strip_proxy_scheme_for_winhttp(const WCHAR *src, WCHAR *dst, size_t dst_count)
{
    const WCHAR *p = src ? src : L"";
    if (win32_starts_with_icase_w(p, L"https://"))
        p += 8;
    else if (win32_starts_with_icase_w(p, L"http://"))
        p += 7;
    wcsncpy(dst, p, dst_count - 1);
    dst[dst_count - 1] = L'\0';
    win32_strip_trailing_slashes_w(dst);
}

static inline void win32_set_winhttp_tls(HINTERNET hSession)
{
    DWORD protos_12_13 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
    if (!WinHttpSetOption(hSession, WINHTTP_OPTION_SECURE_PROTOCOLS, &protos_12_13, sizeof(protos_12_13))) {
        DWORD protos_12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        WinHttpSetOption(hSession, WINHTTP_OPTION_SECURE_PROTOCOLS, &protos_12, sizeof(protos_12));
    }
}

static inline BOOL win32_run_hidden_cmd_capture(WCHAR *cmd, DWORD timeout_ms, BOOL merge_stderr,
                                                char **out_buf, size_t *out_len, DWORD *out_exit_code)
{
    if (out_buf) *out_buf = NULL;
    if (out_len) *out_len = 0;
    if (out_exit_code) *out_exit_code = 1;

    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;

    HANDLE hRead = NULL, hWrite = NULL;
    if (!CreatePipe(&hRead, &hWrite, &sa, 0))
        return FALSE;
    SetHandleInformation(hRead, HANDLE_FLAG_INHERIT, 0);

    STARTUPINFOW si;
    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
    si.wShowWindow = SW_HIDE;
    si.hStdOutput = hWrite;
    si.hStdError = merge_stderr ? hWrite : NULL;
    si.hStdInput = NULL;

    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));

    BOOL ok = CreateProcessW(NULL, cmd, NULL, NULL, TRUE, CREATE_NO_WINDOW, NULL, NULL, &si, &pi);
    CloseHandle(hWrite);
    if (!ok) {
        CloseHandle(hRead);
        return FALSE;
    }

    size_t cap = 4096;
    size_t len = 0;
    char *buf = (char *)malloc(cap);
    if (buf) {
        char chunk[4096];
        DWORD got = 0;
        while (ReadFile(hRead, chunk, sizeof(chunk), &got, NULL) && got > 0) {
            if (len + got + 1 > cap) {
                size_t new_cap = cap * 2;
                while (new_cap < len + got + 1)
                    new_cap *= 2;
                char *nb = (char *)realloc(buf, new_cap);
                if (!nb)
                    break;
                buf = nb;
                cap = new_cap;
            }
            memcpy(buf + len, chunk, got);
            len += got;
        }
        buf[len] = '\0';
    }
    CloseHandle(hRead);

    WaitForSingleObject(pi.hProcess, timeout_ms);
    DWORD exit_code = 1;
    GetExitCodeProcess(pi.hProcess, &exit_code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);

    if (out_exit_code) *out_exit_code = exit_code;
    if (out_buf) {
        *out_buf = buf;
    } else {
        free(buf);
    }
    if (out_len) *out_len = len;
    return buf != NULL;
}

#endif /* MPV_WIN32_COMMON_NET */

#endif /* MPV_WIN32_COMMON_H */
