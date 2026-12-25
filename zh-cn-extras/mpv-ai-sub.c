/*
 * mpv-ai-sub.c — Native Win32 HiDPI settings GUI & AI/OpenCC subtitle translator
 * for mpv 简体中文汉化版 (Txyh-21/mpv).
 *
 * Modes:
 *   1. Settings GUI:
 *      mpv-ai-sub.exe --gui --config <ai_sub.json> [--tracks <tracks.json>] [--owner-hwnd <hwnd>]
 *        Exit 10 + stdout "TRANSLATE\t<sid>\n" -> user clicked "保存并翻译"
 *        Exit 0                               -> user clicked "保存"
 *        Exit 2                               -> user clicked "关闭" / cancelled
 *
 *   2. Translator worker:
 *      mpv-ai-sub.exe --translate --config <ai_sub.json> --input <sub_path>
 *                     --output <out_path> --title <video_title> --dict-dir <dict_dir>
 *        Stdout protocol (UTF-8 lines):
 *          PROGRESS\t<pct>\t<message>\n
 *          DONE\t<out_path>\n        (exit 0)
 *          NEED_CONFIG\n             (exit 3)
 *          ERROR\t<message>\n        (exit 1)
 *
 * Build (MinGW-w64):
 *   x86_64-w64-mingw32-gcc -O2 -s -Wall -Wextra -mwindows -static-libgcc \
 *       -finput-charset=UTF-8 zh-cn-extras/mpv-ai-sub.c zh-cn-extras/ai_sub_core.c \
 *       -o artifact/mpv-ai-sub.exe \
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
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

#include "ai_sub_core.h"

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

/* Control IDs */
#define IDC_CMB_TRACK        2001
#define IDC_CMB_LANG         2002
#define IDC_EDT_CUSTOM_LANG  2003
#define IDC_CMB_STYLE        2004
#define IDC_EDT_BASE_URL     2005
#define IDC_EDT_API_KEY      2006
#define IDC_BTN_TOGGLE_KEY   2007
#define IDC_EDT_MODEL        2008
#define IDC_CHK_PROXY        2009
#define IDC_CHK_SAVE_NEXT    2010
#define IDC_CHK_KEEP_ASS     2011
#define IDC_BTN_TRANSLATE    2012
#define IDC_BTN_SAVE         2013
#define IDC_BTN_CLOSE        2014
#define IDC_BTN_TEST         2015
#define IDC_LBL_TEST_STATUS  2016
#define IDC_CMB_THINKING     2017

#define WM_APP_TEST_DONE     (WM_APP + 10)

/* Win11 Fluent Light Palette */
#define CLR_BG            RGB(243, 243, 243)
#define CLR_TEXT          RGB(31, 31, 31)
#define CLR_TEXT_MUTED    RGB(102, 102, 102)
#define CLR_OK            RGB(16, 124, 16)
#define CLR_ERR           RGB(196, 43, 28)
#define CLR_PRIMARY       RGB(0, 103, 192)
#define CLR_PRIMARY_HOV   RGB(25, 117, 197)
#define CLR_PRIMARY_PRS   RGB(0, 90, 158)
#define CLR_SEC_BG        RGB(255, 255, 255)
#define CLR_SEC_HOV       RGB(249, 249, 249)
#define CLR_SEC_PRS       RGB(237, 237, 237)
#define CLR_SEC_BD        RGB(214, 214, 214)
#define CLR_SEC_BD_HOV    RGB(191, 191, 191)

typedef BOOL (WINAPI *PFN_SetProcessDpiAwarenessContext)(HANDLE);
typedef BOOL (WINAPI *PFN_SetProcessDPIAware)(void);
typedef UINT (WINAPI *PFN_GetDpiForWindow)(HWND);
typedef HRESULT (WINAPI *PFN_DwmSetWindowAttribute)(HWND, DWORD, LPCVOID, DWORD);

static PFN_GetDpiForWindow g_pfnGetDpiForWindow = NULL;

typedef struct {
    int id;
    WCHAR label[256];
} TrackItem;

typedef struct {
    BOOL hover;
    BOOL pressed;
} BtnState;

static const WCHAR *kPresetLangs[] = {
    L"简体中文",
    L"繁体中文",
    L"英语",
    L"日语",
    L"韩语",
    L"法语",
    L"德语",
    L"西班牙语",
    L"俄语",
    L"自定义"
};
static const int kPresetLangCount = (int)(sizeof(kPresetLangs) / sizeof(kPresetLangs[0]));

/* ============================================================================
 * Encoding & Filesystem Helpers
 * ========================================================================== */

static char *wide_to_utf8(const WCHAR *ws)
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

static WCHAR *utf8_to_wide(const char *s)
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

static void trim_utf8(char *s)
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

static void ensure_parent_dir_wide(const WCHAR *filepath)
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

static char *read_file_wide(const WCHAR *path, size_t *out_len)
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

static void write_stdout_utf8(const char *s)
{
    if (!s || !s[0])
        return;
    HANDLE hOut = GetStdHandle(STD_OUTPUT_HANDLE);
    if (hOut && hOut != INVALID_HANDLE_VALUE) {
        DWORD written = 0;
        WriteFile(hOut, s, (DWORD)strlen(s), &written, NULL);
    } else {
        fputs(s, stdout);
        fflush(stdout);
    }
}

static void emit_progress(int pct, const char *msg)
{
    char buf[1024];
    if (pct < 0) pct = 0;
    if (pct > 100) pct = 100;
    snprintf(buf, sizeof(buf), "PROGRESS\t%d\t%s\n", pct, msg ? msg : "");
    write_stdout_utf8(buf);
}

static void emit_error(const char *msg)
{
    char buf[2048];
    snprintf(buf, sizeof(buf), "ERROR\t%s\n", msg ? msg : "未知错误");
    write_stdout_utf8(buf);
}

/* ============================================================================
 * Minimal Tracks JSON Parser: [{"id":1,"label":"..."}, ...]
 * ========================================================================== */

static int parse_tracks_file(const WCHAR *path, TrackItem **out_items)
{
    *out_items = NULL;
    size_t len = 0;
    char *json = read_file_wide(path, &len);
    if (!json)
        return 0;

    int cap = 16;
    int count = 0;
    TrackItem *items = (TrackItem *)calloc((size_t)cap, sizeof(TrackItem));
    if (!items) {
        free(json);
        return 0;
    }

    const char *p = json;
    while ((p = strchr(p, '{')) != NULL) {
        const char *end = strchr(p, '}');
        if (!end)
            break;

        const char *id_key = strstr(p, "\"id\"");
        const char *lbl_key = strstr(p, "\"label\"");
        if (id_key && id_key < end && lbl_key && lbl_key < end) {
            const char *colon = strchr(id_key + 4, ':');
            int tid = colon && colon < end ? atoi(colon + 1) : 0;

            const char *lcolon = strchr(lbl_key + 7, ':');
            if (lcolon && lcolon < end) {
                const char *q = strchr(lcolon + 1, '"');
                if (q && q < end) {
                    q++;
                    StrBuf sb;
                    sb_init(&sb);
                    while (q < end && *q && *q != '"') {
                        if (*q == '\\' && q + 1 < end) {
                            q++;
                            if (*q == 'n') sb_append_char(&sb, ' ');
                            else if (*q == 't') sb_append_char(&sb, ' ');
                            else sb_append_char(&sb, *q);
                            q++;
                        } else {
                            sb_append_char(&sb, *q++);
                        }
                    }
                    if (tid > 0 && sb.data && sb.data[0]) {
                        if (count == cap) {
                            cap *= 2;
                            TrackItem *ni = (TrackItem *)realloc(items, (size_t)cap * sizeof(TrackItem));
                            if (!ni) {
                                sb_free(&sb);
                                break;
                            }
                            items = ni;
                        }
                        items[count].id = tid;
                        WCHAR *wl = utf8_to_wide(sb.data);
                        if (wl) {
                            wcsncpy(items[count].label, wl, 255);
                            items[count].label[255] = L'\0';
                            free(wl);
                            count++;
                        }
                    }
                    sb_free(&sb);
                }
            }
        }
        p = end + 1;
    }

    free(json);
    *out_items = items;
    return count;
}

/* ============================================================================
 * Win32 HiDPI & Win11 Fluent Settings GUI
 * ========================================================================== */

static AiSubConfig g_cfg;
static WCHAR g_config_path_w[MAX_PATH * 4];
static char g_config_path_u8[MAX_PATH * 4];
static TrackItem *g_tracks = NULL;
static int g_track_count = 0;

static UINT g_dpi = 96;
static HBRUSH g_bg_brush = NULL;
static HFONT g_font_ui = NULL;
static HFONT g_font_small = NULL;

static HWND g_hwnd = NULL;
static HWND g_cmb_track = NULL;
static HWND g_cmb_lang = NULL;
static HWND g_edt_custom_lang = NULL;
static HWND g_cmb_style = NULL;
static HWND g_edt_base_url = NULL;
static HWND g_edt_api_key = NULL;
static HWND g_btn_toggle_key = NULL;
static HWND g_edt_model = NULL;
static HWND g_cmb_thinking = NULL;
static HWND g_chk_proxy = NULL;
static HWND g_chk_save_next = NULL;
static HWND g_chk_keep_ass = NULL;
static HWND g_btn_translate = NULL;
static HWND g_btn_save = NULL;
static HWND g_btn_close = NULL;
static HWND g_btn_test = NULL;
static HWND g_lbl_test_status = NULL;

static const WCHAR *kThinkingLabels[] = {
    L"默认（不指定）",
    L"关闭 (off)",
    L"低 (low)",
    L"中 (medium)",
    L"高 (high)"
};
static const char *kThinkingValues[] = {
    "auto",
    "none",
    "low",
    "medium",
    "high"
};
static const int kThinkingCount = (int)(sizeof(kThinkingValues) / sizeof(kThinkingValues[0]));

static BOOL g_key_visible = FALSE;
static int g_exit_code = 2;
static int g_selected_sid = 0;
static BOOL g_testing = FALSE;
static COLORREF g_test_color = CLR_TEXT_MUTED;
static volatile LONG g_gui_closing = 0;

static BtnState g_st_translate = { FALSE, FALSE };
static BtnState g_st_save = { FALSE, FALSE };
static BtnState g_st_close = { FALSE, FALSE };
static BtnState g_st_toggle = { FALSE, FALSE };
static BtnState g_st_test = { FALSE, FALSE };

typedef struct {
    SubDoc *doc;
    const char *out_path_u8;
    const WCHAR *progress_file_w;
    bool bilingual;
    bool preserve_ass;
    size_t last_flushed;
} StreamFlushCtx;

/* Forward declarations for HTTP helpers used by Test Connection thread */
static bool build_endpoint_url(const char *base_url, char *out_url, size_t out_size);
static bool is_local_endpoint(const char *url);
static bool winhttp_chat_request(const char *endpoint_url,
                                 const char *api_key,
                                 bool use_proxy,
                                 const char *req_json,
                                 size_t req_len,
                                 size_t total_entries,
                                 size_t base_done,
                                 StreamFlushCtx *sctx,
                                 StrBuf *out_content,
                                 char *out_finish_reason,
                                 size_t fr_size,
                                 char *err_msg,
                                 size_t err_size);

typedef struct {
    HWND hwnd;
    char base_url[512];
    char api_key[512];
    char model[128];
    char reasoning_effort[32];
    bool use_proxy;
} TestApiJob;

typedef struct {
    bool ok;
    WCHAR message[512];
} TestApiResult;

static DWORD WINAPI api_test_thread_proc(LPVOID param)
{
    TestApiJob *job = (TestApiJob *)param;
    TestApiResult *res = (TestApiResult *)calloc(1, sizeof(TestApiResult));
    if (!job || !res) {
        free(job);
        free(res);
        return 0;
    }

    char endpoint[640] = {0};
    char err_msg[512] = {0};
    if (!build_endpoint_url(job->base_url, endpoint, sizeof(endpoint))) {
        res->ok = false;
        wcsncpy(res->message, L"failed（API Base URL 格式无效）", 511);
    } else if (!job->api_key[0] && !is_local_endpoint(endpoint)) {
        res->ok = false;
        wcsncpy(res->message, L"failed（请先填写 API Key）", 511);
    } else {
        StrBuf req_json;
        sb_init(&req_json);
        StrBuf reply;
        sb_init(&reply);
        char finish_reason[64] = {0};

        if (!ai_sub_build_test_request_json(job->model, job->reasoning_effort, &req_json)) {
            res->ok = false;
            wcsncpy(res->message, L"failed（构造测试请求失败）", 511);
        } else if (!winhttp_chat_request(endpoint, job->api_key, job->use_proxy,
                                         req_json.data, req_json.len, 0, 0, NULL,
                                         &reply, finish_reason, sizeof(finish_reason),
                                         err_msg, sizeof(err_msg))) {
            res->ok = false;
            char full[600];
            snprintf(full, sizeof(full), "failed（%s）", err_msg[0] ? err_msg : "连接失败或无回复");
            WCHAR *w = utf8_to_wide(full);
            if (w) {
                wcsncpy(res->message, w, 511);
                free(w);
            } else {
                wcsncpy(res->message, L"failed", 511);
            }
        } else {
            char trimmed[256] = {0};
            if (reply.data) {
                /* Strip &nbsp; and normalize newlines/tabs to single spaces */
                size_t out_i = 0;
                for (const char *p = reply.data; *p && out_i + 1 < sizeof(trimmed); ) {
                    if (strncmp(p, "&nbsp;", 6) == 0) {
                        p += 6;
                        if (out_i > 0 && trimmed[out_i - 1] != ' ')
                            trimmed[out_i++] = ' ';
                    } else if (*p == '\r' || *p == '\n' || *p == '\t') {
                        p++;
                        if (out_i > 0 && trimmed[out_i - 1] != ' ')
                            trimmed[out_i++] = ' ';
                    } else {
                        trimmed[out_i++] = *p++;
                    }
                }
                trimmed[out_i] = '\0';
                trim_utf8(trimmed);
            }
            if (ai_sub_check_test_reply(trimmed)) {
                res->ok = true;
                char ok_buf[360];
                snprintf(ok_buf, sizeof(ok_buf), "连接成功（AI 回复：%s）", trimmed);
                WCHAR *w = utf8_to_wide(ok_buf);
                if (w) {
                    wcsncpy(res->message, w, 511);
                    free(w);
                } else {
                    wcsncpy(res->message, L"连接成功 (success)", 511);
                }
            } else {
                res->ok = false;
                char fail_buf[360];
                if (trimmed[0])
                    snprintf(fail_buf, sizeof(fail_buf), "failed（AI 回复：%s）", trimmed);
                else
                    snprintf(fail_buf, sizeof(fail_buf), "failed（AI 无回复）");
                WCHAR *w = utf8_to_wide(fail_buf);
                if (w) {
                    wcsncpy(res->message, w, 511);
                    free(w);
                } else {
                    wcsncpy(res->message, L"failed", 511);
                }
            }
        }
        sb_free(&req_json);
        sb_free(&reply);
    }

    HWND target = job->hwnd;
    free(job);
    if (InterlockedCompareExchange(&g_gui_closing, 0, 0) == 0 && IsWindow(target)) {
        if (!PostMessageW(target, WM_APP_TEST_DONE, 0, (LPARAM)res))
            free(res);
    } else {
        free(res);
    }
    return 0;
}

static int dpi_scale(int px)
{
    return MulDiv(px, (int)g_dpi, 96);
}

static void enable_high_dpi(void)
{
    HMODULE user32 = GetModuleHandleW(L"user32.dll");
    if (!user32)
        return;
    g_pfnGetDpiForWindow = (PFN_GetDpiForWindow)(void *)GetProcAddress(user32, "GetDpiForWindow");
    PFN_SetProcessDpiAwarenessContext pfnCtx =
        (PFN_SetProcessDpiAwarenessContext)(void *)GetProcAddress(user32, "SetProcessDpiAwarenessContext");
    if (pfnCtx && pfnCtx((HANDLE)(intptr_t)-4))
        return;
    PFN_SetProcessDPIAware pfnAware =
        (PFN_SetProcessDPIAware)(void *)GetProcAddress(user32, "SetProcessDPIAware");
    if (pfnAware)
        pfnAware();
}

static UINT query_window_dpi(HWND hwnd)
{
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

static void enable_rounded_corners(HWND hwnd)
{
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

static BtnState *btn_state_for_id(int id)
{
    switch (id) {
    case IDC_BTN_TRANSLATE:  return &g_st_translate;
    case IDC_BTN_SAVE:       return &g_st_save;
    case IDC_BTN_CLOSE:      return &g_st_close;
    case IDC_BTN_TOGGLE_KEY: return &g_st_toggle;
    case IDC_BTN_TEST:       return &g_st_test;
    default:                 return NULL;
    }
}

static LRESULT CALLBACK modern_btn_subclass(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam,
                                            UINT_PTR uIdSubclass, DWORD_PTR dwRefData)
{
    (void)uIdSubclass;
    BtnState *st = (BtnState *)dwRefData;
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
        if (st) {
            st->pressed = FALSE;
            InvalidateRect(hwnd, NULL, FALSE);
        }
        break;
    case WM_NCDESTROY:
        RemoveWindowSubclass(hwnd, modern_btn_subclass, uIdSubclass);
        break;
    }
    return DefSubclassProc(hwnd, msg, wParam, lParam);
}

static void draw_modern_button(const DRAWITEMSTRUCT *dis, BOOL primary)
{
    HDC hdc = dis->hDC;
    RECT rc = dis->rcItem;
    BtnState *st = btn_state_for_id((int)dis->CtlID);
    BOOL pressed = (dis->itemState & ODS_SELECTED) || (st && st->pressed);
    BOOL hover = (st && st->hover);

    FillRect(hdc, &rc, g_bg_brush);

    COLORREF bg, bd, fg;
    if (primary) {
        bg = pressed ? CLR_PRIMARY_PRS : (hover ? CLR_PRIMARY_HOV : CLR_PRIMARY);
        bd = bg;
        fg = RGB(255, 255, 255);
    } else {
        bg = pressed ? CLR_SEC_PRS : (hover ? CLR_SEC_HOV : CLR_SEC_BG);
        bd = hover ? CLR_SEC_BD_HOV : CLR_SEC_BD;
        fg = CLR_TEXT;
    }

    int rad = dpi_scale(5);
    HBRUSH hbr = CreateSolidBrush(bg);
    HPEN hpen = CreatePen(PS_SOLID, 1, bd);
    HGDIOBJ oldBr = SelectObject(hdc, hbr);
    HGDIOBJ oldPen = SelectObject(hdc, hpen);
    RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, rad * 2, rad * 2);
    SelectObject(hdc, oldBr);
    SelectObject(hdc, oldPen);
    DeleteObject(hbr);
    DeleteObject(hpen);

    WCHAR text[128] = {0};
    GetWindowTextW(dis->hwndItem, text, 127);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, fg);
    HGDIOBJ oldFont = SelectObject(hdc, g_font_ui);
    DrawTextW(hdc, text, -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    SelectObject(hdc, oldFont);
}

static void get_edit_utf8(HWND hwnd, char *dst, size_t dst_size)
{
    if (!dst || dst_size == 0)
        return;
    dst[0] = '\0';
    int len = GetWindowTextLengthW(hwnd);
    if (len <= 0)
        return;
    WCHAR *ws = (WCHAR *)malloc((size_t)(len + 1) * sizeof(WCHAR));
    if (!ws)
        return;
    GetWindowTextW(hwnd, ws, len + 1);
    char *u8 = wide_to_utf8(ws);
    free(ws);
    if (u8) {
        trim_utf8(u8);
        strncpy(dst, u8, dst_size - 1);
        dst[dst_size - 1] = '\0';
        free(u8);
    }
}

static void set_edit_utf8(HWND hwnd, const char *s)
{
    WCHAR *ws = utf8_to_wide(s ? s : "");
    if (ws) {
        SetWindowTextW(hwnd, ws);
        free(ws);
    }
}

static void update_custom_lang_enabled(void)
{
    int sel = (int)SendMessageW(g_cmb_lang, CB_GETCURSEL, 0, 0);
    BOOL is_custom = (sel == kPresetLangCount - 1);
    SetWindowPos(g_cmb_lang, NULL, 0, 0,
                 dpi_scale(is_custom ? 170 : 372), dpi_scale(260),
                 SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    EnableWindow(g_edt_custom_lang, is_custom);
    ShowWindow(g_edt_custom_lang, is_custom ? SW_SHOW : SW_HIDE);
}

static void collect_and_save_config(void)
{
    int lang_idx = (int)SendMessageW(g_cmb_lang, CB_GETCURSEL, 0, 0);
    if (lang_idx >= 0 && lang_idx < kPresetLangCount) {
        char *u8 = wide_to_utf8(kPresetLangs[lang_idx]);
        if (u8) {
            strncpy(g_cfg.target_lang, u8, sizeof(g_cfg.target_lang) - 1);
            g_cfg.target_lang[sizeof(g_cfg.target_lang) - 1] = '\0';
            free(u8);
        }
    }
    get_edit_utf8(g_edt_custom_lang, g_cfg.custom_lang, sizeof(g_cfg.custom_lang));

    int style_idx = (int)SendMessageW(g_cmb_style, CB_GETCURSEL, 0, 0);
    strcpy(g_cfg.output_mode, style_idx == 1 ? "bilingual" : "pure");

    get_edit_utf8(g_edt_base_url, g_cfg.api_base_url, sizeof(g_cfg.api_base_url));
    if (!g_cfg.api_base_url[0])
        strcpy(g_cfg.api_base_url, "https://api.openai.com/v1");

    get_edit_utf8(g_edt_api_key, g_cfg.api_key, sizeof(g_cfg.api_key));

    get_edit_utf8(g_edt_model, g_cfg.model, sizeof(g_cfg.model));
    if (!g_cfg.model[0])
        strcpy(g_cfg.model, "gpt-4o-mini");

    int think_idx = (int)SendMessageW(g_cmb_thinking, CB_GETCURSEL, 0, 0);
    if (think_idx >= 0 && think_idx < kThinkingCount)
        strcpy(g_cfg.reasoning_effort, kThinkingValues[think_idx]);
    else
        strcpy(g_cfg.reasoning_effort, "auto");

    g_cfg.use_proxy = (SendMessageW(g_chk_proxy, BM_GETCHECK, 0, 0) == BST_CHECKED);
    g_cfg.save_next_to_video = (SendMessageW(g_chk_save_next, BM_GETCHECK, 0, 0) == BST_CHECKED);
    g_cfg.preserve_ass_styles = (SendMessageW(g_chk_keep_ass, BM_GETCHECK, 0, 0) == BST_CHECKED);

    int trk_idx = (int)SendMessageW(g_cmb_track, CB_GETCURSEL, 0, 0);
    if (trk_idx > 0 && trk_idx <= g_track_count)
        g_selected_sid = g_tracks[trk_idx - 1].id;
    else
        g_selected_sid = 0;

    ensure_parent_dir_wide(g_config_path_w);
    ai_sub_config_save(g_config_path_u8, &g_cfg);
}

static HWND add_label(HWND parent, const WCHAR *text, int x, int y, int w, int h, HFONT font)
{
    HWND hw = CreateWindowExW(0, L"STATIC", text,
                              WS_CHILD | WS_VISIBLE | SS_LEFT,
                              dpi_scale(x), dpi_scale(y), dpi_scale(w), dpi_scale(h),
                              parent, NULL, GetModuleHandleW(NULL), NULL);
    SendMessageW(hw, WM_SETFONT, (WPARAM)font, TRUE);
    return hw;
}

static LRESULT CALLBACK gui_wnd_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam)
{
    switch (msg) {
    case WM_CREATE: {
        g_dpi = query_window_dpi(hwnd);
        g_bg_brush = CreateSolidBrush(CLR_BG);
        g_font_ui = CreateFontW(-dpi_scale(14), 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                                DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Microsoft YaHei UI");
        g_font_small = CreateFontW(-dpi_scale(12), 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                                   DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                   CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Microsoft YaHei UI");

        int lx = 24, lw = 112;
        int rx = 144, rw = 372;
        int y = 20, row = 38;

        /* Row 1: Source subtitle track */
        add_label(hwnd, L"待翻译字幕", lx, y + 4, lw, 22, g_font_ui);
        g_cmb_track = CreateWindowExW(0, L"COMBOBOX", NULL,
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST | WS_VSCROLL,
                                      dpi_scale(rx), dpi_scale(y), dpi_scale(rw), dpi_scale(220),
                                      hwnd, (HMENU)(intptr_t)IDC_CMB_TRACK, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_cmb_track, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        SendMessageW(g_cmb_track, CB_ADDSTRING, 0, (LPARAM)L"自动（当前选中字幕）");
        for (int i = 0; i < g_track_count; i++)
            SendMessageW(g_cmb_track, CB_ADDSTRING, 0, (LPARAM)g_tracks[i].label);
        SendMessageW(g_cmb_track, CB_SETCURSEL, 0, 0);
        y += row;

        /* Row 2: Target language + custom edit */
        add_label(hwnd, L"目标语言", lx, y + 4, lw, 22, g_font_ui);
        g_cmb_lang = CreateWindowExW(0, L"COMBOBOX", NULL,
                                     WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST | WS_VSCROLL,
                                     dpi_scale(rx), dpi_scale(y), dpi_scale(170), dpi_scale(260),
                                     hwnd, (HMENU)(intptr_t)IDC_CMB_LANG, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_cmb_lang, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        int sel_lang = 0;
        WCHAR *cfg_lang_w = utf8_to_wide(g_cfg.target_lang);
        for (int i = 0; i < kPresetLangCount; i++) {
            SendMessageW(g_cmb_lang, CB_ADDSTRING, 0, (LPARAM)kPresetLangs[i]);
            if (cfg_lang_w && wcscmp(cfg_lang_w, kPresetLangs[i]) == 0)
                sel_lang = i;
        }
        free(cfg_lang_w);
        SendMessageW(g_cmb_lang, CB_SETCURSEL, (WPARAM)sel_lang, 0);

        g_edt_custom_lang = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"",
                                            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                            dpi_scale(rx + 180), dpi_scale(y), dpi_scale(rw - 180), dpi_scale(28),
                                            hwnd, (HMENU)(intptr_t)IDC_EDT_CUSTOM_LANG, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_edt_custom_lang, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        SendMessageW(g_edt_custom_lang, EM_SETCUEBANNER, TRUE, (LPARAM)L"自定义目标语言名称");
        set_edit_utf8(g_edt_custom_lang, g_cfg.custom_lang);
        update_custom_lang_enabled();
        y += row;

        /* Row 3: Output style */
        add_label(hwnd, L"输出样式", lx, y + 4, lw, 22, g_font_ui);
        g_cmb_style = CreateWindowExW(0, L"COMBOBOX", NULL,
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST,
                                      dpi_scale(rx), dpi_scale(y), dpi_scale(rw), dpi_scale(120),
                                      hwnd, (HMENU)(intptr_t)IDC_CMB_STYLE, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_cmb_style, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        SendMessageW(g_cmb_style, CB_ADDSTRING, 0, (LPARAM)L"仅译文（默认）");
        SendMessageW(g_cmb_style, CB_ADDSTRING, 0, (LPARAM)L"双语（译文 + 原文）");
        SendMessageW(g_cmb_style, CB_SETCURSEL,
                     strcmp(g_cfg.output_mode, "bilingual") == 0 ? 1 : 0, 0);
        y += row + 6;

        /* Row 4: API Base URL */
        add_label(hwnd, L"API Base URL", lx, y + 4, lw, 22, g_font_ui);
        g_edt_base_url = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"",
                                         WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                         dpi_scale(rx), dpi_scale(y), dpi_scale(rw), dpi_scale(28),
                                         hwnd, (HMENU)(intptr_t)IDC_EDT_BASE_URL, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_edt_base_url, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        set_edit_utf8(g_edt_base_url, g_cfg.api_base_url);
        y += row;

        /* Row 5: API Key + Show/Hide */
        add_label(hwnd, L"API Key", lx, y + 4, lw, 22, g_font_ui);
        g_edt_api_key = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"",
                                        WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL | ES_PASSWORD,
                                        dpi_scale(rx), dpi_scale(y), dpi_scale(rw - 72), dpi_scale(28),
                                        hwnd, (HMENU)(intptr_t)IDC_EDT_API_KEY, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_edt_api_key, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        set_edit_utf8(g_edt_api_key, g_cfg.api_key);

        g_btn_toggle_key = CreateWindowExW(0, L"BUTTON", L"显示",
                                           WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                                           dpi_scale(rx + rw - 64), dpi_scale(y), dpi_scale(64), dpi_scale(28),
                                           hwnd, (HMENU)(intptr_t)IDC_BTN_TOGGLE_KEY, GetModuleHandleW(NULL), NULL);
        SetWindowSubclass(g_btn_toggle_key, modern_btn_subclass, 1, (DWORD_PTR)&g_st_toggle);
        y += row;

        /* Row 6: Model */
        add_label(hwnd, L"模型 (Model)", lx, y + 4, lw, 22, g_font_ui);
        g_edt_model = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"",
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                      dpi_scale(rx), dpi_scale(y), dpi_scale(rw), dpi_scale(28),
                                      hwnd, (HMENU)(intptr_t)IDC_EDT_MODEL, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_edt_model, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        set_edit_utf8(g_edt_model, g_cfg.model);
        y += row;

        /* Row 7: Reasoning / Thinking Effort */
        add_label(hwnd, L"思考强度", lx, y + 4, lw, 22, g_font_ui);
        g_cmb_thinking = CreateWindowExW(0, L"COMBOBOX", NULL,
                                         WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST,
                                         dpi_scale(rx), dpi_scale(y), dpi_scale(rw), dpi_scale(180),
                                         hwnd, (HMENU)(intptr_t)IDC_CMB_THINKING, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_cmb_thinking, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        int sel_think = 0;
        for (int i = 0; i < kThinkingCount; i++) {
            SendMessageW(g_cmb_thinking, CB_ADDSTRING, 0, (LPARAM)kThinkingLabels[i]);
            if (strcmp(g_cfg.reasoning_effort, kThinkingValues[i]) == 0 ||
                (i == 1 && strcmp(g_cfg.reasoning_effort, "off") == 0)) {
                sel_think = i;
            }
        }
        SendMessageW(g_cmb_thinking, CB_SETCURSEL, (WPARAM)sel_think, 0);
        y += row + 6;

        /* Checkboxes */
        g_chk_proxy = CreateWindowExW(0, L"BUTTON", L"启用系统代理（读取 Windows 系统代理）",
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                                      dpi_scale(rx), dpi_scale(y), dpi_scale(rw), dpi_scale(24),
                                      hwnd, (HMENU)(intptr_t)IDC_CHK_PROXY, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_chk_proxy, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        SendMessageW(g_chk_proxy, BM_SETCHECK, g_cfg.use_proxy ? BST_CHECKED : BST_UNCHECKED, 0);
        y += 30;

        g_chk_save_next = CreateWindowExW(0, L"BUTTON", L"保存到视频同目录（默认保存至临时缓存目录）",
                                          WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                                          dpi_scale(rx), dpi_scale(y), dpi_scale(rw), dpi_scale(24),
                                          hwnd, (HMENU)(intptr_t)IDC_CHK_SAVE_NEXT, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_chk_save_next, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        SendMessageW(g_chk_save_next, BM_SETCHECK, g_cfg.save_next_to_video ? BST_CHECKED : BST_UNCHECKED, 0);
        y += 30;

        g_chk_keep_ass = CreateWindowExW(0, L"BUTTON", L"保留原 ASS 样式与位置标签",
                                         WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                                         dpi_scale(rx), dpi_scale(y), dpi_scale(rw), dpi_scale(24),
                                         hwnd, (HMENU)(intptr_t)IDC_CHK_KEEP_ASS, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_chk_keep_ass, WM_SETFONT, (WPARAM)g_font_ui, TRUE);
        SendMessageW(g_chk_keep_ass, BM_SETCHECK, g_cfg.preserve_ass_styles ? BST_CHECKED : BST_UNCHECKED, 0);
        y += 36;

        /* Hint */
        add_label(hwnd, L"说明：简繁中文互转自动使用本地 OpenCC 词库，不消耗 API；所有选项自动全局记住。",
                  lx, y, 492, 20, g_font_small);
        y += 24;

        /* API Test Status */
        g_lbl_test_status = CreateWindowExW(0, L"STATIC", L"",
                                            WS_CHILD | WS_VISIBLE | SS_LEFT | SS_ENDELLIPSIS | SS_NOPREFIX,
                                            dpi_scale(lx), dpi_scale(y), dpi_scale(492), dpi_scale(22),
                                            hwnd, (HMENU)(intptr_t)IDC_LBL_TEST_STATUS, GetModuleHandleW(NULL), NULL);
        SendMessageW(g_lbl_test_status, WM_SETFONT, (WPARAM)g_font_small, TRUE);
        y += 30;

        /* Bottom buttons */
        g_btn_test = CreateWindowExW(0, L"BUTTON", L"测试连接",
                                     WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                                     dpi_scale(lx), dpi_scale(y), dpi_scale(96), dpi_scale(34),
                                     hwnd, (HMENU)(intptr_t)IDC_BTN_TEST, GetModuleHandleW(NULL), NULL);
        SetWindowSubclass(g_btn_test, modern_btn_subclass, 1, (DWORD_PTR)&g_st_test);

        g_btn_translate = CreateWindowExW(0, L"BUTTON", L"保存并翻译",
                                          WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                                          dpi_scale(224), dpi_scale(y), dpi_scale(116), dpi_scale(34),
                                          hwnd, (HMENU)(intptr_t)IDC_BTN_TRANSLATE, GetModuleHandleW(NULL), NULL);
        SetWindowSubclass(g_btn_translate, modern_btn_subclass, 1, (DWORD_PTR)&g_st_translate);

        g_btn_save = CreateWindowExW(0, L"BUTTON", L"保存",
                                     WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                                     dpi_scale(350), dpi_scale(y), dpi_scale(78), dpi_scale(34),
                                     hwnd, (HMENU)(intptr_t)IDC_BTN_SAVE, GetModuleHandleW(NULL), NULL);
        SetWindowSubclass(g_btn_save, modern_btn_subclass, 1, (DWORD_PTR)&g_st_save);

        g_btn_close = CreateWindowExW(0, L"BUTTON", L"关闭",
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                                      dpi_scale(438), dpi_scale(y), dpi_scale(78), dpi_scale(34),
                                      hwnd, (HMENU)(intptr_t)IDC_BTN_CLOSE, GetModuleHandleW(NULL), NULL);
        SetWindowSubclass(g_btn_close, modern_btn_subclass, 1, (DWORD_PTR)&g_st_close);

        enable_rounded_corners(hwnd);
        return 0;
    }

    case WM_CTLCOLORSTATIC:
    case WM_CTLCOLORBTN: {
        HDC hdc = (HDC)wParam;
        HWND ctl = (HWND)lParam;
        SetBkColor(hdc, CLR_BG);
        if (ctl == g_lbl_test_status)
            SetTextColor(hdc, g_test_color);
        else
            SetTextColor(hdc, CLR_TEXT);
        return (LRESULT)g_bg_brush;
    }

    case WM_DRAWITEM: {
        const DRAWITEMSTRUCT *dis = (const DRAWITEMSTRUCT *)lParam;
        if (dis && dis->CtlType == ODT_BUTTON) {
            draw_modern_button(dis, dis->CtlID == IDC_BTN_TRANSLATE);
            return TRUE;
        }
        break;
    }

    case WM_APP_TEST_DONE: {
        TestApiResult *res = (TestApiResult *)lParam;
        g_testing = FALSE;
        EnableWindow(g_btn_test, TRUE);
        SetWindowTextW(g_btn_test, L"测试连接");
        InvalidateRect(g_btn_test, NULL, FALSE);
        if (res) {
            g_test_color = res->ok ? CLR_OK : CLR_ERR;
            SetWindowTextW(g_lbl_test_status, res->message);
            InvalidateRect(g_lbl_test_status, NULL, TRUE);
            free(res);
        }
        return 0;
    }

    case WM_COMMAND: {
        int id = LOWORD(wParam);
        int code = HIWORD(wParam);
        if (id == IDC_CMB_LANG && code == CBN_SELCHANGE) {
            update_custom_lang_enabled();
            return 0;
        }
        if (id == IDC_BTN_TOGGLE_KEY && code == BN_CLICKED) {
            g_key_visible = !g_key_visible;
            SendMessageW(g_edt_api_key, EM_SETPASSWORDCHAR, g_key_visible ? 0 : (WPARAM)L'●', 0);
            SetWindowTextW(g_btn_toggle_key, g_key_visible ? L"隐藏" : L"显示");
            InvalidateRect(g_edt_api_key, NULL, TRUE);
            return 0;
        }
        if (id == IDC_BTN_TEST && code == BN_CLICKED) {
            if (g_testing)
                return 0;
            TestApiJob *job = (TestApiJob *)calloc(1, sizeof(TestApiJob));
            if (!job)
                return 0;
            job->hwnd = hwnd;
            get_edit_utf8(g_edt_base_url, job->base_url, sizeof(job->base_url));
            if (!job->base_url[0])
                strcpy(job->base_url, "https://api.openai.com/v1");
            get_edit_utf8(g_edt_api_key, job->api_key, sizeof(job->api_key));
            get_edit_utf8(g_edt_model, job->model, sizeof(job->model));
            if (!job->model[0])
                strcpy(job->model, "gpt-4o-mini");
            int think_idx = (int)SendMessageW(g_cmb_thinking, CB_GETCURSEL, 0, 0);
            if (think_idx >= 0 && think_idx < kThinkingCount)
                strcpy(job->reasoning_effort, kThinkingValues[think_idx]);
            else
                strcpy(job->reasoning_effort, "auto");
            job->use_proxy = (SendMessageW(g_chk_proxy, BM_GETCHECK, 0, 0) == BST_CHECKED);

            g_testing = TRUE;
            g_test_color = CLR_TEXT_MUTED;
            EnableWindow(g_btn_test, FALSE);
            SetWindowTextW(g_btn_test, L"测试中...");
            SetWindowTextW(g_lbl_test_status, L"正在发送测试请求 (please answer success)...");
            InvalidateRect(g_btn_test, NULL, FALSE);
            InvalidateRect(g_lbl_test_status, NULL, TRUE);

            HANDLE hThread = CreateThread(NULL, 0, api_test_thread_proc, job, 0, NULL);
            if (hThread) {
                CloseHandle(hThread);
            } else {
                free(job);
                g_testing = FALSE;
                EnableWindow(g_btn_test, TRUE);
                SetWindowTextW(g_btn_test, L"测试连接");
                g_test_color = CLR_ERR;
                SetWindowTextW(g_lbl_test_status, L"failed（创建测试线程失败）");
            }
            return 0;
        }
        if (id == IDC_BTN_TRANSLATE && code == BN_CLICKED) {
            collect_and_save_config();
            g_exit_code = 10;
            DestroyWindow(hwnd);
            return 0;
        }
        if (id == IDC_BTN_SAVE && code == BN_CLICKED) {
            collect_and_save_config();
            g_exit_code = 0;
            DestroyWindow(hwnd);
            return 0;
        }
        if ((id == IDC_BTN_CLOSE && code == BN_CLICKED) || id == IDCANCEL) {
            g_exit_code = 2;
            DestroyWindow(hwnd);
            return 0;
        }
        break;
    }

    case WM_CLOSE:
        g_exit_code = 2;
        DestroyWindow(hwnd);
        return 0;

    case WM_DESTROY:
        InterlockedExchange(&g_gui_closing, 1);
        if (g_bg_brush) DeleteObject(g_bg_brush);
        if (g_font_ui) DeleteObject(g_font_ui);
        if (g_font_small) DeleteObject(g_font_small);
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wParam, lParam);
}

static int run_gui_mode(const WCHAR *config_w, const WCHAR *tracks_w, HWND owner_hwnd)
{
    enable_high_dpi();
    INITCOMMONCONTROLSEX icc = { sizeof(icc), ICC_STANDARD_CLASSES };
    InitCommonControlsEx(&icc);

    if (owner_hwnd && !IsWindow(owner_hwnd))
        owner_hwnd = NULL;

    wcsncpy(g_config_path_w, config_w, (sizeof(g_config_path_w) / sizeof(g_config_path_w[0])) - 1);
    char *cfg_u8 = wide_to_utf8(config_w);
    if (cfg_u8) {
        strncpy(g_config_path_u8, cfg_u8, sizeof(g_config_path_u8) - 1);
        free(cfg_u8);
    }
    ai_sub_config_load(g_config_path_u8, &g_cfg);

    if (tracks_w && tracks_w[0])
        g_track_count = parse_tracks_file(tracks_w, &g_tracks);

    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = gui_wnd_proc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.hCursor = LoadCursorW(NULL, IDC_ARROW);
    wc.hbrBackground = CreateSolidBrush(CLR_BG);
    wc.lpszClassName = L"MpvAiSubSettingsWnd";
    RegisterClassExW(&wc);

    g_dpi = query_window_dpi(owner_hwnd);
    DWORD style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
    DWORD ex_style = owner_hwnd ? 0 : WS_EX_TOOLWINDOW;
    RECT rc = { 0, 0, dpi_scale(544), dpi_scale(544) };
    AdjustWindowRectEx(&rc, style, FALSE, ex_style);
    int win_w = rc.right - rc.left;
    int win_h = rc.bottom - rc.top;

    int x = 0;
    int y = 0;
    RECT owner_rc;
    if (owner_hwnd && GetWindowRect(owner_hwnd, &owner_rc)) {
        x = owner_rc.left + ((owner_rc.right - owner_rc.left) - win_w) / 2;
        y = owner_rc.top + ((owner_rc.bottom - owner_rc.top) - win_h) / 2;

        HMONITOR hmon = MonitorFromWindow(owner_hwnd, MONITOR_DEFAULTTONEAREST);
        MONITORINFO mi = {0};
        mi.cbSize = sizeof(mi);
        if (hmon && GetMonitorInfoW(hmon, &mi)) {
            RECT work = mi.rcWork;
            if (x + win_w > work.right)
                x = work.right - win_w;
            if (y + win_h > work.bottom)
                y = work.bottom - win_h;
            if (x < work.left)
                x = work.left;
            if (y < work.top)
                y = work.top;
        }
    } else {
        int scr_w = GetSystemMetrics(SM_CXSCREEN);
        int scr_h = GetSystemMetrics(SM_CYSCREEN);
        x = (scr_w - win_w) / 2;
        y = (scr_h - win_h) / 2;
    }

    g_hwnd = CreateWindowExW(ex_style, wc.lpszClassName, L"AI 字幕翻译设置",
                             style, x, y, win_w, win_h,
                             owner_hwnd, NULL, GetModuleHandleW(NULL), NULL);
    if (!g_hwnd)
        return 1;

    ShowWindow(g_hwnd, SW_SHOW);
    UpdateWindow(g_hwnd);
    SetForegroundWindow(g_hwnd);

    MSG msg;
    while (GetMessageW(&msg, NULL, 0, 0) > 0) {
        if (!IsDialogMessageW(g_hwnd, &msg)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    free(g_tracks);
    if (g_exit_code == 10) {
        char out[64];
        snprintf(out, sizeof(out), "TRANSLATE\t%d\n", g_selected_sid);
        write_stdout_utf8(out);
    }
    return g_exit_code;
}

/* ============================================================================
 * Windows Proxy Detection & WinHTTP / curl OpenAI Client
 * ========================================================================== */

static bool detect_system_proxy_wide(WCHAR *out_proxy, size_t out_cap)
{
    out_proxy[0] = L'\0';
    WINHTTP_CURRENT_USER_IE_PROXY_CONFIG ie_cfg = {0};
    if (WinHttpGetIEProxyConfigForCurrentUser(&ie_cfg)) {
        if (ie_cfg.lpszProxy && ie_cfg.lpszProxy[0]) {
            wcsncpy(out_proxy, ie_cfg.lpszProxy, out_cap - 1);
            out_proxy[out_cap - 1] = L'\0';
        }
        if (ie_cfg.lpszAutoConfigUrl) GlobalFree(ie_cfg.lpszAutoConfigUrl);
        if (ie_cfg.lpszProxy) GlobalFree(ie_cfg.lpszProxy);
        if (ie_cfg.lpszProxyBypass) GlobalFree(ie_cfg.lpszProxyBypass);
        if (out_proxy[0])
            return true;
    }

    HKEY hKey = NULL;
    if (RegOpenKeyExW(HKEY_CURRENT_USER,
                      L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
                      0, KEY_READ, &hKey) == ERROR_SUCCESS) {
        DWORD enabled = 0, sz = sizeof(enabled);
        if (RegQueryValueExW(hKey, L"ProxyEnable", NULL, NULL, (LPBYTE)&enabled, &sz) == ERROR_SUCCESS && enabled) {
            DWORD psz = (DWORD)(out_cap * sizeof(WCHAR));
            if (RegQueryValueExW(hKey, L"ProxyServer", NULL, NULL, (LPBYTE)out_proxy, &psz) == ERROR_SUCCESS) {
                out_proxy[out_cap - 1] = L'\0';
            }
        }
        RegCloseKey(hKey);
    }
    return out_proxy[0] != L'\0';
}

static bool is_socks_proxy(const WCHAR *proxy)
{
    if (!proxy || !proxy[0])
        return false;
    return wcsstr(proxy, L"socks=") != NULL ||
           wcsstr(proxy, L"socks5://") != NULL ||
           wcsstr(proxy, L"socks4://") != NULL ||
           wcsstr(proxy, L"SOCKS=") != NULL;
}

static bool build_endpoint_url(const char *base_url, char *out_url, size_t out_size)
{
    if (!base_url || !base_url[0])
        return false;
    strncpy(out_url, base_url, out_size - 1);
    out_url[out_size - 1] = '\0';
    trim_utf8(out_url);
    size_t len = strlen(out_url);
    while (len > 0 && out_url[len - 1] == '/')
        out_url[--len] = '\0';

    const char *suffix = "/chat/completions";
    size_t slen = strlen(suffix);
    if (len < slen || strcmp(out_url + len - slen, suffix) != 0) {
        if (len + slen + 1 >= out_size)
            return false;
        strcat(out_url, suffix);
    }
    return true;
}

static bool is_local_endpoint(const char *url)
{
    return url && (strstr(url, "://localhost") != NULL ||
                   strstr(url, "://127.0.0.1") != NULL ||
                   strstr(url, "://[::1]") != NULL);
}

static size_t count_numbered_lines(const char *s)
{
    size_t count = 0;
    const char *p = s;
    while (p && *p) {
        while (*p == ' ' || *p == '\t')
            p++;
        if (*p == '[' && p[1] >= '0' && p[1] <= '9')
            count++;
        const char *nl = strchr(p, '\n');
        if (!nl)
            break;
        p = nl + 1;
    }
    return count;
}

static bool curl_socks_chat_request(const char *endpoint_url,
                                    const char *api_key,
                                    const WCHAR *socks_proxy,
                                    const char *req_json,
                                    size_t req_len,
                                    StrBuf *out_content,
                                    char *out_finish_reason,
                                    size_t fr_size,
                                    char *err_msg,
                                    size_t err_size)
{
    WCHAR tmp_dir[MAX_PATH] = {0};
    WCHAR tmp_req[MAX_PATH] = {0};
    if (!GetTempPathW(MAX_PATH, tmp_dir) || !GetTempFileNameW(tmp_dir, L"ais", 0, tmp_req)) {
        snprintf(err_msg, err_size, "无法创建临时请求文件");
        return false;
    }
    FILE *fp = _wfopen(tmp_req, L"wb");
    if (!fp) {
        DeleteFileW(tmp_req);
        snprintf(err_msg, err_size, "无法写入临时请求文件");
        return false;
    }
    fwrite(req_json, 1, req_len, fp);
    fclose(fp);

    /* Normalize socks=host:port -> socks5h://host:port */
    WCHAR proxy_norm[512] = {0};
    const WCHAR *sp = wcsstr(socks_proxy, L"socks=");
    if (sp) {
        sp += 6;
        const WCHAR *semi = wcschr(sp, L';');
        size_t n = semi ? (size_t)(semi - sp) : wcslen(sp);
        if (n > 480) n = 480;
        WCHAR hostport[490] = {0};
        wcsncpy(hostport, sp, n);
        _snwprintf(proxy_norm, 511, L"socks5h://%s", hostport);
    } else {
        wcsncpy(proxy_norm, socks_proxy, 511);
    }

    WCHAR *url_w = utf8_to_wide(endpoint_url);
    WCHAR *key_w = utf8_to_wide(api_key ? api_key : "");
    WCHAR cmd[4096];
    if (key_w && key_w[0]) {
        _snwprintf(cmd, 4095,
                   L"curl.exe -sS -X POST --proxy \"%s\" -H \"Content-Type: application/json\" "
                   L"-H \"Authorization: Bearer %s\" --data-binary \"@%s\" \"%s\"",
                   proxy_norm, key_w, tmp_req, url_w ? url_w : L"");
    } else {
        _snwprintf(cmd, 4095,
                   L"curl.exe -sS -X POST --proxy \"%s\" -H \"Content-Type: application/json\" "
                   L"--data-binary \"@%s\" \"%s\"",
                   proxy_norm, tmp_req, url_w ? url_w : L"");
    }
    free(url_w);
    free(key_w);

    SECURITY_ATTRIBUTES sa = { sizeof(sa), NULL, TRUE };
    HANDLE hRead = NULL, hWrite = NULL;
    if (!CreatePipe(&hRead, &hWrite, &sa, 0)) {
        DeleteFileW(tmp_req);
        snprintf(err_msg, err_size, "创建代理通道失败");
        return false;
    }
    SetHandleInformation(hRead, HANDLE_FLAG_INHERIT, 0);

    STARTUPINFOW si = {0};
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
    si.wShowWindow = SW_HIDE;
    si.hStdOutput = hWrite;
    si.hStdError = hWrite;
    PROCESS_INFORMATION pi = {0};

    BOOL ok = CreateProcessW(NULL, cmd, NULL, NULL, TRUE, CREATE_NO_WINDOW, NULL, NULL, &si, &pi);
    CloseHandle(hWrite);
    if (!ok) {
        CloseHandle(hRead);
        DeleteFileW(tmp_req);
        snprintf(err_msg, err_size, "启动系统 curl.exe 通过 SOCKS 代理请求失败");
        return false;
    }

    StrBuf raw;
    sb_init(&raw);
    char buf[4096];
    DWORD got = 0;
    while (ReadFile(hRead, buf, sizeof(buf), &got, NULL) && got > 0)
        sb_append(&raw, buf, got);

    WaitForSingleObject(pi.hProcess, 300000);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    CloseHandle(hRead);
    DeleteFileW(tmp_req);

    bool parsed = false;
    if (raw.data && raw.len > 0) {
        /* Try SSE lines first, then plain JSON response */
        const char *p = raw.data;
        bool saw_sse = false;
        while (p && *p) {
            const char *nl = strchr(p, '\n');
            size_t llen = nl ? (size_t)(nl - p) : strlen(p);
            while (llen > 0 && p[llen - 1] == '\r') llen--;
            if (llen > 5 && strncmp(p, "data:", 5) == 0) {
                saw_sse = true;
                char *line = (char *)malloc(llen + 1);
                if (line) {
                    memcpy(line, p, llen);
                    line[llen] = '\0';
                    const char *payload = line + 5;
                    while (*payload == ' ') payload++;
                    if (strcmp(payload, "[DONE]") != 0 && payload[0] == '{')
                        ai_sub_parse_sse_chunk(payload, out_content, out_finish_reason, fr_size);
                    free(line);
                }
            }
            p = nl ? nl + 1 : NULL;
        }
        if (saw_sse && out_content->len > 0)
            parsed = true;
        else
            parsed = ai_sub_parse_chat_response(raw.data, out_content, out_finish_reason, fr_size);
    }

    if (!parsed)
        snprintf(err_msg, err_size, "通过 SOCKS 代理请求 API 失败或返回内容无效");
    sb_free(&raw);
    return parsed;
}

static bool sub_doc_write_atomic(const SubDoc *doc, const char *out_path_u8,
                                 bool bilingual, bool preserve_ass)
{
    if (!doc || !out_path_u8 || !out_path_u8[0])
        return false;
    char tmp_u8[MAX_PATH * 4 + 16];
    snprintf(tmp_u8, sizeof(tmp_u8), "%s.part", out_path_u8);
    if (!sub_doc_write(doc, tmp_u8, bilingual, preserve_ass))
        return false;

    WCHAR *tmp_w = utf8_to_wide(tmp_u8);
    WCHAR *dst_w = utf8_to_wide(out_path_u8);
    bool ok = false;
    if (tmp_w && dst_w) {
        ok = MoveFileExW(tmp_w, dst_w, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) != 0;
        if (!ok) {
            /* Fallback: direct write if destination is briefly locked by reader */
            DeleteFileW(tmp_w);
            ok = sub_doc_write(doc, out_path_u8, bilingual, preserve_ass);
        }
    }
    free(tmp_w);
    free(dst_w);
    return ok;
}

static void write_progress_file_atomic(const WCHAR *progress_w, size_t done,
                                       size_t total, int64_t cov_end_ms)
{
    if (!progress_w || !progress_w[0])
        return;
    ensure_parent_dir_wide(progress_w);
    WCHAR tmp_w[MAX_PATH * 4 + 16];
    _snwprintf(tmp_w, (sizeof(tmp_w) / sizeof(tmp_w[0])) - 1, L"%s.tmp", progress_w);
    tmp_w[(sizeof(tmp_w) / sizeof(tmp_w[0])) - 1] = L'\0';

    FILE *fp = _wfopen(tmp_w, L"wb");
    if (!fp)
        return;
    fprintf(fp, "%zu\t%zu\t%lld\n", done, total, (long long)cov_end_ms);
    fclose(fp);
    if (!MoveFileExW(tmp_w, progress_w, MOVEFILE_REPLACE_EXISTING)) {
        DeleteFileW(tmp_w);
    }
}

static void flush_stream_progress(StreamFlushCtx *sctx, const char *ai_text)
{
    if (!sctx || !sctx->doc || !ai_text || !ai_text[0])
        return;
    ai_sub_apply_numbered_translations(sctx->doc, ai_text);
    size_t contig = ai_sub_first_missing_index(sctx->doc);
    if (contig == 0)
        return;
    bool should_flush = (sctx->last_flushed == 0 && contig >= 10) ||
                        (contig >= sctx->last_flushed + 15) ||
                        (contig >= sctx->doc->count && contig > sctx->last_flushed);
    if (!should_flush)
        return;
    sctx->last_flushed = contig;
    if (sub_doc_write_atomic(sctx->doc, sctx->out_path_u8, sctx->bilingual, sctx->preserve_ass)) {
        int64_t cov_end_ms = sctx->doc->entries[contig - 1].end_ms;
        write_progress_file_atomic(sctx->progress_file_w, contig, sctx->doc->count, cov_end_ms);
    }
}

static bool winhttp_chat_request(const char *endpoint_url,
                                 const char *api_key,
                                 bool use_proxy,
                                 const char *req_json,
                                 size_t req_len,
                                 size_t total_entries,
                                 size_t base_done,
                                 StreamFlushCtx *sctx,
                                 StrBuf *out_content,
                                 char *out_finish_reason,
                                 size_t fr_size,
                                 char *err_msg,
                                 size_t err_size)
{
    WCHAR proxy_w[512] = {0};
    bool has_proxy = use_proxy && detect_system_proxy_wide(proxy_w, 512);
    if (has_proxy && is_socks_proxy(proxy_w) && !wcsstr(proxy_w, L"http=") && !wcsstr(proxy_w, L"https=")) {
        return curl_socks_chat_request(endpoint_url, api_key, proxy_w, req_json, req_len,
                                       out_content, out_finish_reason, fr_size, err_msg, err_size);
    }

    WCHAR *url_w = utf8_to_wide(endpoint_url);
    if (!url_w) {
        snprintf(err_msg, err_size, "无法解析 API URL");
        return false;
    }

    URL_COMPONENTSW uc = {0};
    WCHAR host[256] = {0};
    WCHAR path[1024] = {0};
    uc.dwStructSize = sizeof(uc);
    uc.lpszHostName = host;
    uc.dwHostNameLength = 255;
    uc.lpszUrlPath = path;
    uc.dwUrlPathLength = 1023;
    if (!WinHttpCrackUrl(url_w, 0, 0, &uc)) {
        free(url_w);
        snprintf(err_msg, err_size, "API Base URL 格式无效：%s", endpoint_url);
        return false;
    }
    free(url_w);

    DWORD access_type = WINHTTP_ACCESS_TYPE_NO_PROXY;
    LPCWSTR proxy_name = WINHTTP_NO_PROXY_NAME;
    if (has_proxy) {
        access_type = WINHTTP_ACCESS_TYPE_NAMED_PROXY;
        proxy_name = proxy_w;
    }

    HINTERNET hSession = WinHttpOpen(L"mpv-ai-sub/1.0", access_type, proxy_name,
                                     WINHTTP_NO_PROXY_BYPASS, 0);
    if (!hSession) {
        snprintf(err_msg, err_size, "初始化网络会话失败 (WinHTTP %lu)", (unsigned long)GetLastError());
        return false;
    }

    DWORD tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
    WinHttpSetOption(hSession, WINHTTP_OPTION_SECURE_PROTOCOLS, &tls, sizeof(tls));
    WinHttpSetTimeouts(hSession, 30000, 30000, 60000, 300000);

    HINTERNET hConnect = WinHttpConnect(hSession, host, uc.nPort, 0);
    if (!hConnect) {
        snprintf(err_msg, err_size, "无法连接到 API 服务器 (WinHTTP %lu)", (unsigned long)GetLastError());
        WinHttpCloseHandle(hSession);
        return false;
    }

    DWORD flags = (uc.nScheme == INTERNET_SCHEME_HTTPS) ? WINHTTP_FLAG_SECURE : 0;
    HINTERNET hRequest = WinHttpOpenRequest(hConnect, L"POST", path[0] ? path : L"/",
                                            NULL, WINHTTP_NO_REFERER,
                                            WINHTTP_DEFAULT_ACCEPT_TYPES, flags);
    if (!hRequest) {
        snprintf(err_msg, err_size, "创建 HTTP 请求失败");
        WinHttpCloseHandle(hConnect);
        WinHttpCloseHandle(hSession);
        return false;
    }

    StrBuf hdr_u8;
    sb_init(&hdr_u8);
    sb_append_str(&hdr_u8, "Content-Type: application/json\r\nAccept: text/event-stream, application/json\r\n");
    if (api_key && api_key[0]) {
        sb_append_str(&hdr_u8, "Authorization: Bearer ");
        sb_append_str(&hdr_u8, api_key);
        sb_append_str(&hdr_u8, "\r\n");
    }
    WCHAR *hdr_w = utf8_to_wide(hdr_u8.data);
    sb_free(&hdr_u8);

    BOOL sent = WinHttpSendRequest(hRequest,
                                   hdr_w ? hdr_w : WINHTTP_NO_ADDITIONAL_HEADERS,
                                   hdr_w ? (DWORD)-1L : 0,
                                   (LPVOID)req_json, (DWORD)req_len, (DWORD)req_len, 0);
    free(hdr_w);
    if (!sent || !WinHttpReceiveResponse(hRequest, NULL)) {
        DWORD ec = GetLastError();
        if (ec == ERROR_WINHTTP_TIMEOUT)
            snprintf(err_msg, err_size, "请求超时，请检查网络、代理或模型响应速度");
        else
            snprintf(err_msg, err_size, "网络请求失败 (WinHTTP %lu)，请检查网络或代理设置", (unsigned long)ec);
        WinHttpCloseHandle(hRequest);
        WinHttpCloseHandle(hConnect);
        WinHttpCloseHandle(hSession);
        return false;
    }

    DWORD status_code = 0;
    DWORD sc_size = sizeof(status_code);
    WinHttpQueryHeaders(hRequest, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                        WINHTTP_HEADER_NAME_BY_INDEX, &status_code, &sc_size, WINHTTP_NO_HEADER_INDEX);

    StrBuf raw_resp;
    sb_init(&raw_resp);
    StrBuf line_buf;
    sb_init(&line_buf);
    bool saw_sse = false;
    size_t last_reported = 0;

    char chunk[8192];
    for (;;) {
        DWORD avail = 0;
        if (!WinHttpQueryDataAvailable(hRequest, &avail))
            break;
        if (avail == 0)
            break;
        while (avail > 0) {
            DWORD to_read = avail < sizeof(chunk) ? avail : (DWORD)sizeof(chunk);
            DWORD got = 0;
            if (!WinHttpReadData(hRequest, chunk, to_read, &got) || got == 0)
                break;
            avail -= got;
            sb_append(&raw_resp, chunk, got);

            if (status_code >= 200 && status_code < 300) {
                for (DWORD i = 0; i < got; i++) {
                    char c = chunk[i];
                    if (c == '\r')
                        continue;
                    if (c == '\n') {
                        if (line_buf.data && strncmp(line_buf.data, "data:", 5) == 0) {
                            saw_sse = true;
                            const char *payload = line_buf.data + 5;
                            while (*payload == ' ')
                                payload++;
                            if (strcmp(payload, "[DONE]") != 0 && payload[0] == '{') {
                                ai_sub_parse_sse_chunk(payload, out_content, out_finish_reason, fr_size);
                                size_t cur_lines = count_numbered_lines(out_content->data);
                                if (cur_lines >= last_reported + 8 && total_entries > 0) {
                                    last_reported = cur_lines;
                                    size_t done_now = base_done + cur_lines;
                                    if (done_now > total_entries) done_now = total_entries;
                                    int pct = (int)((done_now * 95) / total_entries);
                                    char pmsg[128];
                                    snprintf(pmsg, sizeof(pmsg), "AI 翻译中 (%zu/%zu)", done_now, total_entries);
                                    emit_progress(pct, pmsg);
                                    if (sctx)
                                        flush_stream_progress(sctx, out_content->data);
                                }
                            }
                        }
                        line_buf.len = 0;
                        if (line_buf.data) line_buf.data[0] = '\0';
                    } else {
                        sb_append_char(&line_buf, c);
                    }
                }
            }
        }
    }

    WinHttpCloseHandle(hRequest);
    WinHttpCloseHandle(hConnect);
    WinHttpCloseHandle(hSession);
    sb_free(&line_buf);

    if (status_code < 200 || status_code >= 300) {
        if (status_code == 401 || status_code == 403)
            snprintf(err_msg, err_size, "API 鉴权失败 (HTTP %lu)，请检查 API Key", (unsigned long)status_code);
        else if (status_code == 429)
            snprintf(err_msg, err_size, "API 请求频率或额度超限 (HTTP 429)");
        else if (status_code == 404)
            snprintf(err_msg, err_size, "API 接口地址或模型不存在 (HTTP 404)");
        else
            snprintf(err_msg, err_size, "API 返回错误 (HTTP %lu)", (unsigned long)status_code);
        sb_free(&raw_resp);
        return false;
    }

    if (!saw_sse && raw_resp.data && raw_resp.len > 0) {
        if (!ai_sub_parse_chat_response(raw_resp.data, out_content, out_finish_reason, fr_size)) {
            snprintf(err_msg, err_size, "无法解析 API 返回内容，请检查模型与接口兼容性");
            sb_free(&raw_resp);
            return false;
        }
    }

    sb_free(&raw_resp);
    return out_content->data && out_content->len > 0;
}

/* ============================================================================
 * Local OpenCC S2T / T2S Helper
 * ========================================================================== */

static bool is_target_simplified(const char *lang)
{
    if (!lang) return false;
    return strcmp(lang, "\xE7\xAE\x80\xE4\xBD\x93\xE4\xB8\xAD\xE6\x96\x87") == 0 ||
           strcmp(lang, "zh-CN") == 0 || strcmp(lang, "zh-cn") == 0 ||
           strcmp(lang, "zh-Hans") == 0 || strcmp(lang, "zh-hans") == 0;
}

static bool is_target_traditional(const char *lang)
{
    if (!lang) return false;
    return strcmp(lang, "\xE7\xB9\x81\xE4\xBD\x93\xE4\xB8\xAD\xE6\x96\x87") == 0 ||
           strcmp(lang, "\xE7\xB9\x81\xE9\xAB\x94\xE4\xB8\xAD\xE6\x96\x87") == 0 ||
           strcmp(lang, "zh-TW") == 0 || strcmp(lang, "zh-tw") == 0 ||
           strcmp(lang, "zh-Hant") == 0 || strcmp(lang, "zh-hant") == 0;
}

static bool try_local_opencc(SubDoc *doc, const char *target_lang, const char *dict_dir_u8,
                             const char *out_path_u8, bool bilingual, bool preserve_ass,
                             char *err_msg, size_t err_size)
{
    bool want_sc = is_target_simplified(target_lang);
    bool want_tc = is_target_traditional(target_lang);
    if (!want_sc && !want_tc)
        return false;

    ZhScript src = ai_sub_detect_zh_script(doc);
    if (src != ZH_SCRIPT_SIMPLIFIED && src != ZH_SCRIPT_TRADITIONAL)
        return false;

    const char *phrases_file = want_sc ? "TSPhrases.txt" : "STPhrases.txt";
    const char *chars_file   = want_sc ? "TSCharacters.txt" : "STCharacters.txt";

    char p1[MAX_PATH * 4], p2[MAX_PATH * 4];
    snprintf(p1, sizeof(p1), "%s\\%s", dict_dir_u8, phrases_file);
    snprintf(p2, sizeof(p2), "%s\\%s", dict_dir_u8, chars_file);

    OpenccDict *dict = opencc_dict_create();
    if (!dict) {
        snprintf(err_msg, err_size, "初始化本地简繁词库失败");
        return true;
    }

    bool ok1 = opencc_dict_load_file(dict, p1);
    bool ok2 = opencc_dict_load_file(dict, p2);
    if (!ok1 && !ok2) {
        opencc_dict_free(dict);
        snprintf(err_msg, err_size, "未找到本地 OpenCC 简繁词库目录：%s", dict_dir_u8);
        return true;
    }

    emit_progress(50, want_sc ? "正在使用本地 OpenCC 词库繁转简..." : "正在使用本地 OpenCC 词库简转繁...");
    ai_sub_convert_doc_opencc(doc, dict);
    opencc_dict_free(dict);

    if (!sub_doc_write(doc, out_path_u8, bilingual, preserve_ass)) {
        snprintf(err_msg, err_size, "写入转换后的字幕文件失败");
        return true;
    }

    emit_progress(100, want_sc ? "本地词库繁转简完成" : "本地词库简转繁完成");
    err_msg[0] = '\0';
    return true;
}

/* ============================================================================
 * Translate Mode Entry
 * ========================================================================== */

static void save_preview_cache_wide(const WCHAR *cache_w, const SubDoc *doc)
{
    if (!cache_w || !cache_w[0] || !doc)
        return;
    ensure_parent_dir_wide(cache_w);
    FILE *fp = _wfopen(cache_w, L"wb");
    if (!fp)
        return;
    for (size_t i = 0; i < doc->count; i++) {
        const char *t = doc->entries[i].trans_text;
        if (!t || !t[0])
            continue;
        fprintf(fp, "[%d] ", doc->entries[i].id);
        for (const char *p = t; *p; p++) {
            if (*p == '\r')
                continue;
            if (*p == '\n')
                fputs("\\n", fp);
            else
                fputc(*p, fp);
        }
        fputc('\n', fp);
    }
    fclose(fp);
}

static int run_translate_mode(const WCHAR *config_w, const WCHAR *input_w,
                              const WCHAR *output_w, const WCHAR *title_w,
                              const WCHAR *dict_dir_w,
                              bool window_mode, int64_t window_ms,
                              int window_before, int window_after,
                              const WCHAR *cache_w, const WCHAR *progress_file_w)
{
    char *cfg_u8 = wide_to_utf8(config_w);
    char *in_u8 = wide_to_utf8(input_w);
    char *out_u8 = wide_to_utf8(output_w);
    char *title_u8 = wide_to_utf8(title_w ? title_w : L"");
    char *dict_u8 = wide_to_utf8(dict_dir_w ? dict_dir_w : L"");

    if (!cfg_u8 || !in_u8 || !out_u8) {
        emit_error("参数不完整");
        free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
        return 1;
    }

    AiSubConfig cfg;
    ai_sub_config_load(cfg_u8, &cfg);
    const char *target_lang = ai_sub_effective_target_lang(&cfg);
    bool bilingual = (strcmp(cfg.output_mode, "bilingual") == 0);

    size_t raw_len = 0;
    char *raw = read_file_wide(input_w, &raw_len);
    if (!raw || raw_len == 0) {
        emit_error("无法读取待翻译的字幕文件");
        free(raw); free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
        return 1;
    }

    SubDoc doc = {0};
    if (!sub_doc_parse_buffer(raw, raw_len, in_u8, &doc) || doc.count == 0) {
        emit_error("字幕解析失败或没有可翻译的对白条目");
        sub_doc_free(&doc);
        free(raw); free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
        return 1;
    }
    free(raw);

    ensure_parent_dir_wide(output_w);

    /* 1. Fast local OpenCC path for Simplified <-> Traditional Chinese (ZERO API calls) */
    if (window_mode) {
        bool want_sc = is_target_simplified(target_lang);
        bool want_tc = is_target_traditional(target_lang);
        ZhScript src_script = ai_sub_detect_zh_script(&doc);
        if ((want_sc || want_tc) &&
            (src_script == ZH_SCRIPT_SIMPLIFIED || src_script == ZH_SCRIPT_TRADITIONAL)) {
            write_stdout_utf8("LOCAL_FAST\n");
            sub_doc_free(&doc);
            free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
            return 0;
        }
        if (doc.count <= 20) {
            write_stdout_utf8("SKIP_SHORT\n");
            sub_doc_free(&doc);
            free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
            return 0;
        }
    }

    char err_msg[512] = {0};
    if (!window_mode &&
        try_local_opencc(&doc, target_lang, dict_u8 ? dict_u8 : "", out_u8,
                         bilingual, cfg.preserve_ass_styles, err_msg, sizeof(err_msg))) {
        sub_doc_free(&doc);
        int rc = 0;
        if (err_msg[0]) {
            emit_error(err_msg);
            rc = 1;
        } else {
            char done_line[MAX_PATH * 4 + 32];
            snprintf(done_line, sizeof(done_line), "DONE\t%s\n", out_u8);
            write_stdout_utf8(done_line);
        }
        free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
        return rc;
    }

    /* 2. OpenAI-compatible API endpoint & key check */
    char endpoint[640] = {0};
    if (!build_endpoint_url(cfg.api_base_url, endpoint, sizeof(endpoint))) {
        emit_error("API Base URL 无效");
        sub_doc_free(&doc);
        free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
        return 1;
    }

    if (!cfg.api_key[0] && !is_local_endpoint(endpoint)) {
        write_stdout_utf8("NEED_CONFIG\n");
        sub_doc_free(&doc);
        free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
        return 3;
    }

    /* 2a. Lookahead Preview Window Mode: [center - before, center + after] with 5-line context chaining */
    if (window_mode) {
        if (cache_w && cache_w[0]) {
            size_t clen = 0;
            char *cbuf = read_file_wide(cache_w, &clen);
            if (cbuf && clen > 0)
                ai_sub_apply_numbered_translations(&doc, cbuf);
            free(cbuf);
        }

        size_t before = window_before >= 0 ? (size_t)window_before : 5;
        size_t after = window_after > 0 ? (size_t)window_after : 15;
        size_t center = ai_sub_find_index_at_time(&doc, window_ms);
        size_t lo = center >= before ? center - before : 0;
        size_t hi = center + after + 1;
        if (hi > doc.count)
            hi = doc.count;

        /* Skip leading entries in [lo, hi) already translated in cache */
        size_t req_lo = lo;
        while (req_lo < hi && doc.entries[req_lo].trans_text && doc.entries[req_lo].trans_text[0])
            req_lo++;

        if (req_lo < hi) {
            StrBuf req_json;
            sb_init(&req_json);
            if (!ai_sub_build_request_json(&doc, req_lo, hi,
                                           title_u8 ? title_u8 : "",
                                           target_lang, cfg.model,
                                           cfg.reasoning_effort,
                                           true, 5, &req_json)) {
                sb_free(&req_json);
                emit_error("构造预览翻译请求失败");
                sub_doc_free(&doc);
                free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
                return 1;
            }

            StrBuf ai_content;
            sb_init(&ai_content);
            char finish_reason[64] = {0};
            err_msg[0] = '\0';
            bool ok = winhttp_chat_request(endpoint, cfg.api_key, cfg.use_proxy,
                                           req_json.data, req_json.len,
                                           hi - req_lo, 0, NULL,
                                           &ai_content, finish_reason, sizeof(finish_reason),
                                           err_msg, sizeof(err_msg));
            sb_free(&req_json);

            if (!ok) {
                sb_free(&ai_content);
                emit_error(err_msg[0] ? err_msg : "预览翻译请求失败");
                sub_doc_free(&doc);
                free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
                return 1;
            }

            ai_sub_apply_numbered_translations(&doc, ai_content.data);
            sb_free(&ai_content);

            if (cache_w && cache_w[0])
                save_preview_cache_wide(cache_w, &doc);
        }

        if (!sub_doc_write_atomic(&doc, out_u8, bilingual, cfg.preserve_ass_styles)) {
            emit_error("写入预览字幕文件失败");
            sub_doc_free(&doc);
            free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
            return 1;
        }

        /* Compute contiguous translated coverage around center */
        size_t cov_lo = center;
        while (cov_lo > 0 && doc.entries[cov_lo - 1].trans_text && doc.entries[cov_lo - 1].trans_text[0])
            cov_lo--;
        size_t cov_hi = center;
        while (cov_hi + 1 < doc.count && doc.entries[cov_hi + 1].trans_text && doc.entries[cov_hi + 1].trans_text[0])
            cov_hi++;

        int64_t cov_start = doc.entries[cov_lo].start_ms;
        int64_t cov_end = doc.entries[cov_hi].end_ms;
        char preview_line[MAX_PATH * 4 + 96];
        snprintf(preview_line, sizeof(preview_line), "PREVIEW\t%s\t%lld\t%lld\n",
                 out_u8, (long long)cov_start, (long long)cov_end);
        write_stdout_utf8(preview_line);

        sub_doc_free(&doc);
        free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
        return 0;
    }

    /* 2b. Full-subtitle single-pass context translation with live SSE incremental flush */
    emit_progress(5, "正在发送整份字幕至 AI 翻译...");

    StreamFlushCtx sctx = {0};
    sctx.doc = &doc;
    sctx.out_path_u8 = out_u8;
    sctx.progress_file_w = progress_file_w;
    sctx.bilingual = bilingual;
    sctx.preserve_ass = cfg.preserve_ass_styles;
    sctx.last_flushed = 0;

    size_t start_idx = 0;
    for (int attempt = 0; attempt < 4 && start_idx < doc.count; attempt++) {
        StrBuf req_json;
        sb_init(&req_json);
        size_t ctx_count = (attempt == 0) ? 0 : 10;
        if (!ai_sub_build_request_json(&doc, start_idx, doc.count,
                                       title_u8 ? title_u8 : "",
                                       target_lang, cfg.model,
                                       cfg.reasoning_effort,
                                       true, ctx_count, &req_json)) {
            sb_free(&req_json);
            emit_error("构造 AI 翻译请求失败");
            sub_doc_free(&doc);
            free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
            return 1;
        }

        StrBuf ai_content;
        sb_init(&ai_content);
        char finish_reason[64] = {0};
        err_msg[0] = '\0';

        bool ok = winhttp_chat_request(endpoint, cfg.api_key, cfg.use_proxy,
                                       req_json.data, req_json.len,
                                       doc.count, start_idx, &sctx,
                                       &ai_content, finish_reason, sizeof(finish_reason),
                                       err_msg, sizeof(err_msg));
        sb_free(&req_json);

        if (!ok) {
            sb_free(&ai_content);
            emit_error(err_msg[0] ? err_msg : "AI 翻译请求失败");
            sub_doc_free(&doc);
            free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
            return 1;
        }

        size_t applied = ai_sub_apply_numbered_translations(&doc, ai_content.data);
        sb_free(&ai_content);

        size_t next_missing = ai_sub_first_missing_index(&doc);
        if (next_missing > sctx.last_flushed && next_missing > 0) {
            sctx.last_flushed = next_missing;
            if (sub_doc_write_atomic(&doc, out_u8, bilingual, cfg.preserve_ass_styles)) {
                write_progress_file_atomic(progress_file_w, next_missing, doc.count,
                                           doc.entries[next_missing - 1].end_ms);
            }
        }

        if (next_missing >= doc.count)
            break;
        if (applied == 0 && strcmp(finish_reason, "length") != 0)
            break;

        start_idx = next_missing;
        char cont_msg[128];
        snprintf(cont_msg, sizeof(cont_msg), "续翻剩余条目 (%zu/%zu)...", start_idx, doc.count);
        emit_progress((int)((start_idx * 95) / doc.count), cont_msg);
    }

    if (!sub_doc_write_atomic(&doc, out_u8, bilingual, cfg.preserve_ass_styles)) {
        emit_error("写入译文字幕文件失败");
        sub_doc_free(&doc);
        free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
        return 1;
    }

    emit_progress(100, "AI 字幕翻译完成");
    char done_line[MAX_PATH * 4 + 32];
    snprintf(done_line, sizeof(done_line), "DONE\t%s\n", out_u8);
    write_stdout_utf8(done_line);

    sub_doc_free(&doc);
    free(cfg_u8); free(in_u8); free(out_u8); free(title_u8); free(dict_u8);
    return 0;
}

/* ============================================================================
 * WinMain
 * ========================================================================== */

int WINAPI WinMain(HINSTANCE hInst, HINSTANCE hPrev, LPSTR lpCmdLine, int nCmdShow)
{
    (void)hInst; (void)hPrev; (void)lpCmdLine; (void)nCmdShow;

    int argc = 0;
    LPWSTR *argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv)
        return 1;

    bool mode_gui = false;
    bool mode_translate = false;
    bool window_mode = false;
    int64_t window_ms = 0;
    int window_before = 5;
    int window_after = 15;
    const WCHAR *config_w = NULL;
    const WCHAR *tracks_w = NULL;
    const WCHAR *input_w = NULL;
    const WCHAR *output_w = NULL;
    const WCHAR *title_w = NULL;
    const WCHAR *dict_dir_w = NULL;
    const WCHAR *cache_w = NULL;
    const WCHAR *progress_file_w = NULL;
    HWND owner_hwnd = NULL;

    for (int i = 1; i < argc; i++) {
        if (wcscmp(argv[i], L"--gui") == 0) {
            mode_gui = true;
        } else if (wcscmp(argv[i], L"--translate") == 0) {
            mode_translate = true;
        } else if (wcscmp(argv[i], L"--config") == 0 && i + 1 < argc) {
            config_w = argv[++i];
        } else if (wcscmp(argv[i], L"--tracks") == 0 && i + 1 < argc) {
            tracks_w = argv[++i];
        } else if (wcscmp(argv[i], L"--owner-hwnd") == 0 && i + 1 < argc) {
            owner_hwnd = (HWND)(uintptr_t)_wcstoui64(argv[++i], NULL, 10);
        } else if (wcscmp(argv[i], L"--input") == 0 && i + 1 < argc) {
            input_w = argv[++i];
        } else if (wcscmp(argv[i], L"--output") == 0 && i + 1 < argc) {
            output_w = argv[++i];
        } else if (wcscmp(argv[i], L"--title") == 0 && i + 1 < argc) {
            title_w = argv[++i];
        } else if (wcscmp(argv[i], L"--dict-dir") == 0 && i + 1 < argc) {
            dict_dir_w = argv[++i];
        } else if (wcscmp(argv[i], L"--window-ms") == 0 && i + 1 < argc) {
            window_mode = true;
            window_ms = _wcstoi64(argv[++i], NULL, 10);
        } else if (wcscmp(argv[i], L"--window-radius") == 0 && i + 1 < argc) {
            int r = _wtoi(argv[++i]);
            window_before = r;
            window_after = r;
        } else if (wcscmp(argv[i], L"--window-before") == 0 && i + 1 < argc) {
            window_before = _wtoi(argv[++i]);
        } else if (wcscmp(argv[i], L"--window-after") == 0 && i + 1 < argc) {
            window_after = _wtoi(argv[++i]);
        } else if (wcscmp(argv[i], L"--cache") == 0 && i + 1 < argc) {
            cache_w = argv[++i];
        } else if (wcscmp(argv[i], L"--progress-file") == 0 && i + 1 < argc) {
            progress_file_w = argv[++i];
        }
    }

    if (owner_hwnd && !IsWindow(owner_hwnd))
        owner_hwnd = NULL;

    int rc = 1;
    if (mode_gui && config_w) {
        rc = run_gui_mode(config_w, tracks_w, owner_hwnd);
    } else if (mode_translate && config_w && input_w && output_w) {
        rc = run_translate_mode(config_w, input_w, output_w, title_w, dict_dir_w,
                                window_mode, window_ms, window_before, window_after,
                                cache_w, progress_file_w);
    } else {
        emit_error("用法错误：需要 --gui 或 --translate 参数");
    }

    LocalFree(argv);
    return rc;
}
