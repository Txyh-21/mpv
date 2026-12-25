/*
 * mpv-updater-gui.c — Lightweight native Win32 update checker & Win11-style dialog
 * for mpv 简体中文汉化版 (Txyh-21/mpv).
 *
 * Replaces the slow PowerShell + Add-Type (csc.exe) + WPF/XAML startup path with
 * an instant (<30ms) Per-Monitor V2 HiDPI native dialog and a non-blocking WinHTTP
 * redirect check (single request to /releases/latest, no HEAD size check, no API
 * rate-limit burn).
 *
 * Modes:
 *   GUI (default):
 *     mpv-updater-gui.exe [--install-dir <dir>] [--repo <owner/repo>] [--mpv-pid <pid>] [--owner-hwnd <hwnd>]
 *   Headless check (for updater.lua silent startup check):
 *     mpv-updater-gui.exe --check [--install-dir <dir>] [--repo <owner/repo>]
 *       Outputs UTF-8 single line to stdout:
 *         OK\t<latest_tag>\n        (exit 0)
 *         RATELIMIT\t<http_code>\n  (exit 2)
 *         ERROR\t<message>\n         (exit 1)
 *
 * Build (MinGW-w64):
 *   x86_64-w64-mingw32-gcc -O2 -s -mwindows -finput-charset=UTF-8 \
 *       -Wall -Wextra zh-cn-extras/mpv-updater-gui.c -o mpv-updater-gui.exe \
 *       -lwinhttp -lcomctl32 -lgdi32 -luser32 -lshell32 -ladvapi32
 */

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
#define _WIN32_IE 0x0600
#endif

#include <windows.h>
#include <windowsx.h>
#include <shellapi.h>
#include <winhttp.h>
#include <commctrl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wchar.h>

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

#define DEFAULT_REPO L"Txyh-21/mpv"
#define DEFAULT_INTERVAL_HOURS 24

#define IDC_LBL_VER   1001
#define IDC_CHK_PROXY 1002
#define IDC_BTN_CHECK IDOK
#define IDC_BTN_CLOSE IDCANCEL

#define WM_APP_CHECK_DONE (WM_APP + 1)

/* Colors matching Windows 11 Fluent light palette */
#define CLR_BG            RGB(243, 243, 243)
#define CLR_TEXT          RGB(31, 31, 31)
#define CLR_TEXT_MUTED    RGB(102, 102, 102)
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
    char auto_check[32];
    char check_interval_hours[32];
    BOOL use_proxy;
    char proxy_url[512];
} UpdaterConfig;

typedef enum {
    CHECK_OK = 0,
    CHECK_ERROR = 1,
    CHECK_RATELIMIT = 2
} CheckStatus;

typedef struct {
    CheckStatus status;
    DWORD http_code;
    WCHAR latest_tag[256];
    WCHAR error_msg[512];
    BOOL used_proxy;
    WCHAR proxy_url[512];
} CheckResult;

typedef struct {
    HWND hwnd;
    BOOL cancelled;
    WCHAR repo[256];
    WCHAR install_dir[MAX_PATH * 2];
    BOOL use_proxy;
    WCHAR proxy_url[512];
} CheckJob;

typedef struct {
    BOOL hover;
    BOOL pressed;
} CtrlState;

/* Dynamic API pointers for cross-Windows compatibility */
typedef BOOL (WINAPI *PFN_SetProcessDpiAwarenessContext)(HANDLE);
typedef BOOL (WINAPI *PFN_SetProcessDPIAware)(void);
typedef UINT (WINAPI *PFN_GetDpiForWindow)(HWND);
typedef HRESULT (WINAPI *PFN_DwmSetWindowAttribute)(HWND, DWORD, LPCVOID, DWORD);

static PFN_GetDpiForWindow g_pfnGetDpiForWindow = NULL;

/* App state */
static WCHAR g_install_dir[MAX_PATH * 2];
static WCHAR g_repo[256] = DEFAULT_REPO;
static DWORD g_mpv_pid = 0;
static UpdaterConfig g_cfg;

static HWND g_owner_hwnd = NULL;
static HWND g_hwnd = NULL;
static HWND g_lbl_ver = NULL;
static HWND g_chk_proxy = NULL;
static HWND g_btn_check = NULL;
static HWND g_btn_close = NULL;

static CtrlState g_chk_state = { FALSE, FALSE };
static CtrlState g_btn_check_state = { FALSE, FALSE };
static CtrlState g_btn_close_state = { FALSE, FALSE };

static HBRUSH g_bg_brush = NULL;
static HFONT g_font_ui = NULL;
static HFONT g_font_ver = NULL;
static UINT g_dpi = 96;
static BOOL g_checking = FALSE;
static CRITICAL_SECTION g_job_cs;
static CheckJob *g_active_job = NULL;
static WCHAR g_ver_text[320];

/* ---------- DPI helpers ---------- */

static int dpi_scale(int px) {
    return MulDiv(px, (int)g_dpi, 96);
}

static void enable_high_dpi(void) {
    HMODULE user32 = GetModuleHandleW(L"user32.dll");
    if (!user32)
        return;

    g_pfnGetDpiForWindow = (PFN_GetDpiForWindow)(void *)GetProcAddress(user32, "GetDpiForWindow");

    PFN_SetProcessDpiAwarenessContext pfnCtx =
        (PFN_SetProcessDpiAwarenessContext)(void *)GetProcAddress(user32, "SetProcessDpiAwarenessContext");
    if (pfnCtx && pfnCtx((HANDLE)(intptr_t)-4)) /* DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 */
        return;

    PFN_SetProcessDPIAware pfnAware =
        (PFN_SetProcessDPIAware)(void *)GetProcAddress(user32, "SetProcessDPIAware");
    if (pfnAware)
        pfnAware();
}

static UINT query_window_dpi(HWND hwnd) {
    if (g_pfnGetDpiForWindow && hwnd) {
        UINT d = g_pfnGetDpiForWindow(hwnd);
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

static void enable_rounded_corners(HWND hwnd) {
    HMODULE dwmapi = LoadLibraryW(L"dwmapi.dll");
    if (!dwmapi)
        return;
    PFN_DwmSetWindowAttribute pfn =
        (PFN_DwmSetWindowAttribute)(void *)GetProcAddress(dwmapi, "DwmSetWindowAttribute");
    if (pfn) {
        DWORD pref = DWMWCP_ROUND;
        pfn(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref, sizeof(pref));
    }
    FreeLibrary(dwmapi);
}

/* ---------- String & encoding helpers ---------- */

static void trim_ascii(char *s) {
    size_t len = strlen(s);
    while (len > 0 && (s[len - 1] == ' ' || s[len - 1] == '\t' || s[len - 1] == '\r' || s[len - 1] == '\n'))
        s[--len] = '\0';
    size_t start = 0;
    while (s[start] == ' ' || s[start] == '\t' || s[start] == '\r' || s[start] == '\n')
        start++;
    if (start > 0)
        memmove(s, s + start, len - start + 1);
}

static void trim_wide(WCHAR *s) {
    size_t len = wcslen(s);
    while (len > 0 && (s[len - 1] == L' ' || s[len - 1] == L'\t' || s[len - 1] == L'\r' || s[len - 1] == L'\n'))
        s[--len] = L'\0';
    size_t start = 0;
    while (s[start] == L' ' || s[start] == L'\t' || s[start] == L'\r' || s[start] == L'\n')
        start++;
    if (start > 0)
        memmove(s, s + start, (len - start + 1) * sizeof(WCHAR));
}

static void strip_trailing_slashes(WCHAR *s) {
    size_t len = wcslen(s);
    while (len > 0 && (s[len - 1] == L'\\' || s[len - 1] == L'/')) {
        /* Keep drive root like "C:\" */
        if (len == 3 && s[1] == L':')
            break;
        s[--len] = L'\0';
    }
}

static BOOL utf8_to_wide(const char *src, WCHAR *dst, size_t dst_count) {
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

static BOOL wide_to_utf8(const WCHAR *src, char *dst, size_t dst_size) {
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

static BOOL is_truthy(const char *val) {
    return (_stricmp(val, "yes") == 0 || _stricmp(val, "true") == 0 || strcmp(val, "1") == 0);
}

static int hex_val(WCHAR c) {
    if (c >= L'0' && c <= L'9') return (int)(c - L'0');
    if (c >= L'a' && c <= L'f') return (int)(c - L'a' + 10);
    if (c >= L'A' && c <= L'F') return (int)(c - L'A' + 10);
    return -1;
}

static void url_decode_wide(const WCHAR *src, WCHAR *dst, size_t dst_count) {
    char utf8[1024];
    size_t u = 0;
    for (size_t i = 0; src[i] != L'\0' && u + 4 < sizeof(utf8); ) {
        if (src[i] == L'%' && src[i + 1] && src[i + 2]) {
            int hi = hex_val(src[i + 1]);
            int lo = hex_val(src[i + 2]);
            if (hi >= 0 && lo >= 0) {
                utf8[u++] = (char)((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        WCHAR tmp[2] = { src[i], L'\0' };
        char mb[8];
        int n = WideCharToMultiByte(CP_UTF8, 0, tmp, 1, mb, (int)sizeof(mb), NULL, NULL);
        if (n > 0 && u + (size_t)n < sizeof(utf8)) {
            memcpy(utf8 + u, mb, (size_t)n);
            u += (size_t)n;
        }
        i++;
    }
    utf8[u] = '\0';
    utf8_to_wide(utf8, dst, dst_count);
}

static BOOL starts_with_icase(const WCHAR *s, const WCHAR *prefix) {
    size_t plen = wcslen(prefix);
    return _wcsnicmp(s, prefix, plen) == 0;
}

/* ---------- Path & file helpers ---------- */

static void get_exe_dir(WCHAR *out, size_t out_count) {
    DWORD n = GetModuleFileNameW(NULL, out, (DWORD)out_count);
    if (n == 0 || n >= out_count) {
        wcsncpy(out, L".", out_count - 1);
        out[out_count - 1] = L'\0';
        return;
    }
    WCHAR *slash = wcsrchr(out, L'\\');
    if (!slash)
        slash = wcsrchr(out, L'/');
    if (slash) {
        if (slash == out + 2 && out[1] == L':')
            slash[1] = L'\0';
        else
            *slash = L'\0';
    }
}

static void build_path(const WCHAR *base, const WCHAR *rel, WCHAR *out, size_t out_count) {
    size_t blen = wcslen(base);
    BOOL has_sep = (blen > 0 && (base[blen - 1] == L'\\' || base[blen - 1] == L'/'));
    _snwprintf(out, out_count, L"%s%s%s", base, has_sep ? L"" : L"\\", rel);
    out[out_count - 1] = L'\0';
}

static void ensure_parent_dirs(const WCHAR *file_path) {
    WCHAR buf[MAX_PATH * 2];
    wcsncpy(buf, file_path, (sizeof(buf) / sizeof(buf[0])) - 1);
    buf[(sizeof(buf) / sizeof(buf[0])) - 1] = L'\0';

    WCHAR *last = wcsrchr(buf, L'\\');
    if (!last)
        return;
    *last = L'\0';

    for (WCHAR *p = buf; *p; p++) {
        if (*p == L'\\' || *p == L'/') {
            if (p > buf && *(p - 1) == L':')
                continue;
            WCHAR ch = *p;
            *p = L'\0';
            if (buf[0])
                CreateDirectoryW(buf, NULL);
            *p = ch;
        }
    }
    if (buf[0])
        CreateDirectoryW(buf, NULL);
}

static void read_config(const WCHAR *install_dir, UpdaterConfig *cfg) {
    memset(cfg, 0, sizeof(*cfg));
    strcpy(cfg->auto_check, "yes");
    strcpy(cfg->check_interval_hours, "24");
    cfg->use_proxy = FALSE;
    cfg->proxy_url[0] = '\0';

    WCHAR path[MAX_PATH * 2];
    build_path(install_dir, L"portable_config\\script-opts\\updater.conf", path, sizeof(path) / sizeof(path[0]));

    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return;

    DWORD fsize = GetFileSize(h, NULL);
    if (fsize == INVALID_FILE_SIZE || fsize == 0 || fsize > 1024 * 1024) {
        CloseHandle(h);
        return;
    }

    char *buf = (char *)malloc(fsize + 1);
    if (!buf) {
        CloseHandle(h);
        return;
    }

    DWORD read_bytes = 0;
    if (!ReadFile(h, buf, fsize, &read_bytes, NULL)) {
        free(buf);
        CloseHandle(h);
        return;
    }
    CloseHandle(h);
    buf[read_bytes] = '\0';

    char *p = buf;
    /* Skip UTF-8 BOM if present */
    if (read_bytes >= 3 && (unsigned char)p[0] == 0xEF &&
        (unsigned char)p[1] == 0xBB && (unsigned char)p[2] == 0xBF) {
        p += 3;
    }

    while (*p) {
        char *line = p;
        char *eol = strpbrk(p, "\r\n");
        if (eol) {
            *eol = '\0';
            p = eol + 1;
            while (*p == '\r' || *p == '\n')
                p++;
        } else {
            p += strlen(p);
        }
        trim_ascii(line);
        if (line[0] != '\0' && line[0] != '#') {
            char *eq = strchr(line, '=');
            if (eq) {
                *eq = '\0';
                char *k = line;
                char *v = eq + 1;
                trim_ascii(k);
                trim_ascii(v);
                if (strcmp(k, "auto_check") == 0) {
                    strncpy(cfg->auto_check, v, sizeof(cfg->auto_check) - 1);
                } else if (strcmp(k, "check_interval_hours") == 0) {
                    strncpy(cfg->check_interval_hours, v, sizeof(cfg->check_interval_hours) - 1);
                } else if (strcmp(k, "use_proxy") == 0) {
                    cfg->use_proxy = is_truthy(v);
                } else if (strcmp(k, "proxy_url") == 0) {
                    strncpy(cfg->proxy_url, v, sizeof(cfg->proxy_url) - 1);
                }
            }
        }
    }

    free(buf);
}

static BOOL save_config(const WCHAR *install_dir, const UpdaterConfig *cfg) {
    WCHAR path[MAX_PATH * 2];
    build_path(install_dir, L"portable_config\\script-opts\\updater.conf", path, sizeof(path) / sizeof(path[0]));
    ensure_parent_dirs(path);

    const char *header =
        "# mpv 简体中文汉化版 自动更新配置\r\n"
        "# 可在「右键 → 工具 → 检查更新...」窗口中直接切换代理并自动保存\r\n"
        "\r\n";

    char body[2048];
    int n = _snprintf(body, sizeof(body),
                      "%sauto_check=%s\r\n"
                      "check_interval_hours=%s\r\n"
                      "use_proxy=%s\r\n"
                      "proxy_url=%s\r\n",
                      header,
                      cfg->auto_check[0] ? cfg->auto_check : "yes",
                      cfg->check_interval_hours[0] ? cfg->check_interval_hours : "24",
                      cfg->use_proxy ? "yes" : "no",
                      cfg->proxy_url);
    if (n <= 0 || (size_t)n >= sizeof(body))
        return FALSE;

    HANDLE h = CreateFileW(path, GENERIC_WRITE, FILE_SHARE_READ,
                           NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return FALSE;

    DWORD written = 0;
    BOOL ok = WriteFile(h, body, (DWORD)n, &written, NULL) && written == (DWORD)n;
    CloseHandle(h);
    return ok;
}

static void read_local_version(const WCHAR *install_dir, WCHAR *out, size_t out_count) {
    wcsncpy(out, L"未知", out_count - 1);
    out[out_count - 1] = L'\0';

    WCHAR path[MAX_PATH * 2];
    build_path(install_dir, L"version.txt", path, sizeof(path) / sizeof(path[0]));

    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return;

    char buf[256];
    DWORD read_bytes = 0;
    if (ReadFile(h, buf, sizeof(buf) - 1, &read_bytes, NULL) && read_bytes > 0) {
        buf[read_bytes] = '\0';
        char *p = buf;
        if (read_bytes >= 3 && (unsigned char)p[0] == 0xEF &&
            (unsigned char)p[1] == 0xBB && (unsigned char)p[2] == 0xBF) {
            p += 3;
        }
        trim_ascii(p);
        if (p[0] != '\0')
            utf8_to_wide(p, out, out_count);
    }
    CloseHandle(h);
}

static void write_last_check_timestamp(const WCHAR *install_dir) {
    WCHAR path[MAX_PATH * 2];
    build_path(install_dir, L"portable_config\\.last_update_check", path, sizeof(path) / sizeof(path[0]));
    ensure_parent_dirs(path);

    char buf[64];
    int n = _snprintf(buf, sizeof(buf), "%lld", (long long)time(NULL));
    if (n <= 0)
        return;

    HANDLE h = CreateFileW(path, GENERIC_WRITE, FILE_SHARE_READ,
                           NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return;
    DWORD written = 0;
    WriteFile(h, buf, (DWORD)n, &written, NULL);
    CloseHandle(h);
}

/* ---------- Proxy detection ---------- */

static BOOL read_windows_system_proxy(WCHAR *out, size_t out_count) {
    out[0] = L'\0';
    HKEY hKey = NULL;
    if (RegOpenKeyExW(HKEY_CURRENT_USER,
                      L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
                      0, KEY_READ, &hKey) != ERROR_SUCCESS) {
        return FALSE;
    }

    DWORD enable = 0;
    DWORD sz = sizeof(enable);
    DWORD type = 0;
    if (RegQueryValueExW(hKey, L"ProxyEnable", NULL, &type, (LPBYTE)&enable, &sz) != ERROR_SUCCESS ||
        type != REG_DWORD || enable == 0) {
        RegCloseKey(hKey);
        return FALSE;
    }

    WCHAR server[1024];
    sz = sizeof(server) - sizeof(WCHAR);
    type = 0;
    LONG rc = RegQueryValueExW(hKey, L"ProxyServer", NULL, &type, (LPBYTE)server, &sz);
    RegCloseKey(hKey);
    if (rc != ERROR_SUCCESS || (type != REG_SZ && type != REG_EXPAND_SZ))
        return FALSE;

    server[sz / sizeof(WCHAR)] = L'\0';
    trim_wide(server);
    if (server[0] == L'\0')
        return FALSE;

    /* Support "https=host:port;http=host:port;socks=host:port" or plain "host:port" */
    WCHAR chosen[512];
    chosen[0] = L'\0';
    BOOL is_socks = FALSE;
    const WCHAR *found = wcsstr(server, L"https=");
    if (found) {
        found += 6;
    } else {
        found = wcsstr(server, L"http=");
        if (found) {
            found += 5;
        } else {
            found = wcsstr(server, L"socks=");
            if (found) {
                found += 6;
                is_socks = TRUE;
            }
        }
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
    trim_wide(chosen);
    if (chosen[0] == L'\0')
        return FALSE;

    if (is_socks && !starts_with_icase(chosen, L"socks")) {
        _snwprintf(out, out_count, L"socks5://%s", chosen);
        out[out_count - 1] = L'\0';
    } else {
        wcsncpy(out, chosen, out_count - 1);
        out[out_count - 1] = L'\0';
    }
    return TRUE;
}

static void strip_proxy_scheme_for_winhttp(const WCHAR *src, WCHAR *dst, size_t dst_count) {
    const WCHAR *p = src;
    if (starts_with_icase(p, L"https://"))
        p += 8;
    else if (starts_with_icase(p, L"http://"))
        p += 7;
    wcsncpy(dst, p, dst_count - 1);
    dst[dst_count - 1] = L'\0';
    strip_trailing_slashes(dst);
}

/* ---------- Release tag extraction ---------- */

static BOOL extract_tag_from_location(const WCHAR *location, WCHAR *tag_out, size_t tag_count) {
    const WCHAR *marker = L"/releases/tag/";
    const WCHAR *pos = wcsstr(location, marker);
    if (!pos)
        return FALSE;
    pos += wcslen(marker);

    WCHAR raw[512];
    size_t i = 0;
    while (pos[i] && pos[i] != L'/' && pos[i] != L'?' && pos[i] != L'#' &&
           pos[i] != L'\r' && pos[i] != L'\n' && i + 1 < (sizeof(raw) / sizeof(raw[0]))) {
        raw[i] = pos[i];
        i++;
    }
    raw[i] = L'\0';
    if (raw[0] == L'\0')
        return FALSE;

    url_decode_wide(raw, tag_out, tag_count);
    trim_wide(tag_out);
    return tag_out[0] != L'\0';
}

/* ---------- SOCKS fallback via curl.exe (no PowerShell) ---------- */

static void check_via_curl_socks(const WCHAR *repo, const WCHAR *proxy_url, CheckResult *res) {
    WCHAR cmd[2048];
    _snwprintf(cmd, sizeof(cmd) / sizeof(cmd[0]),
               L"curl.exe -s --max-time 12 -o NUL -w \"%%{http_code}\\n%%{redirect_url}\" "
               L"-H \"User-Agent: mpv-zh-CN-updater\" -x \"%s\" "
               L"\"https://github.com/%s/releases/latest\"",
               proxy_url, repo);
    cmd[(sizeof(cmd) / sizeof(cmd[0])) - 1] = L'\0';

    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;

    HANDLE hRead = NULL, hWrite = NULL;
    if (!CreatePipe(&hRead, &hWrite, &sa, 0)) {
        res->status = CHECK_ERROR;
        wcsncpy(res->error_msg, L"无法创建网络检查管道。", (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        return;
    }
    SetHandleInformation(hRead, HANDLE_FLAG_INHERIT, 0);

    STARTUPINFOW si;
    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
    si.wShowWindow = SW_HIDE;
    si.hStdOutput = hWrite;
    si.hStdError = NULL;
    si.hStdInput = NULL;

    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));

    if (!CreateProcessW(NULL, cmd, NULL, NULL, TRUE, CREATE_NO_WINDOW, NULL, NULL, &si, &pi)) {
        CloseHandle(hRead);
        CloseHandle(hWrite);
        res->status = CHECK_ERROR;
        wcsncpy(res->error_msg, L"无法启动 curl.exe 使用 SOCKS 代理检查更新。",
                (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        return;
    }
    CloseHandle(hWrite);

    char out_buf[4096];
    size_t total = 0;
    while (total + 1 < sizeof(out_buf)) {
        DWORD got = 0;
        if (!ReadFile(hRead, out_buf + total, (DWORD)(sizeof(out_buf) - 1 - total), &got, NULL) || got == 0)
            break;
        total += got;
    }
    out_buf[total] = '\0';
    CloseHandle(hRead);

    WaitForSingleObject(pi.hProcess, 15000);
    DWORD exit_code = 1;
    GetExitCodeProcess(pi.hProcess, &exit_code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);

    if (exit_code != 0 || total == 0) {
        res->status = CHECK_ERROR;
        wcsncpy(res->error_msg, L"无法连接到 GitHub，请检查网络或代理设置后重试。",
                (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        return;
    }

    char *nl = strpbrk(out_buf, "\r\n");
    if (!nl) {
        res->status = CHECK_ERROR;
        wcsncpy(res->error_msg, L"获取最新版本信息失败，请稍后重试。",
                (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        return;
    }
    *nl = '\0';
    DWORD code = (DWORD)strtoul(out_buf, NULL, 10);
    res->http_code = code;

    if (code == 403 || code == 429) {
        res->status = CHECK_RATELIMIT;
        _snwprintf(res->error_msg, sizeof(res->error_msg) / sizeof(res->error_msg[0]),
                   L"请求频率超限（HTTP %lu），请稍后重试或切换代理节点。", (unsigned long)code);
        return;
    }

    char *redir = nl + 1;
    while (*redir == '\r' || *redir == '\n')
        redir++;
    trim_ascii(redir);

    WCHAR loc_w[1024];
    utf8_to_wide(redir, loc_w, sizeof(loc_w) / sizeof(loc_w[0]));
    if (extract_tag_from_location(loc_w, res->latest_tag, sizeof(res->latest_tag) / sizeof(res->latest_tag[0]))) {
        res->status = CHECK_OK;
    } else {
        res->status = CHECK_ERROR;
        _snwprintf(res->error_msg, sizeof(res->error_msg) / sizeof(res->error_msg[0]),
                   L"获取最新版本信息失败（HTTP %lu），请检查网络或代理设置。", (unsigned long)code);
    }
}

/* ---------- Fast single-request WinHTTP check ---------- */

static void perform_check(const WCHAR *repo, BOOL use_proxy, const WCHAR *custom_proxy, CheckResult *res) {
    memset(res, 0, sizeof(*res));
    res->status = CHECK_ERROR;
    res->used_proxy = use_proxy;
    if (custom_proxy && custom_proxy[0]) {
        wcsncpy(res->proxy_url, custom_proxy, (sizeof(res->proxy_url) / sizeof(res->proxy_url[0])) - 1);
    }

    DWORD access_type = WINHTTP_ACCESS_TYPE_NO_PROXY;
    LPCWSTR proxy_name = WINHTTP_NO_PROXY_NAME;
    WCHAR winhttp_proxy[512];
    winhttp_proxy[0] = L'\0';

    if (use_proxy) {
        WCHAR raw_proxy[512];
        raw_proxy[0] = L'\0';
        if (custom_proxy && custom_proxy[0]) {
            wcsncpy(raw_proxy, custom_proxy, (sizeof(raw_proxy) / sizeof(raw_proxy[0])) - 1);
            trim_wide(raw_proxy);
        } else {
            read_windows_system_proxy(raw_proxy, sizeof(raw_proxy) / sizeof(raw_proxy[0]));
        }

        if (raw_proxy[0]) {
            /* WinHTTP does not natively speak SOCKS4/5; delegate to curl.exe without PowerShell. */
            if (starts_with_icase(raw_proxy, L"socks")) {
                check_via_curl_socks(repo, raw_proxy, res);
                return;
            }
            strip_proxy_scheme_for_winhttp(raw_proxy, winhttp_proxy,
                                           sizeof(winhttp_proxy) / sizeof(winhttp_proxy[0]));
            if (winhttp_proxy[0]) {
                access_type = WINHTTP_ACCESS_TYPE_NAMED_PROXY;
                proxy_name = winhttp_proxy;
            }
        }
    }

    HINTERNET hSession = WinHttpOpen(L"mpv-zh-CN-updater",
                                     access_type,
                                     proxy_name,
                                     WINHTTP_NO_PROXY_BYPASS,
                                     0);
    if (!hSession) {
        wcsncpy(res->error_msg, L"初始化网络连接失败。",
                (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        return;
    }

    /* Fast timeouts so broken networks/proxies fail promptly */
    WinHttpSetTimeouts(hSession, 5000, 6000, 6000, 8000);

    /* Ensure TLS 1.2+ on older Windows (7/8/early 10) while keeping TLS 1.3 on Win11 */
    DWORD protos_12_13 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
    if (!WinHttpSetOption(hSession, WINHTTP_OPTION_SECURE_PROTOCOLS, &protos_12_13, sizeof(protos_12_13))) {
        DWORD protos_12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        WinHttpSetOption(hSession, WINHTTP_OPTION_SECURE_PROTOCOLS, &protos_12, sizeof(protos_12));
    }

    HINTERNET hConnect = WinHttpConnect(hSession, L"github.com", INTERNET_DEFAULT_HTTPS_PORT, 0);
    if (!hConnect) {
        WinHttpCloseHandle(hSession);
        wcsncpy(res->error_msg, L"无法连接到 github.com，请检查网络或切换「启用更新代理」后重试。",
                (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        return;
    }

    WCHAR path[384];
    _snwprintf(path, sizeof(path) / sizeof(path[0]), L"/%s/releases/latest", repo);
    path[(sizeof(path) / sizeof(path[0])) - 1] = L'\0';

    HINTERNET hRequest = WinHttpOpenRequest(hConnect,
                                            L"GET",
                                            path,
                                            NULL,
                                            WINHTTP_NO_REFERER,
                                            WINHTTP_DEFAULT_ACCEPT_TYPES,
                                            WINHTTP_FLAG_SECURE);
    if (!hRequest) {
        WinHttpCloseHandle(hConnect);
        WinHttpCloseHandle(hSession);
        wcsncpy(res->error_msg, L"创建更新检查请求失败。",
                (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        return;
    }

    /* Do not follow redirect: read Location header directly from the 302 response */
    DWORD disable_flags = WINHTTP_DISABLE_REDIRECTS;
    WinHttpSetOption(hRequest, WINHTTP_OPTION_DISABLE_FEATURE, &disable_flags, sizeof(disable_flags));

    BOOL ok = WinHttpSendRequest(hRequest,
                                 WINHTTP_NO_ADDITIONAL_HEADERS, 0,
                                 WINHTTP_NO_REQUEST_DATA, 0,
                                 0, 0);
    if (ok)
        ok = WinHttpReceiveResponse(hRequest, NULL);

    if (!ok) {
        DWORD err = GetLastError();
        WinHttpCloseHandle(hRequest);
        WinHttpCloseHandle(hConnect);
        WinHttpCloseHandle(hSession);
        if (err == ERROR_WINHTTP_TIMEOUT) {
            wcsncpy(res->error_msg, L"连接 GitHub 超时，请检查网络或切换「启用更新代理」后重试。",
                    (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        } else {
            wcsncpy(res->error_msg, L"无法连接到 GitHub，请检查网络或切换「启用更新代理」后重试。",
                    (sizeof(res->error_msg) / sizeof(res->error_msg[0])) - 1);
        }
        return;
    }

    DWORD status_code = 0;
    DWORD status_sz = sizeof(status_code);
    WinHttpQueryHeaders(hRequest,
                        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                        WINHTTP_HEADER_NAME_BY_INDEX,
                        &status_code,
                        &status_sz,
                        WINHTTP_NO_HEADER_INDEX);
    res->http_code = status_code;

    if (status_code == 403 || status_code == 429) {
        res->status = CHECK_RATELIMIT;
        _snwprintf(res->error_msg, sizeof(res->error_msg) / sizeof(res->error_msg[0]),
                   L"请求频率超限（HTTP %lu），请稍后重试或切换代理节点。",
                   (unsigned long)status_code);
        WinHttpCloseHandle(hRequest);
        WinHttpCloseHandle(hConnect);
        WinHttpCloseHandle(hSession);
        return;
    }

    DWORD loc_bytes = 0;
    WinHttpQueryHeaders(hRequest,
                        WINHTTP_QUERY_LOCATION,
                        WINHTTP_HEADER_NAME_BY_INDEX,
                        NULL,
                        &loc_bytes,
                        WINHTTP_NO_HEADER_INDEX);

    BOOL got_tag = FALSE;
    if (GetLastError() == ERROR_INSUFFICIENT_BUFFER && loc_bytes > 0 && loc_bytes < 16384) {
        WCHAR *loc_buf = (WCHAR *)malloc(loc_bytes + sizeof(WCHAR));
        if (loc_buf) {
            if (WinHttpQueryHeaders(hRequest,
                                    WINHTTP_QUERY_LOCATION,
                                    WINHTTP_HEADER_NAME_BY_INDEX,
                                    loc_buf,
                                    &loc_bytes,
                                    WINHTTP_NO_HEADER_INDEX)) {
                loc_buf[loc_bytes / sizeof(WCHAR)] = L'\0';
                got_tag = extract_tag_from_location(loc_buf, res->latest_tag,
                                                    sizeof(res->latest_tag) / sizeof(res->latest_tag[0]));
            }
            free(loc_buf);
        }
    }

    WinHttpCloseHandle(hRequest);
    WinHttpCloseHandle(hConnect);
    WinHttpCloseHandle(hSession);

    if (got_tag) {
        res->status = CHECK_OK;
    } else {
        res->status = CHECK_ERROR;
        _snwprintf(res->error_msg, sizeof(res->error_msg) / sizeof(res->error_msg[0]),
                   L"获取最新版本信息失败（HTTP %lu），请检查网络或代理设置。",
                   (unsigned long)status_code);
    }
}

/* ---------- Background worker thread ---------- */

static DWORD WINAPI check_worker_thread(LPVOID param) {
    CheckJob *job = (CheckJob *)param;
    CheckResult *res = (CheckResult *)calloc(1, sizeof(CheckResult));
    if (res) {
        perform_check(job->repo, job->use_proxy, job->proxy_url, res);
    }

    HWND target = NULL;
    BOOL cancelled = FALSE;
    EnterCriticalSection(&g_job_cs);
    target = job->hwnd;
    cancelled = job->cancelled;
    if (g_active_job == job)
        g_active_job = NULL;
    LeaveCriticalSection(&g_job_cs);

    if (!cancelled && target && res) {
        if (!PostMessageW(target, WM_APP_CHECK_DONE, 0, (LPARAM)res)) {
            free(res);
        }
    } else {
        free(res);
    }

    free(job);
    return 0;
}

/* ---------- Launch mpv-updater.ps1 for actual download/upgrade ---------- */

static BOOL launch_ps_updater(HWND hwnd, BOOL use_proxy, const WCHAR *custom_proxy) {
    WCHAR ps_path[MAX_PATH * 2];
    build_path(g_install_dir, L"mpv-updater.ps1", ps_path, sizeof(ps_path) / sizeof(ps_path[0]));

    if (GetFileAttributesW(ps_path) == INVALID_FILE_ATTRIBUTES) {
        MessageBoxW(hwnd,
                    L"未找到更新脚本 mpv-updater.ps1，请从 Releases 手动下载。",
                    L"检查更新失败",
                    MB_OK | MB_ICONWARNING);
        return FALSE;
    }

    WCHAR install_arg[MAX_PATH * 2];
    wcsncpy(install_arg, g_install_dir, (sizeof(install_arg) / sizeof(install_arg[0])) - 1);
    install_arg[(sizeof(install_arg) / sizeof(install_arg[0])) - 1] = L'\0';
    strip_trailing_slashes(install_arg);

    /* Avoid trailing backslash escaping the closing quote for CommandLineToArgvW */
    size_t ilen = wcslen(install_arg);
    if (ilen > 0 && install_arg[ilen - 1] == L'\\' && ilen + 1 < (sizeof(install_arg) / sizeof(install_arg[0]))) {
        install_arg[ilen] = L'\\';
        install_arg[ilen + 1] = L'\0';
    }

    WCHAR cmd[4096];
    if (custom_proxy && custom_proxy[0]) {
        _snwprintf(cmd, sizeof(cmd) / sizeof(cmd[0]),
                   L"powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"%s\" "
                   L"-InstallDir \"%s\" -Repo \"%s\" -MpvPid %lu -UseProxy %s -ProxyUrl \"%s\"",
                   ps_path, install_arg, g_repo, (unsigned long)g_mpv_pid,
                   use_proxy ? L"1" : L"0", custom_proxy);
    } else {
        _snwprintf(cmd, sizeof(cmd) / sizeof(cmd[0]),
                   L"powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"%s\" "
                   L"-InstallDir \"%s\" -Repo \"%s\" -MpvPid %lu -UseProxy %s",
                   ps_path, install_arg, g_repo, (unsigned long)g_mpv_pid,
                   use_proxy ? L"1" : L"0");
    }
    cmd[(sizeof(cmd) / sizeof(cmd[0])) - 1] = L'\0';

    STARTUPINFOW si;
    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESHOWWINDOW;
    si.wShowWindow = SW_SHOWNORMAL;

    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));
    if (!CreateProcessW(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        MessageBoxW(hwnd,
                    L"启动更新程序 powershell.exe 失败。",
                    L"检查更新失败",
                    MB_OK | MB_ICONWARNING);
        return FALSE;
    }

    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return TRUE;
}

/* ---------- Custom owner-drawn Win11 Fluent controls ---------- */

static void draw_rounded_button(const DRAWITEMSTRUCT *dis, BOOL primary, const CtrlState *st) {
    RECT rc = dis->rcItem;
    int w = rc.right - rc.left;
    int h = rc.bottom - rc.top;
    if (w <= 0 || h <= 0)
        return;

    HDC mem = CreateCompatibleDC(dis->hDC);
    HBITMAP bmp = CreateCompatibleBitmap(dis->hDC, w, h);
    HBITMAP old_bmp = (HBITMAP)SelectObject(mem, bmp);

    RECT local = { 0, 0, w, h };
    FillRect(mem, &local, g_bg_brush);

    BOOL disabled = (dis->itemState & ODS_DISABLED) != 0;
    BOOL pressed = !disabled && ((dis->itemState & ODS_SELECTED) != 0 || st->pressed);
    BOOL hover = !disabled && !pressed && st->hover;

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

    int rad_diam = dpi_scale(12); /* radius = 6px at 96 DPI */
    HPEN pen = CreatePen(PS_SOLID, 1, border);
    HBRUSH brush = CreateSolidBrush(fill);
    HPEN old_pen = (HPEN)SelectObject(mem, pen);
    HBRUSH old_brush = (HBRUSH)SelectObject(mem, brush);

    RoundRect(mem, 0, 0, w, h, rad_diam, rad_diam);

    SelectObject(mem, old_pen);
    SelectObject(mem, old_brush);
    DeleteObject(pen);
    DeleteObject(brush);

    WCHAR text[128];
    GetWindowTextW(dis->hwndItem, text, (int)(sizeof(text) / sizeof(text[0])));

    HFONT old_font = (HFONT)SelectObject(mem, g_font_ui);
    SetBkMode(mem, TRANSPARENT);
    SetTextColor(mem, text_clr);
    DrawTextW(mem, text, -1, &local, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(mem, old_font);

    if ((dis->itemState & ODS_FOCUS) && !(dis->itemState & ODS_NOFOCUSRECT) && !disabled) {
        int pad = dpi_scale(3);
        RECT frc = { pad, pad, w - pad, h - pad };
        DrawFocusRect(mem, &frc);
    }

    BitBlt(dis->hDC, rc.left, rc.top, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp);
    DeleteDC(mem);
}

static void draw_win11_checkbox(const DRAWITEMSTRUCT *dis, BOOL checked, const CtrlState *st) {
    RECT rc = dis->rcItem;
    int w = rc.right - rc.left;
    int h = rc.bottom - rc.top;
    if (w <= 0 || h <= 0)
        return;

    HDC mem = CreateCompatibleDC(dis->hDC);
    HBITMAP bmp = CreateCompatibleBitmap(dis->hDC, w, h);
    HBITMAP old_bmp = (HBITMAP)SelectObject(mem, bmp);

    RECT local = { 0, 0, w, h };
    FillRect(mem, &local, g_bg_brush);

    BOOL disabled = (dis->itemState & ODS_DISABLED) != 0;
    BOOL pressed = !disabled && ((dis->itemState & ODS_SELECTED) != 0 || st->pressed);
    BOOL hover = !disabled && !pressed && st->hover;

    int box_sz = dpi_scale(18);
    int box_x = 1;
    int box_y = (h - box_sz) / 2;
    int box_diam = dpi_scale(6); /* radius ~3px at 96 DPI */

    COLORREF fill, border;
    if (checked) {
        if (disabled) fill = border = CLR_PRIMARY_DIS;
        else if (pressed) fill = border = CLR_PRIMARY_PRS;
        else if (hover) fill = border = CLR_PRIMARY_HOV;
        else fill = border = CLR_PRIMARY;
    } else {
        if (disabled) { fill = CLR_SEC_DIS; border = CLR_CHK_BD_DIS; }
        else if (pressed) { fill = RGB(229, 229, 229); border = CLR_CHK_BD_HOV; }
        else if (hover) { fill = RGB(248, 248, 248); border = CLR_CHK_BD_HOV; }
        else { fill = CLR_SEC_BG; border = CLR_CHK_BD; }
    }

    HPEN pen = CreatePen(PS_SOLID, 1, border);
    HBRUSH brush = CreateSolidBrush(fill);
    HPEN old_pen = (HPEN)SelectObject(mem, pen);
    HBRUSH old_brush = (HBRUSH)SelectObject(mem, brush);

    RoundRect(mem, box_x, box_y, box_x + box_sz, box_y + box_sz, box_diam, box_diam);

    SelectObject(mem, old_pen);
    SelectObject(mem, old_brush);
    DeleteObject(pen);
    DeleteObject(brush);

    if (checked) {
        LOGBRUSH lb;
        lb.lbStyle = BS_SOLID;
        lb.lbColor = disabled ? CLR_TEXT_MUTED : RGB(255, 255, 255);
        lb.lbHatch = 0;
        DWORD stroke_w = (DWORD)(dpi_scale(2) < 1 ? 1 : dpi_scale(2));
        HPEN chk_pen = ExtCreatePen(PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND,
                                    stroke_w, &lb, 0, NULL);
        if (chk_pen) {
            HPEN op = (HPEN)SelectObject(mem, chk_pen);
            POINT pts[3];
            pts[0].x = box_x + MulDiv(box_sz, 24, 100);
            pts[0].y = box_y + MulDiv(box_sz, 52, 100);
            pts[1].x = box_x + MulDiv(box_sz, 43, 100);
            pts[1].y = box_y + MulDiv(box_sz, 71, 100);
            pts[2].x = box_x + MulDiv(box_sz, 76, 100);
            pts[2].y = box_y + MulDiv(box_sz, 31, 100);
            Polyline(mem, pts, 3);
            SelectObject(mem, op);
            DeleteObject(chk_pen);
        }
    }

    WCHAR text[128];
    GetWindowTextW(dis->hwndItem, text, (int)(sizeof(text) / sizeof(text[0])));

    RECT trc = { box_x + box_sz + dpi_scale(8), 0, w, h };
    HFONT old_font = (HFONT)SelectObject(mem, g_font_ui);
    SetBkMode(mem, TRANSPARENT);
    SetTextColor(mem, disabled ? CLR_SEC_TEXT_DIS : CLR_TEXT);
    DrawTextW(mem, text, -1, &trc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(mem, old_font);

    if ((dis->itemState & ODS_FOCUS) && !(dis->itemState & ODS_NOFOCUSRECT) && !disabled) {
        RECT frc = { 0, 0, w, h };
        DrawFocusRect(mem, &frc);
    }

    BitBlt(dis->hDC, rc.left, rc.top, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp);
    DeleteDC(mem);
}

static LRESULT CALLBACK ctrl_subclass_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp,
                                             UINT_PTR uid, DWORD_PTR ref_data) {
    CtrlState *st = (CtrlState *)ref_data;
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
        RemoveWindowSubclass(hwnd, ctrl_subclass_proc, uid);
        break;
    }
    return DefSubclassProc(hwnd, msg, wp, lp);
}

/* ---------- Layout & fonts ---------- */

static void rebuild_fonts(void) {
    if (g_font_ui) {
        DeleteObject(g_font_ui);
        g_font_ui = NULL;
    }
    if (g_font_ver) {
        DeleteObject(g_font_ver);
        g_font_ver = NULL;
    }
    /* Match WPF 13px / 13.5px at 96 DPI with ClearType rendering */
    int h_ui = -MulDiv(13, (int)g_dpi, 96);
    int h_ver = -MulDiv(14, (int)g_dpi, 96);

    g_font_ui = CreateFontW(h_ui, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                            DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                            CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_DONTCARE,
                            L"Microsoft YaHei UI");
    g_font_ver = CreateFontW(h_ver, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                             DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                             CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_DONTCARE,
                             L"Microsoft YaHei UI");
}

static void layout_controls(HWND hwnd, BOOL center_on_monitor) {
    int cw = dpi_scale(340);
    int ch = dpi_scale(142);

    RECT wr = { 0, 0, cw, ch };
    DWORD style = (DWORD)GetWindowLongW(hwnd, GWL_STYLE);
    DWORD exstyle = (DWORD)GetWindowLongW(hwnd, GWL_EXSTYLE);
    AdjustWindowRectEx(&wr, style, FALSE, exstyle);
    int ww = wr.right - wr.left;
    int wh = wr.bottom - wr.top;

    if (center_on_monitor) {
        RECT owner_rc;
        BOOL has_owner_rc = (g_owner_hwnd && IsWindow(g_owner_hwnd) &&
                             !IsIconic(g_owner_hwnd) &&
                             GetWindowRect(g_owner_hwnd, &owner_rc));
        HMONITOR mon = NULL;
        if (has_owner_rc) {
            mon = MonitorFromRect(&owner_rc, MONITOR_DEFAULTTONEAREST);
        } else {
            POINT pt = { 0, 0 };
            GetCursorPos(&pt);
            mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        }

        MONITORINFO mi;
        mi.cbSize = sizeof(mi);
        if (GetMonitorInfoW(mon, &mi)) {
            int x, y;
            if (has_owner_rc) {
                x = owner_rc.left + ((owner_rc.right - owner_rc.left) - ww) / 2;
                y = owner_rc.top + ((owner_rc.bottom - owner_rc.top) - wh) / 2;
            } else {
                x = mi.rcWork.left + ((mi.rcWork.right - mi.rcWork.left) - ww) / 2;
                y = mi.rcWork.top + ((mi.rcWork.bottom - mi.rcWork.top) - wh) / 2;
            }
            if (x + ww > mi.rcWork.right)
                x = mi.rcWork.right - ww;
            if (x < mi.rcWork.left)
                x = mi.rcWork.left;
            if (y + wh > mi.rcWork.bottom)
                y = mi.rcWork.bottom - wh;
            if (y < mi.rcWork.top)
                y = mi.rcWork.top;
            SetWindowPos(hwnd, NULL, x, y, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
        } else {
            SetWindowPos(hwnd, NULL, 0, 0, ww, wh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    int pad_x = dpi_scale(22);
    int inner_w = cw - pad_x * 2;
    int btn_h = dpi_scale(32);
    int btn_close_w = dpi_scale(78);
    int btn_check_w = dpi_scale(94);
    int btn_gap = dpi_scale(10);
    int btn_y = dpi_scale(90);

    if (g_lbl_ver) {
        SendMessageW(g_lbl_ver, WM_SETFONT, (WPARAM)g_font_ver, TRUE);
        MoveWindow(g_lbl_ver, pad_x, dpi_scale(20), inner_w, dpi_scale(24), TRUE);
    }
    if (g_chk_proxy) {
        SendMessageW(g_chk_proxy, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        MoveWindow(g_chk_proxy, pad_x, dpi_scale(52), dpi_scale(160), dpi_scale(24), TRUE);
    }
    if (g_btn_check) {
        SendMessageW(g_btn_check, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        MoveWindow(g_btn_check,
                   pad_x + inner_w - btn_close_w - btn_gap - btn_check_w,
                   btn_y, btn_check_w, btn_h, TRUE);
    }
    if (g_btn_close) {
        SendMessageW(g_btn_close, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        MoveWindow(g_btn_close,
                   pad_x + inner_w - btn_close_w,
                   btn_y, btn_close_w, btn_h, TRUE);
    }
}

/* ---------- Check trigger & completion ---------- */

static void set_checking_ui(BOOL checking) {
    g_checking = checking;
    EnableWindow(g_btn_check, !checking);
    EnableWindow(g_chk_proxy, !checking);
    SetWindowTextW(g_btn_check, checking ? L"检查中..." : L"检查更新");
    InvalidateRect(g_btn_check, NULL, FALSE);
    InvalidateRect(g_chk_proxy, NULL, FALSE);
}

static void start_update_check(HWND hwnd) {
    if (g_checking)
        return;

    save_config(g_install_dir, &g_cfg);

    CheckJob *job = (CheckJob *)calloc(1, sizeof(CheckJob));
    if (!job)
        return;

    job->hwnd = hwnd;
    job->cancelled = FALSE;
    wcsncpy(job->repo, g_repo, (sizeof(job->repo) / sizeof(job->repo[0])) - 1);
    wcsncpy(job->install_dir, g_install_dir, (sizeof(job->install_dir) / sizeof(job->install_dir[0])) - 1);
    job->use_proxy = g_cfg.use_proxy;
    utf8_to_wide(g_cfg.proxy_url, job->proxy_url, sizeof(job->proxy_url) / sizeof(job->proxy_url[0]));

    EnterCriticalSection(&g_job_cs);
    g_active_job = job;
    LeaveCriticalSection(&g_job_cs);
    set_checking_ui(TRUE);

    HANDLE hThread = CreateThread(NULL, 0, check_worker_thread, job, 0, NULL);
    if (!hThread) {
        EnterCriticalSection(&g_job_cs);
        if (g_active_job == job)
            g_active_job = NULL;
        LeaveCriticalSection(&g_job_cs);
        set_checking_ui(FALSE);
        free(job);
        MessageBoxW(hwnd, L"检查更新失败：\n无法创建后台检查线程。",
                    L"检查更新失败", MB_OK | MB_ICONWARNING);
        return;
    }
    CloseHandle(hThread);
}

static void handle_check_done(HWND hwnd, CheckResult *res) {
    set_checking_ui(FALSE);
    if (!res)
        return;

    if (res->status == CHECK_OK) {
        write_last_check_timestamp(g_install_dir);

        WCHAR local_ver[256];
        read_local_version(g_install_dir, local_ver, sizeof(local_ver) / sizeof(local_ver[0]));
        _snwprintf(g_ver_text, sizeof(g_ver_text) / sizeof(g_ver_text[0]), L"当前版本：%s", local_ver);
        SetWindowTextW(g_lbl_ver, g_ver_text);

        if (wcscmp(local_ver, res->latest_tag) == 0) {
            WCHAR msg[512];
            _snwprintf(msg, sizeof(msg) / sizeof(msg[0]),
                       L"当前已是最新版本 (%s)，无需更新。", local_ver);
            MessageBoxW(hwnd, msg, L"检查更新", MB_OK | MB_ICONINFORMATION);
        } else {
            WCHAR msg[768];
            _snwprintf(msg, sizeof(msg) / sizeof(msg[0]),
                       L"检测到新版本：%s\n当前版本：%s\n\n是否立即下载并更新？（将保留你的个人配置）",
                       res->latest_tag, local_ver);
            int ans = MessageBoxW(hwnd, msg, L"发现新版本", MB_YESNO | MB_ICONQUESTION);
            if (ans == IDYES) {
                if (launch_ps_updater(hwnd, res->used_proxy, res->proxy_url)) {
                    free(res);
                    DestroyWindow(hwnd);
                    return;
                }
            }
        }
    } else {
        WCHAR msg[768];
        _snwprintf(msg, sizeof(msg) / sizeof(msg[0]),
                   L"检查更新失败：\n%s",
                   res->error_msg[0] ? res->error_msg : L"未知错误");
        MessageBoxW(hwnd, msg, L"检查更新失败", MB_OK | MB_ICONWARNING);
    }

    free(res);
}

/* ---------- Window procedure ---------- */

static LRESULT CALLBACK main_wnd_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
    case WM_CREATE: {
        g_dpi = query_window_dpi(hwnd);
        rebuild_fonts();
        enable_rounded_corners(hwnd);

        WCHAR local_ver[256];
        read_local_version(g_install_dir, local_ver, sizeof(local_ver) / sizeof(local_ver[0]));
        _snwprintf(g_ver_text, sizeof(g_ver_text) / sizeof(g_ver_text[0]), L"当前版本：%s", local_ver);

        g_lbl_ver = CreateWindowExW(0, L"STATIC", g_ver_text,
                                    WS_CHILD | WS_VISIBLE | SS_LEFT | SS_ENDELLIPSIS | SS_NOPREFIX,
                                    0, 0, 100, 20, hwnd, (HMENU)(INT_PTR)IDC_LBL_VER, NULL, NULL);

        g_chk_proxy = CreateWindowExW(0, L"BUTTON", L"启用更新代理",
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                                      0, 0, 100, 20, hwnd, (HMENU)(INT_PTR)IDC_CHK_PROXY, NULL, NULL);

        g_btn_check = CreateWindowExW(0, L"BUTTON", L"检查更新",
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW | BS_DEFPUSHBUTTON,
                                      0, 0, 94, 32, hwnd, (HMENU)(INT_PTR)IDC_BTN_CHECK, NULL, NULL);

        g_btn_close = CreateWindowExW(0, L"BUTTON", L"关闭",
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                                      0, 0, 78, 32, hwnd, (HMENU)(INT_PTR)IDC_BTN_CLOSE, NULL, NULL);

        SetWindowSubclass(g_chk_proxy, ctrl_subclass_proc, 1, (DWORD_PTR)&g_chk_state);
        SetWindowSubclass(g_btn_check, ctrl_subclass_proc, 2, (DWORD_PTR)&g_btn_check_state);
        SetWindowSubclass(g_btn_close, ctrl_subclass_proc, 3, (DWORD_PTR)&g_btn_close_state);

        layout_controls(hwnd, TRUE);
        SetFocus(g_btn_check);
        return 0;
    }

    case WM_CTLCOLORSTATIC: {
        HDC hdc = (HDC)wp;
        SetBkColor(hdc, CLR_BG);
        SetTextColor(hdc, CLR_TEXT);
        return (LRESULT)g_bg_brush;
    }

    case WM_DRAWITEM: {
        const DRAWITEMSTRUCT *dis = (const DRAWITEMSTRUCT *)lp;
        if (!dis)
            break;
        if (dis->CtlID == IDC_BTN_CHECK) {
            draw_rounded_button(dis, TRUE, &g_btn_check_state);
            return TRUE;
        }
        if (dis->CtlID == IDC_BTN_CLOSE) {
            draw_rounded_button(dis, FALSE, &g_btn_close_state);
            return TRUE;
        }
        if (dis->CtlID == IDC_CHK_PROXY) {
            draw_win11_checkbox(dis, g_cfg.use_proxy, &g_chk_state);
            return TRUE;
        }
        break;
    }

    case WM_COMMAND: {
        int id = LOWORD(wp);
        int code = HIWORD(wp);
        if (id == IDC_CHK_PROXY && code == BN_CLICKED && !g_checking) {
            g_cfg.use_proxy = !g_cfg.use_proxy;
            save_config(g_install_dir, &g_cfg);
            InvalidateRect(g_chk_proxy, NULL, FALSE);
            return 0;
        }
        if (id == IDC_BTN_CHECK && code == BN_CLICKED) {
            start_update_check(hwnd);
            return 0;
        }
        if (id == IDC_BTN_CLOSE && code == BN_CLICKED) {
            DestroyWindow(hwnd);
            return 0;
        }
        break;
    }

    case WM_APP_CHECK_DONE:
        handle_check_done(hwnd, (CheckResult *)lp);
        return 0;

    case WM_DPICHANGED: {
        g_dpi = HIWORD(wp);
        rebuild_fonts();
        const RECT *suggested = (const RECT *)lp;
        if (suggested) {
            SetWindowPos(hwnd, NULL, suggested->left, suggested->top,
                         suggested->right - suggested->left,
                         suggested->bottom - suggested->top,
                         SWP_NOZORDER | SWP_NOACTIVATE);
        }
        layout_controls(hwnd, FALSE);
        InvalidateRect(hwnd, NULL, TRUE);
        return 0;
    }

    case WM_CLOSE:
        DestroyWindow(hwnd);
        return 0;

    case WM_DESTROY:
        EnterCriticalSection(&g_job_cs);
        if (g_active_job) {
            g_active_job->cancelled = TRUE;
            g_active_job->hwnd = NULL;
            g_active_job = NULL;
        }
        LeaveCriticalSection(&g_job_cs);
        PostQuitMessage(0);
        return 0;
    }

    return DefWindowProcW(hwnd, msg, wp, lp);
}

/* ---------- Headless stdout helper ---------- */

static void write_stdout_utf8(const char *s) {
    HANDLE hOut = GetStdHandle(STD_OUTPUT_HANDLE);
    if (!hOut || hOut == INVALID_HANDLE_VALUE)
        return;
    DWORD len = (DWORD)strlen(s);
    DWORD written = 0;
    WriteFile(hOut, s, len, &written, NULL);
}

/* ---------- Entry point ---------- */

int WINAPI WinMain(HINSTANCE hInst, HINSTANCE hPrevInst, LPSTR lpCmdLine, int nCmdShow) {
    (void)hPrevInst;
    (void)lpCmdLine;
    (void)nCmdShow;

    get_exe_dir(g_install_dir, sizeof(g_install_dir) / sizeof(g_install_dir[0]));

    BOOL check_only = FALSE;
    BOOL has_proxy_override = FALSE;
    BOOL proxy_override_val = FALSE;
    WCHAR proxy_url_override[512];
    proxy_url_override[0] = L'\0';

    int argc = 0;
    LPWSTR *argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (argv) {
        for (int i = 1; i < argc; i++) {
            if (_wcsicmp(argv[i], L"--install-dir") == 0 && i + 1 < argc) {
                wcsncpy(g_install_dir, argv[++i], (sizeof(g_install_dir) / sizeof(g_install_dir[0])) - 1);
                g_install_dir[(sizeof(g_install_dir) / sizeof(g_install_dir[0])) - 1] = L'\0';
                strip_trailing_slashes(g_install_dir);
            } else if (_wcsicmp(argv[i], L"--repo") == 0 && i + 1 < argc) {
                wcsncpy(g_repo, argv[++i], (sizeof(g_repo) / sizeof(g_repo[0])) - 1);
                g_repo[(sizeof(g_repo) / sizeof(g_repo[0])) - 1] = L'\0';
                trim_wide(g_repo);
            } else if (_wcsicmp(argv[i], L"--mpv-pid") == 0 && i + 1 < argc) {
                g_mpv_pid = (DWORD)_wtol(argv[++i]);
            } else if (_wcsicmp(argv[i], L"--owner-hwnd") == 0 && i + 1 < argc) {
                unsigned long long val = _wcstoui64(argv[++i], NULL, 10);
                if (val != 0) {
                    HWND candidate = (HWND)(uintptr_t)val;
                    if (IsWindow(candidate))
                        g_owner_hwnd = candidate;
                }
            } else if (_wcsicmp(argv[i], L"--check") == 0) {
                check_only = TRUE;
            } else if (_wcsicmp(argv[i], L"--use-proxy") == 0) {
                has_proxy_override = TRUE;
                proxy_override_val = TRUE;
            } else if (_wcsicmp(argv[i], L"--no-proxy") == 0) {
                has_proxy_override = TRUE;
                proxy_override_val = FALSE;
            } else if (_wcsicmp(argv[i], L"--proxy-url") == 0 && i + 1 < argc) {
                wcsncpy(proxy_url_override, argv[++i], (sizeof(proxy_url_override) / sizeof(proxy_url_override[0])) - 1);
                proxy_url_override[(sizeof(proxy_url_override) / sizeof(proxy_url_override[0])) - 1] = L'\0';
            }
        }
        LocalFree(argv);
    }

    if (g_repo[0] == L'\0')
        wcsncpy(g_repo, DEFAULT_REPO, (sizeof(g_repo) / sizeof(g_repo[0])) - 1);

    read_config(g_install_dir, &g_cfg);

    if (check_only) {
        BOOL use_p = has_proxy_override ? proxy_override_val : g_cfg.use_proxy;
        WCHAR p_url[512];
        if (proxy_url_override[0]) {
            wcsncpy(p_url, proxy_url_override, (sizeof(p_url) / sizeof(p_url[0])) - 1);
            p_url[(sizeof(p_url) / sizeof(p_url[0])) - 1] = L'\0';
        } else {
            utf8_to_wide(g_cfg.proxy_url, p_url, sizeof(p_url) / sizeof(p_url[0]));
        }

        CheckResult res;
        perform_check(g_repo, use_p, p_url, &res);

        char line[1024];
        if (res.status == CHECK_OK) {
            char tag_u8[512];
            wide_to_utf8(res.latest_tag, tag_u8, sizeof(tag_u8));
            _snprintf(line, sizeof(line), "OK\t%s\n", tag_u8);
            line[sizeof(line) - 1] = '\0';
            write_stdout_utf8(line);
            return 0;
        } else if (res.status == CHECK_RATELIMIT) {
            _snprintf(line, sizeof(line), "RATELIMIT\t%lu\n", (unsigned long)res.http_code);
            line[sizeof(line) - 1] = '\0';
            write_stdout_utf8(line);
            return 2;
        } else {
            char err_u8[768];
            wide_to_utf8(res.error_msg, err_u8, sizeof(err_u8));
            _snprintf(line, sizeof(line), "ERROR\t%s\n", err_u8);
            line[sizeof(line) - 1] = '\0';
            write_stdout_utf8(line);
            return 1;
        }
    }

    enable_high_dpi();
    InitializeCriticalSection(&g_job_cs);

    g_bg_brush = CreateSolidBrush(CLR_BG);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = main_wnd_proc;
    wc.hInstance = hInst;
    wc.hIcon = LoadIconW(NULL, IDI_APPLICATION);
    wc.hCursor = LoadCursorW(NULL, IDC_ARROW);
    wc.hbrBackground = g_bg_brush;
    wc.lpszClassName = L"MpvUpdaterGuiClass";
    if (!RegisterClassExW(&wc))
        return 1;

    HWND owner = (g_owner_hwnd && IsWindow(g_owner_hwnd)) ? g_owner_hwnd : NULL;
    g_owner_hwnd = owner;

    DWORD style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
    DWORD exstyle = owner ? 0 : WS_EX_TOOLWINDOW;

    g_hwnd = CreateWindowExW(exstyle,
                             L"MpvUpdaterGuiClass",
                             L"mpv 检查更新",
                             style,
                             CW_USEDEFAULT, CW_USEDEFAULT,
                             360, 180,
                             owner, NULL, hInst, NULL);
    if (!g_hwnd)
        return 1;

    ShowWindow(g_hwnd, SW_SHOW);
    UpdateWindow(g_hwnd);
    SetForegroundWindow(g_hwnd);

    MSG msg;
    while (GetMessageW(&msg, NULL, 0, 0) > 0) {
        if (msg.message == WM_KEYDOWN && g_hwnd) {
            if (msg.wParam == VK_ESCAPE) {
                PostMessageW(g_hwnd, WM_CLOSE, 0, 0);
                continue;
            }
            if (msg.wParam == VK_RETURN) {
                HWND focus = GetFocus();
                if (focus == g_btn_close) {
                    PostMessageW(g_hwnd, WM_COMMAND, MAKEWPARAM(IDC_BTN_CLOSE, BN_CLICKED), (LPARAM)g_btn_close);
                } else {
                    PostMessageW(g_hwnd, WM_COMMAND, MAKEWPARAM(IDC_BTN_CHECK, BN_CLICKED), (LPARAM)g_btn_check);
                }
                continue;
            }
        }
        if (!IsDialogMessageW(g_hwnd, &msg)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if (g_font_ui) DeleteObject(g_font_ui);
    if (g_font_ver) DeleteObject(g_font_ver);
    if (g_bg_brush) DeleteObject(g_bg_brush);
    return (int)msg.wParam;
}
