// Local change: the island steps aside while a full-screen app, such as a game,
// has the island's display. Over a game an always-on-top window costs frames,
// and the pointer reaching the top edge woke the island and left the game.
// Checked about once a second; the island and its acrylic backdrop are hidden,
// then shown again without taking the focus once the app is gone.

use std::time::Duration;

use tauri::{AppHandle, Manager};

const PERIOD: Duration = Duration::from_millis(900);

/// How many checks in a row must find a full-screen app before the island hides:
/// a window that fills the screen for a moment (an app coming forward) does not count.
const HIDE_AFTER: u32 = 2;

/// Whether the island should now be hidden, given what it was, how many checks
/// in a row found a full-screen app, and this check. It comes back at once.
fn decide(hidden: bool, streak: &mut u32, full_screen: bool) -> bool {
    *streak = if full_screen { streak.saturating_add(1) } else { 0 };
    if hidden { full_screen } else { *streak >= HIDE_AFTER }
}

pub fn spawn_watch(app: AppHandle) {
    std::thread::spawn(move || {
        let mut hidden = false;
        let mut streak = 0;
        loop {
            std::thread::sleep(PERIOD);
            let enabled = app
                .try_state::<crate::Shared>()
                .map(|s| s.settings.lock().unwrap().hide_over_fullscreen)
                .unwrap_or(true);
            let Some(win) = crate::island::window(&app) else { continue };
            let Ok(island) = win.hwnd() else { continue };
            let island = island.0 as isize;
            let want = decide(hidden, &mut streak, enabled && platform::full_screen_over(island));
            if want == hidden {
                continue;
            }
            hidden = want;
            crate::log::line(if want { "full-screen app: island hidden" } else { "full-screen app gone: island back" });
            crate::island_look::set_suspended(&win, want);
            let _ = app.run_on_main_thread(move || platform::show(island, !want));
        }
    });
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL};
    use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsZoomed, SetWindowPos,
        ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE,
    };

    /// True when the foreground window is someone else's app filling the island's display.
    pub fn full_screen_over(island: isize) -> bool {
        unsafe {
            if SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN) {
                return true;
            }
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            if pid == std::process::id() {
                return false;
            }
            let mut class = [0u16; 64];
            let n = GetClassNameW(fg, &mut class).max(0) as usize;
            let class = String::from_utf16_lossy(&class[..n]);
            if is_shell(&class) {
                return false;
            }
            // A maximized window is an ordinary app, even when an auto-hidden taskbar
            // lets it fill the display, and even without a standard title bar: Steam
            // draws its own and still hid the island. Games fill the screen unmaximized.
            if IsZoomed(fg).as_bool() {
                return false;
            }
            let monitor = MonitorFromWindow(fg, MONITOR_DEFAULTTONULL);
            if monitor.is_invalid() || monitor != MonitorFromWindow(HWND(island as *mut c_void), MONITOR_DEFAULTTONEAREST) {
                return false;
            }
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return false;
            }
            let mut r = RECT::default();
            if GetWindowRect(fg, &mut r).is_err() {
                return false;
            }
            covers(r, info.rcMonitor)
        }
    }

    fn is_shell(class: &str) -> bool {
        matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    }

    fn covers(w: RECT, m: RECT) -> bool {
        w.left <= m.left && w.top <= m.top && w.right >= m.right && w.bottom >= m.bottom
    }

    /// Shows the island again without taking the focus (and back on top), or hides it.
    pub fn show(island: isize, visible: bool) {
        let hwnd = HWND(island as *mut c_void);
        unsafe {
            if visible {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
            RECT { left, top, right, bottom }
        }

        #[test]
        fn a_window_fills_the_display_only_when_it_covers_all_of_it() {
            let m = rect(0, 0, 1920, 1080);
            assert!(covers(rect(0, 0, 1920, 1080), m));
            assert!(covers(rect(-8, -8, 1928, 1088), m));
            // A maximized window stops at the taskbar.
            assert!(!covers(rect(0, 0, 1920, 1040), m));
            assert!(!covers(rect(1920, 0, 3840, 1080), m));
        }

        #[test]
        fn the_desktop_and_the_taskbar_are_not_apps() {
            assert!(is_shell("Progman") && is_shell("WorkerW") && is_shell("Shell_TrayWnd"));
            assert!(!is_shell("UnrealWindow"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_of_full_screen_does_not_hide_the_island_and_it_comes_back_at_once() {
        let mut streak = 0;
        // An app that fills the screen for one check (Steam coming forward): nothing.
        assert!(!decide(false, &mut streak, true));
        assert!(!decide(false, &mut streak, false));
        // A game: hidden from the second check in a row.
        assert!(!decide(false, &mut streak, true));
        assert!(decide(false, &mut streak, true));
        // Still there: stays hidden. Gone: back at the first check.
        assert!(decide(true, &mut streak, true));
        assert!(!decide(true, &mut streak, false));
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn full_screen_over(_island: isize) -> bool {
        false
    }
    pub fn show(_island: isize, _visible: bool) {}
}
