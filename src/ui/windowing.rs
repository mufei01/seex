//! Native window shape helpers (Windows): clip the main window to its rounded
//! comic frame and keep the edges resizable.
//!
//! The window is a rectangle whose painted shape is a rounded panel. On
//! Windows the unpainted corners and the native non-client frame still
//! composite as an opaque plate over the desktop, so a transparent background
//! alone leaves square corners around the rounded paint. Handing the rounded
//! outline to the system as a window region clips both the corners and the
//! frame away, so the desktop shows through the rounded edge — the same
//! approach CAPS uses for its capsule window. Clipping also removes the native
//! resize frame on the left, right and bottom edges, so a small subclass
//! answers `WM_NCHITTEST` with the matching resize border for points just
//! inside the client edge.

use gpui::*;

#[cfg(target_os = "windows")]
pub fn install(window: &Window) {
    use std::ffi::c_void;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    type Hwnd = *mut c_void;
    type SubclassProc = unsafe extern "system" fn(Hwnd, u32, usize, isize, usize, usize) -> isize;

    const SUBCLASS_ID: usize = 0x53454558;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_NCDESTROY: u32 = 0x0082;
    const HTLEFT: isize = 10;
    const HTRIGHT: isize = 11;
    const HTTOP: isize = 12;
    const HTTOPLEFT: isize = 13;
    const HTTOPRIGHT: isize = 14;
    const HTBOTTOM: isize = 15;
    const HTBOTTOMLEFT: isize = 16;
    const HTBOTTOMRIGHT: isize = 17;

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn SetWindowSubclass(hwnd: Hwnd, proc: SubclassProc, id: usize, data: usize) -> i32;
        fn RemoveWindowSubclass(hwnd: Hwnd, proc: SubclassProc, id: usize) -> i32;
        fn DefSubclassProc(hwnd: Hwnd, message: u32, wparam: usize, lparam: isize) -> isize;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ScreenToClient(hwnd: Hwnd, point: *mut Point) -> i32;
        fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn IsZoomed(hwnd: Hwnd) -> i32;
        fn GetDpiForWindow(hwnd: Hwnd) -> u32;
    }

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as Hwnd;
    if unsafe { SetWindowSubclass(hwnd, subclass_proc, SUBCLASS_ID, 0) } == 0 {
        log::error!("seex: could not install the resize hit-test subclass");
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        id: usize,
        _data: usize,
    ) -> isize {
        unsafe {
            if message == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, subclass_proc, id);
                return DefSubclassProc(hwnd, message, wparam, lparam);
            }
            if message == WM_NCHITTEST && IsZoomed(hwnd) == 0 {
                let mut point = Point {
                    x: (lparam & 0xffff) as i16 as i32,
                    y: ((lparam >> 16) & 0xffff) as i16 as i32,
                };
                if ScreenToClient(hwnd, &mut point) != 0 {
                    let mut client = Rect::default();
                    if GetClientRect(hwnd, &mut client) != 0 {
                        // A 6 pt band, in device pixels, just inside the edge —
                        // the native frame that used to provide this is clipped
                        // away by the rounded window region.
                        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                        let band = (6.0 * scale).round() as i32;
                        let width = client.right;
                        let height = client.bottom;
                        let inside =
                            point.x >= 0 && point.y >= 0 && point.x < width && point.y < height;
                        if inside {
                            let left = point.x < band;
                            let right = point.x >= width - band;
                            let top = point.y < band;
                            let bottom = point.y >= height - band;
                            let hit = match (left, right, top, bottom) {
                                (true, _, true, _) => Some(HTTOPLEFT),
                                (_, true, true, _) => Some(HTTOPRIGHT),
                                (true, _, _, true) => Some(HTBOTTOMLEFT),
                                (_, true, _, true) => Some(HTBOTTOMRIGHT),
                                (true, _, _, _) => Some(HTLEFT),
                                (_, true, _, _) => Some(HTRIGHT),
                                (_, _, true, _) => Some(HTTOP),
                                (_, _, _, true) => Some(HTBOTTOM),
                                _ => None,
                            };
                            if let Some(hit) = hit {
                                return hit;
                            }
                        }
                    }
                }
            }
            DefSubclassProc(hwnd, message, wparam, lparam)
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn install(_window: &Window) {}

#[cfg(target_os = "windows")]
pub fn apply_rounded_region(window: &Window, cx: &App, radius: f32) {
    use std::ffi::c_void;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    type Hwnd = *mut c_void;
    type Hrgn = *mut c_void;

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn ClientToScreen(hwnd: Hwnd, point: *mut Point) -> i32;
        fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn SetWindowRgn(hwnd: Hwnd, region: Hrgn, redraw: i32) -> i32;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateRoundRectRgn(
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
            width: i32,
            height: i32,
        ) -> Hrgn;
        fn DeleteObject(object: Hrgn) -> i32;
    }

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as Hwnd as isize;
    // Leave the painted antialiased curve inside the 1-bit native mask: a mask
    // with a slightly smaller radius sits outside the painted arc, so it can
    // never bite into the antialiased outline.
    let scale = window.scale_factor();
    let radius = ((radius - 2.0).max(0.0) * scale).max(0.0);

    // Defer `SetWindowRgn`: Windows may synchronously dispatch layout/paint
    // messages, which would re-enter the application while it is borrowed.
    cx.foreground_executor()
        .spawn(async move {
            let hwnd = hwnd as Hwnd;
            unsafe {
                let mut rect = Rect::default();
                let mut origin = Point::default();
                if GetWindowRect(hwnd, &mut rect) == 0 || ClientToScreen(hwnd, &mut origin) == 0 {
                    return;
                }
                let mut client = Rect::default();
                if GetClientRect(hwnd, &mut client) == 0 {
                    return;
                }
                // Where the client area starts inside the window rectangle:
                // any non-client frame the system adds has to be clipped too.
                let left = (origin.x - rect.left) as f32;
                let top = (origin.y - rect.top) as f32;
                let width = client.right;
                let height = client.bottom;
                if width <= 0 || height <= 0 {
                    return;
                }
                let diameter = (radius * 2.0).round() as i32;
                if diameter <= 0 {
                    // Maximised: hand the window back to Windows with no region,
                    // so its own maximize/restore works. A region left over from
                    // the rounded frame can keep the restore button from doing
                    // anything when it is clicked.
                    SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
                    return;
                }
                let left = left.round() as i32;
                let top = top.round() as i32;
                let right = (left + width).max(left + 1);
                let bottom = (top + height).max(top + 1);
                let region =
                    CreateRoundRectRgn(left, top, right + 1, bottom + 1, diameter, diameter);
                if region.is_null() {
                    return;
                }
                if SetWindowRgn(hwnd, region, 1) == 0 {
                    DeleteObject(region);
                }
            }
        })
        .detach();
}

#[cfg(not(target_os = "windows"))]
pub fn apply_rounded_region(_window: &Window, _cx: &App, _radius: f32) {}

/// Restores a maximized window to its previous size.
///
/// gpui's `Window::zoom_window()` only maximizes on Windows — its platform
/// `zoom()` always calls `ShowWindowAsync(hwnd, SW_MAXIMIZE)` — so clicking the
/// restore button while maximized did nothing. Restoring has to ask Windows
/// directly.
#[cfg(target_os = "windows")]
pub fn restore_window(window: &Window) {
    use std::ffi::c_void;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    type Hwnd = *mut c_void;
    const SW_RESTORE: i32 = 9;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn ShowWindowAsync(hwnd: Hwnd, cmd: i32) -> i32;
    }

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as Hwnd;
    unsafe {
        ShowWindowAsync(hwnd, SW_RESTORE);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn restore_window(window: &Window) {
    window.zoom_window();
}
