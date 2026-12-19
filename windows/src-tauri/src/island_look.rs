// Local change: the island's look. Its background can follow the Windows accent
// colour (which Windows itself can take from the wallpaper), and it can sit on
// acrylic.
//
// Acrylic cannot go on the island window itself: that window is a large panel
// the island is drawn in, and the acrylic blur covers a window's whole
// rectangle (WebView2 draws through DirectComposition, so a window region does
// not clip the blur). Tauri's window effects are worse still on Windows 11: a
// DWM system backdrop, flat grey while its window is inactive, and the island
// never takes the focus. So the blur goes on a small backdrop window of its
// own, kept exactly behind the island's shape as the island moves.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tauri::WebviewWindow;

static ACRYLIC: AtomicBool = AtomicBool::new(false);
/// The island is hidden over a full-screen app (fullscreen.rs): so is the backdrop.
static SUSPENDED: AtomicBool = AtomicBool::new(false);
/// The tint of the blur, 0xAABBGGRR.
static TINT: Mutex<u32> = Mutex::new(0);
/// The last island shape (CSS pixels, island window coordinates).
static LAST_RECT: Mutex<Option<(f64, f64, f64, f64)>> = Mutex::new(None);
/// How far above the screen the backdrop starts, so only its bottom corners are rounded.
const TOP_OVERHANG: i32 = 16;

/// Reads a `REG_DWORD` value under `HKEY_CURRENT_USER`.
#[cfg(windows)]
fn reg_dword(subkey: windows::core::PCWSTR, value_name: windows::core::PCWSTR) -> Option<u32> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value_name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    read.is_ok().then_some(value)
}

/// The Windows accent colour as "#RRGGBB", or None where there is none.
/// Reads `Explorer\Accent\AccentColorMenu` first (updated on manual AND automatic
/// wallpaper/theme changes), then `DWM\ColorizationColor`, then `DWM\AccentColor`.
#[cfg(windows)]
pub fn accent_hex() -> Option<String> {
    use windows::core::w;
    reg_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"), w!("AccentColorMenu"))
        .map(hex_from_abgr)
        .or_else(|| reg_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("ColorizationColor")).map(hex_from_argb))
        .or_else(|| reg_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor")).map(hex_from_abgr))
}

#[cfg(not(windows))]
pub fn accent_hex() -> Option<String> {
    None
}

/// DWM AccentColor / Explorer AccentColorMenu keeps the colour as 0xAABBGGRR.
fn hex_from_abgr(value: u32) -> String {
    let (r, g, b) = (value & 0xFF, (value >> 8) & 0xFF, (value >> 16) & 0xFF);
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// DWM ColorizationColor keeps the colour as 0xAARRGGBB.
fn hex_from_argb(value: u32) -> String {
    let (r, g, b) = ((value >> 16) & 0xFF, (value >> 8) & 0xFF, value & 0xFF);
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// The blur's tint: only a hint of the colour, the island's own background
/// (src/core/look.ts) colours it.
fn tint_abgr(hex: &str) -> u32 {
    let (r, g, b) = rgb(hex).unwrap_or((0, 0, 0));
    (0x10 << 24) | (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r)
}

/// Turns acrylic on or off behind the island, tinted with `tint` ("#RRGGBB").
pub fn set_acrylic(win: &WebviewWindow, on: bool, tint: &str) {
    ACRYLIC.store(on, Ordering::Relaxed);
    *TINT.lock().unwrap() = tint_abgr(tint);
    update(win);
}

/// The island's new shape: the backdrop follows it.
pub fn island_moved(win: &WebviewWindow, x: f64, y: f64, w: f64, h: f64) {
    *LAST_RECT.lock().unwrap() = Some((x, y, w, h));
    if ACRYLIC.load(Ordering::Relaxed) {
        update(win);
    }
}

/// Hides the backdrop with the island over a full-screen app, and brings it back.
pub fn set_suspended(win: &WebviewWindow, suspended: bool) {
    SUSPENDED.store(suspended, Ordering::Relaxed);
    update(win);
}

pub fn is_suspended() -> bool {
    SUSPENDED.load(Ordering::Relaxed)
}

/// Re-applies the backdrop behind the island when acrylic is enabled and not suspended.
pub fn restack(win: &WebviewWindow) {
    if ACRYLIC.load(Ordering::Relaxed) && !SUSPENDED.load(Ordering::Relaxed) {
        update(win);
    }
}

/// The closed island's size (CSS pixels) while the window is shrunk to it, else None.
static CLOSED: Mutex<Option<(f64, f64)>> = Mutex::new(None);

/// The island window moved or was resized (island.rs apply_geometry). Closed,
/// the window is the island itself (`closed` is its size) and the front end
/// sends no new shape: the backdrop covers the window. Open, it goes back to
/// the shape the front end sent, which it does not send again if unchanged.
pub fn window_moved(win: &WebviewWindow, closed: Option<(f64, f64)>) {
    *CLOSED.lock().unwrap() = closed;
    if ACRYLIC.load(Ordering::Relaxed) {
        update(win);
    }
}

/// Where the backdrop goes, in CSS pixels of the island window.
fn backdrop_rect() -> Option<(f64, f64, f64, f64)> {
    match *CLOSED.lock().unwrap() {
        Some((w, h)) => Some((0.0, 0.0, w, h)),
        None => *LAST_RECT.lock().unwrap(),
    }
}

/// Puts the backdrop where the island is (in screen pixels), or hides it.
fn update(win: &WebviewWindow) {
    let w = win.clone();
    // On the main thread, which runs the backdrop's messages, and after any move
    // of the island window asked before: its position is read only then.
    let _ = win.run_on_main_thread(move || {
        let rect = backdrop_rect();
        let on = ACRYLIC.load(Ordering::Relaxed) && !SUSPENDED.load(Ordering::Relaxed);
        let tint = *TINT.lock().unwrap();
        let place = match (on, rect, w.outer_position(), w.scale_factor()) {
            (true, Some((x, y, rw, rh)), Ok(origin), Ok(scale)) if rw >= 2.0 && rh >= 2.0 => {
                let px = |v: f64| (v * scale).round() as i32;
                Some((origin.x + px(x), origin.y + px(y) - TOP_OVERHANG, px(rw), px(rh) + TOP_OVERHANG))
            }
            _ => None,
        };
        let Ok(island) = w.hwnd() else { return };
        backdrop::show(island.0 as isize, place, tint);
    });
}

#[cfg(windows)]
mod backdrop {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};

    use windows::core::{s, w};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATEANDEAT,
        RegisterClassW, SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_HIDE, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    static BACKDROP: AtomicIsize = AtomicIsize::new(0);
    static APPLIED_TINT: AtomicIsize = AtomicIsize::new(-1);

    unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match m {
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATEANDEAT as isize),
            _ => DefWindowProcW(h, m, w, l),
        }
    }

    fn window() -> Option<HWND> {
        let raw = BACKDROP.load(Ordering::Relaxed);
        if raw != 0 {
            return Some(HWND(raw as *mut c_void));
        }
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let class = w!("CoucouIslandBackdrop");
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: module.into(), lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )
            .ok()?;
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &round as *const _ as *const c_void,
                std::mem::size_of_val(&round) as u32,
            );
            BACKDROP.store(hwnd.0 as isize, Ordering::Relaxed);
            Some(hwnd)
        }
    }

    /// The backdrop just under the island window at `place` (x, y, w, h), blurred and tinted; hidden on None.
    pub fn show(island: isize, place: Option<(i32, i32, i32, i32)>, tint: u32) {
        let Some((x, y, w, h)) = place else {
            let raw = BACKDROP.load(Ordering::Relaxed);
            if raw != 0 {
                unsafe {
                    let _ = ShowWindow(HWND(raw as *mut c_void), SW_HIDE);
                }
            }
            return;
        };
        let Some(hwnd) = window() else { return };
        if APPLIED_TINT.swap(tint as isize, Ordering::Relaxed) != tint as isize {
            accent_blur(hwnd, tint);
        }
        unsafe {
            let island_hwnd = HWND(island as *mut c_void);
            let _ = SetWindowPos(
                island_hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(hwnd, Some(island_hwnd), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    /// SetWindowCompositionAttribute's acrylic accent (user32, undocumented but stable since Windows 10).
    fn accent_blur(hwnd: HWND, tint: u32) {
        #[repr(C)]
        struct AccentPolicy {
            state: u32,
            flags: u32,
            /// 0xAABBGGRR.
            gradient: u32,
            animation: u32,
        }
        #[repr(C)]
        struct CompositionData {
            attribute: u32,
            data: *mut c_void,
            size: usize,
        }
        const WCA_ACCENT_POLICY: u32 = 19;
        const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
        // Returns a Win32 BOOL, which nothing here reads.
        type SetWca = unsafe extern "system" fn(HWND, *mut CompositionData) -> i32;
        unsafe {
            let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return };
            let Some(proc) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return };
            let set: SetWca = std::mem::transmute(proc);
            let mut policy = AccentPolicy { state: ACCENT_ENABLE_ACRYLICBLURBEHIND, flags: 0, gradient: tint, animation: 0 };
            let mut data = CompositionData {
                attribute: WCA_ACCENT_POLICY,
                data: &mut policy as *mut AccentPolicy as *mut c_void,
                size: std::mem::size_of::<AccentPolicy>(),
            };
            let _ = set(hwnd, &mut data);
        }
    }
}

#[cfg(not(windows))]
mod backdrop {
    pub fn show(_island: isize, _place: Option<(i32, i32, i32, i32)>, _tint: u32) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accent_is_read_from_dwm_s_abgr_order() {
        assert_eq!(hex_from_abgr(0xFF_33_22_11), "#112233");
        assert_eq!(hex_from_abgr(0x00_00_00_FF), "#FF0000");
        assert_eq!(hex_from_argb(0x00_51_75_A3), "#5175A3");
        assert_eq!(hex_from_argb(0xC4_11_22_33), "#112233");
    }

    #[test]
    fn a_tint_is_six_hex_digits_and_goes_to_dwm_faint() {
        assert_eq!(rgb("#112233"), Some((0x11, 0x22, 0x33)));
        assert_eq!(rgb("112233"), None);
        assert_eq!(rgb("#123"), None);
        assert_eq!(tint_abgr("#112233"), 0x10_33_22_11);
        assert_eq!(tint_abgr("nope"), 0x10_00_00_00);
    }
}
