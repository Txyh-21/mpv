#include <windows.h>
#include <shellapi.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "common/common.h"
#include "osdep/io.h"
#include "osdep/terminal.h"
#include "osdep/main-fn.h"

#ifndef HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION

#define HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION  1
#define HeapOptimizeResources ((HEAP_INFORMATION_CLASS)3)

typedef struct HEAP_OPTIMIZE_RESOURCES_INFORMATION {
    DWORD Version;
    DWORD Flags;
} HEAP_OPTIMIZE_RESOURCES_INFORMATION;

#endif

static bool is_valid_handle(HANDLE h)
{
    return h != INVALID_HANDLE_VALUE && h != NULL &&
           GetFileType(h) != FILE_TYPE_UNKNOWN;
}

static bool has_redirected_stdio(void)
{
    return is_valid_handle(GetStdHandle(STD_INPUT_HANDLE)) ||
           is_valid_handle(GetStdHandle(STD_OUTPUT_HANDLE)) ||
           is_valid_handle(GetStdHandle(STD_ERROR_HANDLE));
}

static void microsoft_nonsense(void)
{
    // stop Windows from showing all kinds of annoying error dialogs
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);

    // Enable heap corruption detection
    HeapSetInformation(NULL, HeapEnableTerminationOnCorruption, NULL, 0);

    // Allow heap cache optimization and memory decommit
    HEAP_OPTIMIZE_RESOURCES_INFORMATION heap_info = {
        .Version = HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION
    };
    HeapSetInformation(NULL, HeapOptimizeResources, &heap_info,
                       sizeof(heap_info));

    // Always use safe search paths for DLLs and other files, ie. never use the
    // current directory
    SetDllDirectoryW(L"");
    SetSearchPathMode(BASE_SEARCH_PATH_ENABLE_SAFE_SEARCHMODE |
                      BASE_SEARCH_PATH_PERMANENT);
}

static uint32_t fnv1a_32_norm_dir(const char *utf8_dir)
{
    size_t len = strlen(utf8_dir);
    while (len > 0 && (utf8_dir[len - 1] == '\\' || utf8_dir[len - 1] == '/'))
        len--;

    uint32_t hash = 2166136261u;
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)utf8_dir[i];
        if (c == '/')
            c = '\\';
        else if (c >= 'A' && c <= 'Z')
            c = (unsigned char)(c - 'A' + 'a');
        hash ^= c;
        hash *= 16777619u;
    }
    return hash;
}

static bool get_exe_dir_wide(wchar_t *buf, size_t cap)
{
    DWORD n = GetModuleFileNameW(NULL, buf, (DWORD)cap);
    if (n == 0 || n >= cap)
        return false;
    wchar_t *sep = wcsrchr(buf, L'\\');
    wchar_t *sep2 = wcsrchr(buf, L'/');
    if (sep2 && (!sep || sep2 > sep))
        sep = sep2;
    if (!sep)
        return false;
    *sep = L'\0';
    return true;
}

// Reads "single_instance" from <exe_dir>\portable_config\global_prefs.json.
// Defaults to true when the file or key is absent.
static bool read_single_instance_enabled(const wchar_t *exe_dir)
{
    wchar_t path[MAX_PATH + 64];
    int n = _snwprintf(path, MP_ARRAY_SIZE(path),
                       L"%ls\\portable_config\\global_prefs.json", exe_dir);
    if (n <= 0 || (size_t)n >= MP_ARRAY_SIZE(path))
        return true;

    HANDLE f = CreateFileW(path, GENERIC_READ,
                           FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE)
        return true;

    char buf[65536];
    DWORD got = 0;
    BOOL ok = ReadFile(f, buf, sizeof(buf) - 1, &got, NULL);
    CloseHandle(f);
    if (!ok || got == 0)
        return true;
    buf[got] = '\0';

    const char *p = strstr(buf, "\"single_instance\"");
    if (!p)
        return true;
    p += strlen("\"single_instance\"");
    while (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n')
        p++;
    if (*p != ':')
        return true;
    p++;
    while (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n')
        p++;
    if (strncmp(p, "false", 5) == 0)
        return false;
    return true;
}

static bool should_skip_single_instance(bool gui, int argc, wchar_t **argv)
{
    bool after_dd = false;
    bool has_files = false;

    for (int i = 1; i < argc; i++) {
        const wchar_t *a = argv[i];
        if (!a || !a[0])
            continue;
        if (!after_dd) {
            if (wcscmp(a, L"--") == 0) {
                after_dd = true;
                continue;
            }
            if (a[0] == L'-') {
                if (wcscmp(a, L"--no-config") == 0 ||
                    wcscmp(a, L"-h") == 0 ||
                    wcscmp(a, L"--help") == 0 ||
                    wcscmp(a, L"-V") == 0 ||
                    wcscmp(a, L"--version") == 0 ||
                    wcscmp(a, L"--list-options") == 0 ||
                    wcscmp(a, L"--list-properties") == 0 ||
                    wcscmp(a, L"--list-protocols") == 0 ||
                    wcscmp(a, L"--input-test") == 0 ||
                    wcscmp(a, L"--idle=no") == 0 ||
                    wcsncmp(a, L"--input-ipc-server", 18) == 0 ||
                    wcsncmp(a, L"--show-profile", 14) == 0)
                {
                    return true;
                }
                continue;
            }
        }
        has_files = true;
    }

    // Do not intercept console-only diagnostic commands (e.g. `mpv.com -v`)
    if (!gui && !has_files)
        return true;

    return false;
}

static bool is_url_wide(const wchar_t *s)
{
    const wchar_t *p = s;
    if (!((*p >= L'a' && *p <= L'z') || (*p >= L'A' && *p <= L'Z')))
        return false;
    p++;
    while ((*p >= L'a' && *p <= L'z') || (*p >= L'A' && *p <= L'Z') ||
           (*p >= L'0' && *p <= L'9') || *p == L'+' || *p == L'-' || *p == L'.')
    {
        p++;
    }
    return p[0] == L':' && p[1] == L'/' && p[2] == L'/';
}

static void append_json_escaped(char **buf, const char *s)
{
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        switch (*p) {
        case '"':  *buf = ta_talloc_strdup_append(*buf, "\\\""); break;
        case '\\': *buf = ta_talloc_strdup_append(*buf, "\\\\"); break;
        case '\b': *buf = ta_talloc_strdup_append(*buf, "\\b"); break;
        case '\f': *buf = ta_talloc_strdup_append(*buf, "\\f"); break;
        case '\n': *buf = ta_talloc_strdup_append(*buf, "\\n"); break;
        case '\r': *buf = ta_talloc_strdup_append(*buf, "\\r"); break;
        case '\t': *buf = ta_talloc_strdup_append(*buf, "\\t"); break;
        default:
            if (*p < 0x20) {
                *buf = ta_talloc_asprintf_append(*buf, "\\u%04x", (unsigned)*p);
            } else {
                char c[2] = { (char)*p, '\0' };
                *buf = ta_talloc_strdup_append(*buf, c);
            }
            break;
        }
    }
}

struct focus_ctx {
    DWORD pid;
    HWND found;
};

static BOOL CALLBACK enum_mpv_window_cb(HWND hwnd, LPARAM lparam)
{
    struct focus_ctx *ctx = (struct focus_ctx *)lparam;
    DWORD win_pid = 0;
    GetWindowThreadProcessId(hwnd, &win_pid);
    if (win_pid != ctx->pid)
        return TRUE;
    if (GetWindow(hwnd, GW_OWNER) != NULL)
        return TRUE;
    wchar_t cls[64] = {0};
    GetClassNameW(hwnd, cls, MP_ARRAY_SIZE(cls));
    if (wcscmp(cls, L"mpv") == 0) {
        ctx->found = hwnd;
        return FALSE;
    }
    if (!ctx->found && IsWindowVisible(hwnd))
        ctx->found = hwnd;
    return TRUE;
}

static void bring_existing_instance_to_front(HANDLE hpipe)
{
    DWORD server_pid = 0;
    if (!GetNamedPipeServerProcessId(hpipe, &server_pid) || server_pid == 0)
        return;

    AllowSetForegroundWindow(server_pid);
    struct focus_ctx ctx = { .pid = server_pid, .found = NULL };
    EnumWindows(enum_mpv_window_cb, (LPARAM)&ctx);
    if (ctx.found) {
        if (IsIconic(ctx.found))
            ShowWindow(ctx.found, SW_RESTORE);
        SetForegroundWindow(ctx.found);
    }
}

// Attempts to forward file arguments to an already-running mpv instance via its Named Pipe.
// Returns true if forwarding succeeded (caller should exit 0 immediately without creating a window).
static bool try_forward_to_existing_instance(const wchar_t *pipe_w, int argc, wchar_t **argv)
{
    HANDLE hpipe = CreateFileW(pipe_w, GENERIC_READ | GENERIC_WRITE, 0,
                               NULL, OPEN_EXISTING, 0, NULL);
    if (hpipe == INVALID_HANDLE_VALUE && GetLastError() == ERROR_PIPE_BUSY) {
        if (WaitNamedPipeW(pipe_w, 500)) {
            hpipe = CreateFileW(pipe_w, GENERIC_READ | GENERIC_WRITE, 0,
                                NULL, OPEN_EXISTING, 0, NULL);
        }
    }
    if (hpipe == INVALID_HANDLE_VALUE)
        return false;

    void *tmp = talloc_new(NULL);
    char *payload = talloc_strdup(tmp, "");
    bool after_dd = false;
    int file_count = 0;

    for (int i = 1; i < argc; i++) {
        const wchar_t *a = argv[i];
        if (!a || !a[0])
            continue;
        if (!after_dd) {
            if (wcscmp(a, L"--") == 0) {
                after_dd = true;
                continue;
            }
            if (a[0] == L'-')
                continue;
        }

        const wchar_t *resolved_w = a;
        wchar_t *full_buf = NULL;
        if (!is_url_wide(a)) {
            DWORD need = GetFullPathNameW(a, 0, NULL, NULL);
            if (need > 0 && need < 32768) {
                full_buf = talloc_array(tmp, wchar_t, need + 1);
                DWORD got = GetFullPathNameW(a, need + 1, full_buf, NULL);
                if (got > 0 && got <= need)
                    resolved_w = full_buf;
            }
        }

        char *u8 = mp_to_utf8(tmp, resolved_w);
        if (u8 && u8[0]) {
            payload = ta_talloc_strdup_append(payload, "{\"command\":[\"loadfile\",\"");
            append_json_escaped(&payload, u8);
            payload = ta_talloc_strdup_append(payload, file_count == 0
                                              ? "\",\"replace\"]}\n"
                                              : "\",\"append\"]}\n");
            file_count++;
        }
    }

    if (file_count > 0)
        payload = ta_talloc_strdup_append(payload, "{\"command\":[\"set_property\",\"pause\",false]}\n");
    payload = ta_talloc_strdup_append(payload, "{\"command\":[\"set_property\",\"window-minimized\",false]}\n");

    DWORD total = (DWORD)strlen(payload);
    DWORD written = 0;
    bool ok = WriteFile(hpipe, payload, total, &written, NULL) && written == total;
    if (ok) {
        // Wait briefly for the IPC thread to consume & reply before closing
        for (int tries = 0; tries < 25; tries++) {
            DWORD avail = 0;
            if (!PeekNamedPipe(hpipe, NULL, 0, NULL, &avail, NULL))
                break;
            if (avail > 0)
                break;
            Sleep(10);
        }
        bring_existing_instance_to_front(hpipe);
    }

    CloseHandle(hpipe);
    talloc_free(tmp);
    return ok;
}

int main(void)
{
    microsoft_nonsense();

    // If started from the console wrapper (see osdep/win32-console-wrapper.c),
    // attach to the console and set up the standard IO handles
    bool has_console = terminal_try_attach();

    // If mpv is started from Explorer, the Run dialog or the Start Menu, it
    // will have no console and no standard IO handles. In this case, the user
    // is expecting mpv to show some UI, so enable the pseudo-GUI profile.
    bool gui = !has_console && !has_redirected_stdio();

    int argc = 0;
    wchar_t **argv = CommandLineToArgvW(GetCommandLineW(), &argc);

    char *auto_ipc_arg = NULL;
    wchar_t exe_dir[MAX_PATH * 2];
    if (!should_skip_single_instance(gui, argc, argv) &&
        get_exe_dir_wide(exe_dir, MP_ARRAY_SIZE(exe_dir)) &&
        read_single_instance_enabled(exe_dir))
    {
        char *exe_dir_u8 = mp_to_utf8(NULL, exe_dir);
        if (exe_dir_u8) {
            uint32_t h = fnv1a_32_norm_dir(exe_dir_u8);
            wchar_t pipe_w[128];
            _snwprintf(pipe_w, MP_ARRAY_SIZE(pipe_w),
                       L"\\\\.\\pipe\\mpv-zh-single-%08x", h);
            if (try_forward_to_existing_instance(pipe_w, argc, argv)) {
                talloc_free(exe_dir_u8);
                if (argv)
                    LocalFree(argv);
                return 0;
            }
            auto_ipc_arg = talloc_asprintf(NULL,
                "--input-ipc-server=\\\\.\\pipe\\mpv-zh-single-%08x", h);
            talloc_free(exe_dir_u8);
        }
    }

    int argv_len = 0;
    char **argv_u8 = NULL;

    // Build mpv's UTF-8 argv, and add the pseudo-GUI profile if necessary
    if (argc > 0 && argv[0])
        MP_TARRAY_APPEND(NULL, argv_u8, argv_len, mp_to_utf8(argv_u8, argv[0]));
    if (gui) {
        MP_TARRAY_APPEND(NULL, argv_u8, argv_len,
                         "--player-operation-mode=pseudo-gui");
    }
    if (auto_ipc_arg)
        MP_TARRAY_APPEND(NULL, argv_u8, argv_len, auto_ipc_arg);
    for (int i = 1; i < argc; i++)
        MP_TARRAY_APPEND(NULL, argv_u8, argv_len, mp_to_utf8(argv_u8, argv[i]));
    MP_TARRAY_APPEND(NULL, argv_u8, argv_len, NULL);

    if (argv)
        LocalFree(argv);

    int ret = mpv_main(argv_len - 1, argv_u8);

    talloc_free(auto_ipc_arg);
    talloc_free(argv_u8);
    return ret;
}

int APIENTRY WinMain(HINSTANCE hInst, HINSTANCE hInstPrev, LPSTR cmdline, int cmdshow)
{
    return main();
}
