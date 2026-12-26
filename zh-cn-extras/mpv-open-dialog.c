/*
 * mpv-open-dialog.c - Lightweight native Win32 file/folder picker for mpv
 *
 * Usage:
 *   mpv-open-dialog.exe files  [initial_dir] [--owner-hwnd <hwnd>]
 *   mpv-open-dialog.exe folder [initial_dir] [--owner-hwnd <hwnd>]
 *
 * Prints selected path(s) encoded as UTF-8, one per line, to stdout.
 * Exits 0 on selection or user cancel; exits non-zero on error.
 *
 * MinGW-w64 build:
 *   x86_64-w64-mingw32-gcc -O2 -s -Wall -Wextra -mwindows -static-libgcc \
 *       zh-cn-extras/mpv-open-dialog.c -o artifact/mpv-open-dialog.exe \
 *       -lcomdlg32 -lole32 -lshell32 -luser32 -luuid
 */

#ifndef COBJMACROS
#define COBJMACROS
#endif

#include "win32_common.h"
#include <objbase.h>
#include <shobjidl.h>
#include <shlobj.h>
#include <commdlg.h>
#include <shellapi.h>

/* Pure-ASCII Unicode escapes keep strings immune to source/compiler codepage issues. */
static const wchar_t kTitleFiles[] =
    L"\u9009\u62E9\u8981\u64AD\u653E\u7684\u89C6\u9891\u6216\u97F3\u9891\u6587\u4EF6";
static const wchar_t kTitleFolder[] =
    L"\u9009\u62E9\u8981\u64AD\u653E\u7684\u6587\u4EF6\u5939";

#define MPV_MEDIA_EXTS \
    L"*.mp4;*.mkv;*.avi;*.mov;*.wmv;*.flv;*.webm;*.m4v;*.ts;*.m2ts;" \
    L"*.rmvb;*.mpg;*.mpeg;*.vob;*.3gp;*.mp3;*.flac;*.wav;*.aac;" \
    L"*.m4a;*.ogg;*.opus;*.wma"

static const COMDLG_FILTERSPEC kFileFilters[] = {
    { L"\u5A92\u4F53\u6587\u4EF6", MPV_MEDIA_EXTS },
    { L"\u6240\u6709\u6587\u4EF6 (*.*)", L"*.*" }
};

static const wchar_t kFileFilterMultiSz[] =
    L"\u5A92\u4F53\u6587\u4EF6\0"
    MPV_MEDIA_EXTS L"\0"
    L"\u6240\u6709\u6587\u4EF6 (*.*)\0"
    L"*.*\0";

static int print_utf8_line(const wchar_t *wstr) {
    HANDLE hOut = GetStdHandle(STD_OUTPUT_HANDLE);
    int needed;
    char *utf8;
    int ok;

    if (!wstr || !wstr[0])
        return 1;
    if (hOut == NULL || hOut == INVALID_HANDLE_VALUE)
        return 0;

    needed = WideCharToMultiByte(CP_UTF8, 0, wstr, -1, NULL, 0, NULL, NULL);
    if (needed == 0)
        return 0;
    if (needed == 1)
        return 1;

    utf8 = (char *)malloc((size_t)needed);
    if (!utf8)
        return 0;

    if (WideCharToMultiByte(CP_UTF8, 0, wstr, -1, utf8, needed, NULL, NULL) == 0) {
        free(utf8);
        return 0;
    }

    /* Replace terminating NUL with LF so path and newline are written together. */
    utf8[needed - 1] = '\n';
    ok = win32_write_all(hOut, utf8, (DWORD)needed) ? 1 : 0;
    free(utf8);
    return ok;
}

static wchar_t *normalize_existing_dir(const wchar_t *raw) {
    size_t len;
    int is_drive_only;
    wchar_t *copy;
    size_t i;
    DWORD attrs;

    if (!raw || !raw[0])
        return NULL;

    len = wcslen(raw);
    is_drive_only = (len == 2 &&
                     ((raw[0] >= L'a' && raw[0] <= L'z') ||
                      (raw[0] >= L'A' && raw[0] <= L'Z')) &&
                     raw[1] == L':');

    copy = (wchar_t *)malloc((len + (is_drive_only ? 2 : 1)) * sizeof(wchar_t));
    if (!copy)
        return NULL;

    for (i = 0; i < len; i++) {
        copy[i] = (raw[i] == L'/') ? L'\\' : raw[i];
    }
    if (is_drive_only) {
        copy[len++] = L'\\';
    }
    copy[len] = L'\0';

    attrs = GetFileAttributesW(copy);
    if (attrs == INVALID_FILE_ATTRIBUTES || !(attrs & FILE_ATTRIBUTE_DIRECTORY)) {
        free(copy);
        return NULL;
    }
    return copy;
}

static POINT get_dialog_anchor(void) {
    POINT pt = { 0, 0 };
    HWND fg = GetForegroundWindow();
    HMONITOR mon = NULL;
    MONITORINFO mi;

    if (fg && !IsIconic(fg)) {
        RECT rc;
        if (GetWindowRect(fg, &rc)) {
            mon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
        }
    }
    if (!mon && GetCursorPos(&pt)) {
        mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    }
    if (!mon) {
        POINT zero = { 0, 0 };
        mon = MonitorFromPoint(zero, MONITOR_DEFAULTTOPRIMARY);
    }

    mi.cbSize = sizeof(mi);
    if (GetMonitorInfoW(mon, &mi)) {
        pt.x = (mi.rcWork.left + mi.rcWork.right) / 2;
        pt.y = (mi.rcWork.top + mi.rcWork.bottom) / 2;
    }
    return pt;
}

static HWND create_owner_window(HINSTANCE hInstance) {
    static const wchar_t kClassName[] = L"MpvOpenDialogOwner";
    WNDCLASSEXW wc;
    POINT anchor = get_dialog_anchor();
    HWND hwnd;

    ZeroMemory(&wc, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = hInstance;
    wc.lpszClassName = kClassName;
    RegisterClassExW(&wc);

    /*
     * Invisible 1x1 topmost owner positioned on the active monitor keeps the
     * modal shell dialog above mpv (including fullscreen / ontop) without a
     * taskbar button or cross-process HWND deadlock risk.
     */
    hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        kClassName,
        L"",
        WS_POPUP,
        anchor.x, anchor.y, 1, 1,
        NULL, NULL, hInstance, NULL);
    if (hwnd) {
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        SetWindowPos(hwnd, HWND_TOPMOST, anchor.x, anchor.y, 1, 1,
                     SWP_SHOWWINDOW | SWP_NOSIZE);
        SetForegroundWindow(hwnd);
    }
    return hwnd;
}

/*
 * Returns:
 *   0  - success or user cancelled
 *   1  - unexpected failure after dialog creation
 *  -1  - IFileOpenDialog unavailable / failed before showing (caller should fall back)
 */
static int open_dialog_modern(HWND owner, int pick_folder, const wchar_t *init_dir) {
    IFileOpenDialog *dlg = NULL;
    FILEOPENDIALOGOPTIONS opts = 0;
    HRESULT hr;
    int rc = -1;

    hr = CoCreateInstance(&CLSID_FileOpenDialog, NULL, CLSCTX_INPROC_SERVER,
                          &IID_IFileOpenDialog, (void **)&dlg);
    if (FAILED(hr) || !dlg)
        return -1;

    hr = IFileOpenDialog_GetOptions(dlg, &opts);
    if (SUCCEEDED(hr)) {
        if (pick_folder) {
            opts |= FOS_PICKFOLDERS | FOS_PATHMUSTEXIST |
                    FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
        } else {
            opts |= FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST |
                    FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
        }
        IFileOpenDialog_SetOptions(dlg, opts);
    }

    IFileOpenDialog_SetTitle(dlg, pick_folder ? kTitleFolder : kTitleFiles);

    if (!pick_folder) {
        IFileOpenDialog_SetFileTypes(dlg, 2, kFileFilters);
        IFileOpenDialog_SetFileTypeIndex(dlg, 1);
    }

    if (init_dir) {
        IShellItem *folder = NULL;
        if (SUCCEEDED(SHCreateItemFromParsingName(init_dir, NULL,
                                                  &IID_IShellItem,
                                                  (void **)&folder)) && folder) {
            IFileOpenDialog_SetFolder(dlg, folder);
            IShellItem_Release(folder);
        }
    }

    hr = IFileOpenDialog_Show(dlg, owner);
    if (hr == HRESULT_FROM_WIN32(ERROR_CANCELLED)) {
        rc = 0;
        goto cleanup;
    }
    if (FAILED(hr)) {
        rc = -1;
        goto cleanup;
    }

    rc = 0;
    if (pick_folder) {
        IShellItem *item = NULL;
        if (SUCCEEDED(IFileOpenDialog_GetResult(dlg, &item)) && item) {
            PWSTR path = NULL;
            if (SUCCEEDED(IShellItem_GetDisplayName(item, SIGDN_FILESYSPATH, &path)) && path) {
                if (!print_utf8_line(path))
                    rc = 1;
                CoTaskMemFree(path);
            } else {
                rc = 1;
            }
            IShellItem_Release(item);
        } else {
            rc = 1;
        }
    } else {
        IShellItemArray *items = NULL;
        if (SUCCEEDED(IFileOpenDialog_GetResults(dlg, &items)) && items) {
            DWORD count = 0;
            DWORD i;
            if (SUCCEEDED(IShellItemArray_GetCount(items, &count))) {
                for (i = 0; i < count; i++) {
                    IShellItem *item = NULL;
                    if (SUCCEEDED(IShellItemArray_GetItemAt(items, i, &item)) && item) {
                        PWSTR path = NULL;
                        if (SUCCEEDED(IShellItem_GetDisplayName(item, SIGDN_FILESYSPATH, &path)) && path) {
                            if (!print_utf8_line(path))
                                rc = 1;
                            CoTaskMemFree(path);
                        }
                        IShellItem_Release(item);
                    }
                }
            } else {
                rc = 1;
            }
            IShellItemArray_Release(items);
        } else {
            rc = 1;
        }
    }

cleanup:
    IFileOpenDialog_Release(dlg);
    return rc;
}

static int open_files_fallback(HWND owner, const wchar_t *init_dir) {
    enum { kBufChars = 65536 };
    wchar_t *buf = (wchar_t *)calloc(kBufChars, sizeof(wchar_t));
    OPENFILENAMEW ofn;
    int rc = 0;

    if (!buf)
        return 1;

    ZeroMemory(&ofn, sizeof(ofn));
    ofn.lStructSize = sizeof(ofn);
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = kFileFilterMultiSz;
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = buf;
    ofn.nMaxFile = kBufChars;
    ofn.lpstrInitialDir = init_dir;
    ofn.lpstrTitle = kTitleFiles;
    ofn.Flags = OFN_EXPLORER | OFN_ALLOWMULTISELECT | OFN_FILEMUSTEXIST |
                OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;

    if (!GetOpenFileNameW(&ofn)) {
        rc = (CommDlgExtendedError() == 0) ? 0 : 1;
        free(buf);
        return rc;
    }

    {
        size_t first_len = wcslen(buf);
        if (buf[first_len + 1] == L'\0') {
            if (!print_utf8_line(buf))
                rc = 1;
        } else {
            int has_sep = (first_len > 0 && buf[first_len - 1] == L'\\');
            const wchar_t *name = buf + first_len + 1;
            while (*name) {
                size_t name_len = wcslen(name);
                size_t full_len = first_len + (has_sep ? 0 : 1) + name_len;
                wchar_t *full = (wchar_t *)malloc((full_len + 1) * sizeof(wchar_t));
                if (!full) {
                    rc = 1;
                    break;
                }
                wmemcpy(full, buf, first_len);
                if (!has_sep) {
                    full[first_len] = L'\\';
                    wmemcpy(full + first_len + 1, name, name_len);
                } else {
                    wmemcpy(full + first_len, name, name_len);
                }
                full[full_len] = L'\0';
                if (!print_utf8_line(full))
                    rc = 1;
                free(full);
                name += name_len + 1;
            }
        }
    }

    free(buf);
    return rc;
}

static int CALLBACK browse_callback(HWND hwnd, UINT uMsg, LPARAM lParam, LPARAM lpData) {
    (void)lParam;
    if (uMsg == BFFM_INITIALIZED && lpData) {
        SendMessageW(hwnd, BFFM_SETSELECTIONW, TRUE, lpData);
    }
    return 0;
}

static int open_folder_fallback(HWND owner, const wchar_t *init_dir, int com_init) {
    wchar_t display_name[MAX_PATH];
    wchar_t path[MAX_PATH];
    BROWSEINFOW bi;
    LPITEMIDLIST pidl;
    int rc = 0;

    display_name[0] = L'\0';
    path[0] = L'\0';

    ZeroMemory(&bi, sizeof(bi));
    bi.hwndOwner = owner;
    bi.pszDisplayName = display_name;
    bi.lpszTitle = kTitleFolder;
    bi.ulFlags = BIF_RETURNONLYFSDIRS | (com_init ? BIF_USENEWUI : 0);
    bi.lpfn = browse_callback;
    bi.lParam = (LPARAM)init_dir;

    pidl = SHBrowseForFolderW(&bi);
    if (!pidl)
        return 0;

    if (SHGetPathFromIDListW(pidl, path)) {
        if (!print_utf8_line(path))
            rc = 1;
    } else {
        rc = 1;
    }
    CoTaskMemFree(pidl);
    return rc;
}

int WINAPI WinMain(HINSTANCE hInstance, HINSTANCE hPrevInstance,
                   LPSTR lpCmdLine, int nCmdShow) {
    int argc = 0;
    LPWSTR *argv;
    int pick_folder = 0;
    wchar_t *init_dir = NULL;
    HRESULT com_hr;
    int com_init;
    HWND external_owner = NULL;
    HWND own_dummy = NULL;
    HWND owner = NULL;
    int i;
    int rc;

    (void)hPrevInstance;
    (void)lpCmdLine;
    (void)nCmdShow;

    win32_enable_dpi_awareness();

    argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv || argc < 2) {
        if (argv)
            LocalFree(argv);
        return 2;
    }

    if (_wcsicmp(argv[1], L"files") == 0) {
        pick_folder = 0;
    } else if (_wcsicmp(argv[1], L"folder") == 0) {
        pick_folder = 1;
    } else {
        LocalFree(argv);
        return 2;
    }

    for (i = 2; i < argc; i++) {
        if (_wcsicmp(argv[i], L"--owner-hwnd") == 0 && i + 1 < argc) {
            external_owner = win32_parse_owner_hwnd(argv[++i]);
        } else if (!init_dir && argv[i][0] != L'\0') {
            init_dir = normalize_existing_dir(argv[i]);
        }
    }
    LocalFree(argv);

    com_hr = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    com_init = SUCCEEDED(com_hr);

    if (external_owner) {
        owner = external_owner;
    } else {
        own_dummy = create_owner_window(hInstance);
        owner = own_dummy;
    }

    rc = com_init ? open_dialog_modern(owner, pick_folder, init_dir) : -1;
    if (rc < 0) {
        rc = pick_folder
            ? open_folder_fallback(owner, init_dir, com_init)
            : open_files_fallback(owner, init_dir);
    }

    if (own_dummy)
        DestroyWindow(own_dummy);
    if (com_init)
        CoUninitialize();
    free(init_dir);
    return rc;
}
