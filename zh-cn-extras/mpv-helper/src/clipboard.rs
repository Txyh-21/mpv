//! Copies an image file (PNG/JPG/WebP/BMP) into the Windows clipboard as both CF_DIB (32-bit
//! bottom-up BGRA for universal compatibility: WeChat, QQ, Paint, Office, browsers) and raw PNG,
//! using Windows built-in `gdiplus.dll` (zero extra crates, zero extra static DLL imports).
//!
//! Usage:
//!   mpv-helper.exe clipboard-image <image_path> [--delete]

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::fs;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{FreeLibrary, GlobalFree};
    use windows_sys::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    use crate::win32::to_wide;

    const CF_DIB: u32 = 8;
    const IMAGE_LOCK_MODE_READ: u32 = 1;
    const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;

    #[repr(C)]
    struct GdiplusStartupInput {
        gdiplus_version: u32,
        debug_event_callback: *const c_void,
        suppress_background_thread: i32,
        suppress_external_codecs: i32,
    }

    #[repr(C)]
    struct GpRect {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    }

    #[repr(C)]
    struct BitmapData {
        width: u32,
        height: u32,
        stride: i32,
        pixel_format: i32,
        scan0: *mut u8,
        reserved: usize,
    }

    /// Decodes an image file via built-in `gdiplus.dll` into a Windows bottom-up 32-bit `CF_DIB` buffer.
    fn decode_image_to_dib(path: &Path) -> Result<Vec<u8>, String> {
        unsafe {
            let dll = LoadLibraryW(to_wide("gdiplus.dll").as_ptr());
            if dll.is_null() {
                return Err("无法加载 gdiplus.dll".into());
            }

            macro_rules! load_sym {
                ($name:literal, $ty:ty) => {{
                    let Some(p) = GetProcAddress(dll, concat!($name, "\0").as_ptr()) else {
                        FreeLibrary(dll);
                        return Err(concat!("gdiplus.dll 缺少符号 ", $name).into());
                    };
                    std::mem::transmute::<_, $ty>(p)
                }};
            }

            let startup: extern "system" fn(
                *mut usize,
                *const GdiplusStartupInput,
                *mut c_void,
            ) -> i32 = load_sym!("GdiplusStartup", _);
            let shutdown: extern "system" fn(usize) = load_sym!("GdiplusShutdown", _);
            let create_from_file: extern "system" fn(*const u16, *mut *mut c_void) -> i32 =
                load_sym!("GdipCreateBitmapFromFile", _);
            let dispose_image: extern "system" fn(*mut c_void) -> i32 =
                load_sym!("GdipDisposeImage", _);
            let get_width: extern "system" fn(*mut c_void, *mut u32) -> i32 =
                load_sym!("GdipGetImageWidth", _);
            let get_height: extern "system" fn(*mut c_void, *mut u32) -> i32 =
                load_sym!("GdipGetImageHeight", _);
            let lock_bits: extern "system" fn(
                *mut c_void,
                *const GpRect,
                u32,
                i32,
                *mut BitmapData,
            ) -> i32 = load_sym!("GdipBitmapLockBits", _);
            let unlock_bits: extern "system" fn(*mut c_void, *mut BitmapData) -> i32 =
                load_sym!("GdipBitmapUnlockBits", _);

            let input = GdiplusStartupInput {
                gdiplus_version: 1,
                debug_event_callback: null(),
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            let mut token: usize = 0;
            if startup(&mut token, &input, null_mut()) != 0 {
                FreeLibrary(dll);
                return Err("GdiplusStartup 失败".into());
            }

            let res = (|| -> Result<Vec<u8>, String> {
                let path_w = to_wide(&path.to_string_lossy());
                let mut bmp: *mut c_void = null_mut();
                if create_from_file(path_w.as_ptr(), &mut bmp) != 0 || bmp.is_null() {
                    return Err("读取截图文件失败".into());
                }

                let inner = (|| -> Result<Vec<u8>, String> {
                    let (mut w, mut h) = (0u32, 0u32);
                    if get_width(bmp, &mut w) != 0 || get_height(bmp, &mut h) != 0 || w == 0 || h == 0 {
                        return Err("无效的截图尺寸".into());
                    }
                    let row_bytes = (w as usize)
                        .checked_mul(4)
                        .ok_or_else(|| "截图尺寸溢出".to_string())?;
                    let img_bytes = row_bytes
                        .checked_mul(h as usize)
                        .ok_or_else(|| "截图尺寸溢出".to_string())?;

                    let rect = GpRect {
                        x: 0,
                        y: 0,
                        width: w as i32,
                        height: h as i32,
                    };
                    let mut bd: BitmapData = std::mem::zeroed();
                    if lock_bits(bmp, &rect, IMAGE_LOCK_MODE_READ, PIXEL_FORMAT_32BPP_ARGB, &mut bd) != 0
                        || bd.scan0.is_null()
                    {
                        return Err("锁定截图位图失败".into());
                    }

                    let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
                    let mut dib = vec![0u8; hdr_size + img_bytes];
                    let hdr = BITMAPINFOHEADER {
                        biSize: hdr_size as u32,
                        biWidth: w as i32,
                        biHeight: h as i32, // Positive = bottom-up DIB (maximum compatibility)
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        biSizeImage: img_bytes as u32,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    };
                    std::ptr::copy_nonoverlapping(
                        &hdr as *const BITMAPINFOHEADER as *const u8,
                        dib.as_mut_ptr(),
                        hdr_size,
                    );

                    // Copy rows into bottom-up order (respecting signed GDI+ stride)
                    let pixels_dst = dib.as_mut_ptr().add(hdr_size);
                    for y in 0..(h as usize) {
                        let src_row = bd.scan0.offset((y as isize) * (bd.stride as isize));
                        let dst_row = pixels_dst.add((h as usize - 1 - y) * row_bytes);
                        std::ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
                    }

                    unlock_bits(bmp, &mut bd);
                    Ok(dib)
                })();

                dispose_image(bmp);
                inner
            })();

            shutdown(token);
            FreeLibrary(dll);
            res
        }
    }

    unsafe fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> bool {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if hmem.is_null() {
            return false;
        }
        let dst = GlobalLock(hmem) as *mut u8;
        if dst.is_null() {
            GlobalFree(hmem);
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        GlobalUnlock(hmem);
        if SetClipboardData(format, hmem).is_null() {
            GlobalFree(hmem);
            return false;
        }
        true
    }

    fn copy_to_clipboard(dib: &[u8], raw_png: Option<&[u8]>) -> bool {
        unsafe {
            let mut opened = false;
            for _ in 0..10 {
                if OpenClipboard(null_mut()) != 0 {
                    opened = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            if !opened {
                return false;
            }

            EmptyClipboard();
            let ok_dib = set_clipboard_bytes(CF_DIB, dib);
            if let Some(png) = raw_png {
                let cf_png = RegisterClipboardFormatW(to_wide("PNG").as_ptr());
                if cf_png != 0 {
                    let _ = set_clipboard_bytes(cf_png, png);
                }
            }
            CloseClipboard();
            ok_dib
        }
    }

    pub fn run(args: &[String]) -> i32 {
        let mut img_path: Option<&str> = None;
        let mut delete_after = false;
        for a in args {
            if a.eq_ignore_ascii_case("--delete") {
                delete_after = true;
            } else if img_path.is_none() && !a.is_empty() {
                img_path = Some(a.as_str());
            }
        }
        let Some(path_str) = img_path else {
            return 2;
        };
        let path = Path::new(path_str);

        let raw_bytes = fs::read(path).ok();
        let raw_png = raw_bytes
            .as_deref()
            .filter(|b| b.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));

        let rc = match decode_image_to_dib(path) {
            Ok(dib) => {
                if copy_to_clipboard(&dib, raw_png) {
                    0
                } else {
                    1
                }
            }
            Err(_) => 1,
        };

        if delete_after {
            let _ = fs::remove_file(path);
        }
        rc
    }
}

#[cfg(windows)]
pub fn run(args: &[String]) -> i32 {
    imp::run(args)
}

#[cfg(not(windows))]
pub fn run(_args: &[String]) -> i32 {
    eprintln!("clipboard-image mode is only supported on Windows");
    1
}
