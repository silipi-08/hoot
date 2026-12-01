// Memory of the webviews that nobody is looking at.
//
// Coucou keeps hidden WebView2 windows alive when needed (e.g. the Settings
// window): windows made later come up blank (see create_settings_window in
// lib.rs), so they cannot simply be closed and made again. Beyond the "low"
// memory target, hidden non-background windows can also be suspended via
// ICoreWebView2_3::TrySuspend so WebView2 releases V8/renderer memory until shown.

use tauri::WebviewWindow;

/// Asks WebView2 to keep `win`'s webview small (`low`) or normal. Best effort: an old
/// WebView2 runtime without the setting, or a window that is not ready yet, is left as is.
#[cfg(windows)]
pub fn set_low(win: &WebviewWindow, low: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use wv2_core::Interface;
    let label = win.label().to_string();
    let result = win.with_webview(move |webview| unsafe {
        let Ok(core) = webview.controller().CoreWebView2() else { return };
        let Ok(core) = core.cast::<ICoreWebView2_19>() else { return }; // an old WebView2 runtime
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        if let Err(err) = core.SetMemoryUsageTargetLevel(level) {
            crate::log::line(format!("webview memory {label}: {err}"));
        }
    });
    if let Err(err) = result {
        crate::log::line(format!("webview memory: with_webview failed: {err}"));
    }
}

/// Suspends or resumes a hidden WebView2 renderer (e.g. Settings while closed).
/// Do NOT call this with `suspend = true` on `island`, which runs periodic JS timers.
#[cfg(windows)]
pub fn set_suspended(win: &WebviewWindow, suspend: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use webview2_com::TrySuspendCompletedHandler;
    use wv2_core::Interface;

    let label = win.label().to_string();
    let result = win.with_webview(move |webview| unsafe {
        let controller = webview.controller();
        let Ok(core) = controller.CoreWebView2() else { return };
        if suspend {
            let _ = controller.SetIsVisible(false);
            if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                let _ = core19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
            }
            if let Ok(core3) = core.cast::<ICoreWebView2_3>() {
                let lbl = label.clone();
                let handler = TrySuspendCompletedHandler::create(Box::new(move |res, _ok| {
                    if let Err(err) = res {
                        crate::log::line(format!("webview suspend {lbl}: {err}"));
                    }
                    Ok(())
                }));
                if let Err(err) = core3.TrySuspend(&handler) {
                    crate::log::line(format!("webview suspend {label}: {err}"));
                }
            }
        } else {
            let _ = controller.SetIsVisible(true);
            if let Ok(core3) = core.cast::<ICoreWebView2_3>() {
                if let Err(err) = core3.Resume() {
                    crate::log::line(format!("webview resume {label}: {err}"));
                }
            }
            if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                let _ = core19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
            }
        }
    });
    if let Err(err) = result {
        crate::log::line(format!("webview suspend: with_webview failed: {err}"));
    }
}

#[cfg(not(windows))]
pub fn set_low(_win: &WebviewWindow, _low: bool) {}

#[cfg(not(windows))]
pub fn set_suspended(_win: &WebviewWindow, _suspend: bool) {}
