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
//!
//! The region has to survive minimize/restore cycles. gpui only rebuilds the
//! region when its viewport size, scale or maximised flag changes, and those
//! often report the same values across a minimize/restore, so a region built
//! from minimized-window geometry (whose window rectangle sits at -32000 and
//! whose client size can read as zero) can persist with a broken offset and
//! clip one side of the restored window away. The subclass below therefore
//! tracks the iconic state and rebuilds the region from fresh geometry the
//! moment the window is restored, and the gpui-driven path skips minimized
//! windows entirely.

use gpui::*;

#[cfg(target_os = "windows")]
mod native {
    use std::ffi::c_void;

    pub type Hwnd = *mut c_void;
    pub type Hrgn = *mut c_void;

    pub type SubclassProc =
        unsafe extern "system" fn(Hwnd, u32, usize, isize, usize, usize) -> isize;

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[link(name = "comctl32")]
    unsafe extern "system" {
        pub fn SetWindowSubclass(hwnd: Hwnd, proc: SubclassProc, id: usize, data: usize) -> i32;
        pub fn RemoveWindowSubclass(hwnd: Hwnd, proc: SubclassProc, id: usize) -> i32;
        pub fn DefSubclassProc(hwnd: Hwnd, message: u32, wparam: usize, lparam: isize) -> isize;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn ScreenToClient(hwnd: Hwnd, point: *mut Point) -> i32;
        pub fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        pub fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        pub fn ClientToScreen(hwnd: Hwnd, point: *mut Point) -> i32;
        pub fn SetWindowRgn(hwnd: Hwnd, region: Hrgn, redraw: i32) -> i32;
        pub fn IsZoomed(hwnd: Hwnd) -> i32;
        pub fn IsIconic(hwnd: Hwnd) -> i32;
        pub fn GetDpiForWindow(hwnd: Hwnd) -> u32;
        pub fn ShowWindowAsync(hwnd: Hwnd, cmd: i32) -> i32;
        pub fn SetTimer(
            hwnd: Hwnd,
            id: usize,
            ms: u32,
            proc: Option<unsafe extern "system" fn(Hwnd, u32, usize, u32)>,
        ) -> usize;
        pub fn KillTimer(hwnd: Hwnd, id: usize) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        pub fn CreateRoundRectRgn(
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
            width: i32,
            height: i32,
        ) -> Hrgn;
        pub fn DeleteObject(object: Hrgn) -> i32;
    }
}

/// The rounded window region (Windows): remembers the radius between gpui
/// render calls so the resize subclass can rebuild it after a restore.
#[cfg(target_os = "windows")]
mod region {
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

    use super::native::*;

    const SIZE_MINIMIZED: usize = 1;
    /// One-shot rebuild shortly after a restore: the first `WM_SIZE` can
    /// arrive while the restore animation still reports transient geometry.
    pub const REBUILD_TIMER: usize = 0x53455254;
    const REBUILD_TIMER_MS: u32 = 400;

    /// The rounded radius to clip the window with, in device pixels. `0`
    /// means "no region" (the maximised state). The subclass re-applies it
    /// after a restore, so it must outlive the gpui render call that set it.
    static RADIUS_BITS: AtomicU32 = AtomicU32::new(0);

    /// Whether the window was minimized at the last `WM_SIZE`.
    static WAS_ICONIC: AtomicBool = AtomicBool::new(false);
    /// `(width << 32 | height)` of the geometry the region was last built
    /// from, so repeated size messages do not rebuild needlessly.
    static LAST_GEO: AtomicU64 = AtomicU64::new(0);
    /// `(left << 32 | top)` of that geometry's client offset.
    static LAST_OFF: AtomicU64 = AtomicU64::new(0);

    pub fn set_radius(radius: f32) {
        RADIUS_BITS.store(radius.to_bits(), Ordering::Relaxed);
    }

    fn radius() -> f32 {
        f32::from_bits(RADIUS_BITS.load(Ordering::Relaxed))
    }

    /// Record one `WM_SIZE` and rebuild the region when the window comes back
    /// from minimized.
    ///
    /// gpui's viewport often reports the same size across a minimize/restore,
    /// so the render-driven path may never re-run; without this, a region
    /// built from minimized-window geometry — or a stale one — keeps clipping
    /// the restored window with a wrong offset and one side disappears.
    pub fn on_window_size(hwnd: Hwnd, wparam: usize) {
        if wparam == SIZE_MINIMIZED {
            WAS_ICONIC.store(true, Ordering::Relaxed);
            return;
        }
        if WAS_ICONIC.swap(false, Ordering::Relaxed) {
            // Safe inside the window procedure: this only touches Win32/GDI
            // state, never the gpui objects the render loop holds.
            unsafe {
                apply(hwnd, radius(), true);
                SetTimer(hwnd, REBUILD_TIMER, REBUILD_TIMER_MS, None);
            }
            return;
        }
        // Any other size change (resize, maximize, restore): converge the
        // region even if gpui's render-driven path misses the change.
        unsafe { rebuild_if_changed(hwnd) };
    }

    /// `WM_DPICHANGED` or the one-shot rebuild timer: rebuild unconditionally.
    pub fn force_rebuild(hwnd: Hwnd) {
        // Safe inside the window procedure: this only touches Win32/GDI state.
        unsafe { apply(hwnd, radius(), true) };
    }

    /// Rebuild only when the live geometry differs from the last build.
    unsafe fn rebuild_if_changed(hwnd: Hwnd) {
        unsafe {
            if let Some((width, height, left, top)) = geometry(hwnd) {
                let geo = ((width as u64) << 32) | (height as u64);
                let off = ((left as u64) << 32) | (top as u64);
                if LAST_GEO.load(Ordering::Relaxed) == geo
                    && LAST_OFF.load(Ordering::Relaxed) == off
                {
                    return;
                }
                apply(hwnd, radius(), false);
            }
        }
    }

    /// Live client size and client offset inside the window rectangle, or
    /// `None` while unusable (minimized windows report off-screen garbage).
    unsafe fn geometry(hwnd: Hwnd) -> Option<(i32, i32, i32, i32)> {
        unsafe {
            if IsIconic(hwnd) != 0 {
                return None;
            }
            let mut rect = Rect::default();
            let mut origin = Point::default();
            if GetWindowRect(hwnd, &mut rect) == 0 || ClientToScreen(hwnd, &mut origin) == 0 {
                return None;
            }
            let mut client = Rect::default();
            if GetClientRect(hwnd, &mut client) == 0 {
                return None;
            }
            let width = client.right;
            let height = client.bottom;
            if width <= 0 || height <= 0 {
                return None;
            }
            Some((width, height, origin.x - rect.left, origin.y - rect.top))
        }
    }

    /// Rebuild the rounded region from the window's current geometry.
    ///
    /// `radius` is in device pixels; `0` hands the window back to Windows
    /// with no region (the maximised state), so its own maximize/restore
    /// keeps working. Skipped entirely while the window is minimized: a
    /// minimized window's rectangle sits off-screen at -32000 and its client
    /// size can read as zero, and a region built from that garbage clips the
    /// restored window with a wrong offset — the missing-side bug. The
    /// subclass rebuilds on restore instead.
    ///
    /// `force` rebuilds even when the geometry matches the last build (used
    /// after a restore and on the rebuild timer, where a transient read may
    /// have produced a wrong region at identical-looking geometry).
    pub unsafe fn apply(hwnd: Hwnd, radius: f32, force: bool) {
        unsafe {
            let Some((width, height, left, top)) = geometry(hwnd) else {
                return;
            };
            let geo = ((width as u64) << 32) | (height as u64);
            let off = ((left as u64) << 32) | (top as u64);
            if !force
                && LAST_GEO.load(Ordering::Relaxed) == geo
                && LAST_OFF.load(Ordering::Relaxed) == off
            {
                return;
            }
            let diameter = (radius * 2.0).round() as i32;
            if diameter <= 0 {
                // Maximised: hand the window back to Windows with no region,
                // so its own maximize/restore works. A region left over from
                // the rounded frame can keep the restore button from doing
                // anything when it is clicked.
                SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
                LAST_GEO.store(geo, Ordering::Relaxed);
                LAST_OFF.store(off, Ordering::Relaxed);
                return;
            }
            let right = (left + width).max(left + 1);
            let bottom = (top + height).max(top + 1);
            let region = CreateRoundRectRgn(left, top, right + 1, bottom + 1, diameter, diameter);
            if region.is_null() {
                return;
            }
            if SetWindowRgn(hwnd, region, 1) == 0 {
                DeleteObject(region);
            } else {
                LAST_GEO.store(geo, Ordering::Relaxed);
                LAST_OFF.store(off, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub fn install(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use native::*;

    const SUBCLASS_ID: usize = 0x53454558;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_NCDESTROY: u32 = 0x0082;
    const WM_SIZE: u32 = 0x0005;
    const WM_TIMER: u32 = 0x0113;
    const WM_DPICHANGED: u32 = 0x02E0;
    const HTLEFT: isize = 10;
    const HTRIGHT: isize = 11;
    const HTTOP: isize = 12;
    const HTTOPLEFT: isize = 13;
    const HTTOPRIGHT: isize = 14;
    const HTBOTTOM: isize = 15;
    const HTBOTTOMLEFT: isize = 16;
    const HTBOTTOMRIGHT: isize = 17;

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
                KillTimer(hwnd, region::REBUILD_TIMER);
                RemoveWindowSubclass(hwnd, subclass_proc, id);
                return DefSubclassProc(hwnd, message, wparam, lparam);
            }
            if message == WM_SIZE {
                region::on_window_size(hwnd, wparam);
            }
            if message == WM_TIMER && wparam == region::REBUILD_TIMER {
                KillTimer(hwnd, region::REBUILD_TIMER);
                region::force_rebuild(hwnd);
            }
            if message == WM_DPICHANGED {
                region::force_rebuild(hwnd);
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
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use native::Hwnd;

    // Leave the painted antialiased curve inside the 1-bit native mask: a mask
    // with a slightly smaller radius sits outside the painted arc, so it can
    // never bite into the antialiased outline.
    let scale = window.scale_factor();
    let radius = ((radius - 2.0).max(0.0) * scale).max(0.0);

    // Remember the radius so the resize subclass can rebuild the region after
    // a restore, when the render-driven path may not re-run.
    region::set_radius(radius);

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as Hwnd;

    // Defer `SetWindowRgn`: Windows may synchronously dispatch layout/paint
    // messages, which would re-enter the application while it is borrowed.
    // If the window is minimized by the time this runs, the region is left
    // alone — the subclass rebuilds it from real geometry on restore.
    cx.foreground_executor()
        .spawn(async move {
            unsafe { region::apply(hwnd, radius, false) };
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
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use native::Hwnd;

    const SW_RESTORE: i32 = 9;

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as Hwnd;
    unsafe {
        native::ShowWindowAsync(hwnd, SW_RESTORE);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn restore_window(window: &Window) {
    window.zoom_window();
}
