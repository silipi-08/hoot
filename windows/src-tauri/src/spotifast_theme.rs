//! Syncs Windows accent color into Spotifast custom theme files (`accent-sync.json`
//! and `accent-sync-light.json`) and triggers `spotifast.exe reload-themes` when
//! the accent changes.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

static LAST_ACCENT: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

/// Resolves Spotifast's `themes` directory: portable beside `spotifast.exe` when
/// `spotifast-portable.txt` is present, otherwise `%APPDATA%\spotifast\config\themes`.
pub fn themes_dir_for_exe(exe: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    if parent.join("spotifast-portable.txt").is_file() {
        return Some(parent.join("spotifast-data").join("config").join("themes"));
    }
    #[cfg(windows)]
    {
        return std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("spotifast").join("config").join("themes"));
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn parse_hex(hex: &str) -> Option<[u8; 3]> {
    let h = hex.trim().strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([((v >> 16) & 0xff) as u8, ((v >> 8) & 0xff) as u8, (v & 0xff) as u8])
}

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn luminance([r, g, b]: [u8; 3]) -> f64 {
    let lin = |c: u8| {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

fn mix(base: [u8; 3], tint: [u8; 3], ratio: f64) -> [u8; 3] {
    let r = ratio.clamp(0.0, 1.0);
    let ch = |a: u8, b: u8| ((f64::from(a) * (1.0 - r)) + (f64::from(b) * r)).round().clamp(0.0, 255.0) as u8;
    [ch(base[0], tint[0]), ch(base[1], tint[1]), ch(base[2], tint[2])]
}

fn rgb_to_hsl([r, g, b]: [u8; 3]) -> (f64, f64, f64) {
    let (r, g, b) = (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let mut h = if (max - r).abs() < 1e-6 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h /= 6.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> [u8; 3] {
    if s < 1e-6 {
        let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return [v, v, v];
    }
    let hue2rgb = |p: f64, q: f64, mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            return p + (q - p) * 6.0 * t;
        }
        if t < 0.5 {
            return q;
        }
        if t < 2.0 / 3.0 {
            return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
        }
        p
    };
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let r = (hue2rgb(p, q, h + 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = (hue2rgb(p, q, h) * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (hue2rgb(p, q, h - 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    [r, g, b]
}

fn readable_accent(rgb: [u8; 3], dark_bg: bool) -> ([u8; 3], [u8; 3]) {
    let (h, s, mut l) = rgb_to_hsl(rgb);
    let sat = if s > 0.15 && dark_bg { s.max(0.50) } else { s };
    if dark_bg {
        for _ in 0..12 {
            if luminance(hsl_to_rgb(h, sat, l)) >= 0.20 || l >= 0.78 {
                break;
            }
            l = (l + 0.06).min(0.78);
        }
        let ui = hsl_to_rgb(h, sat, l);
        let hover = hsl_to_rgb(h, sat, (l + 0.08).min(0.88));
        (ui, hover)
    } else {
        for _ in 0..12 {
            if luminance(hsl_to_rgb(h, s, l)) <= 0.30 || l <= 0.24 {
                break;
            }
            l = (l - 0.06).max(0.24);
        }
        let ui = hsl_to_rgb(h, s, l);
        let hover = hsl_to_rgb(h, s, (l - 0.07).max(0.16));
        (ui, hover)
    }
}

/// Generates a Spotifast custom theme JSON matching `accent_hex` (`#RRGGBB`).
pub fn build_theme_json(accent_hex: &str, dark: bool) -> Option<String> {
    let raw = parse_hex(accent_hex)?;
    let (accent_ui, accent_hover) = readable_accent(raw, dark);
    let on_accent = if luminance(accent_ui) > 0.42 {
        if dark { "#0a140e" } else { "#14171a" }
    } else {
        "#ffffff"
    };

    let colors = if dark {
        serde_json::json!({
            "window": hex(mix([0x0f, 0x11, 0x14], raw, 0.10)),
            "panel": hex(mix([0x15, 0x18, 0x1c], raw, 0.13)),
            "surface": hex(mix([0x1d, 0x21, 0x27], raw, 0.16)),
            "surface_hover": hex(mix([0x26, 0x2b, 0x33], raw, 0.18)),
            "surface_active": hex(mix([0x2f, 0x35, 0x3f], raw, 0.22)),
            "outline": hex(mix([0x2a, 0x30, 0x38], raw, 0.20)),
            "text": "#f2f4f6",
            "secondary": "#b6bec9",
            "dim": "#7a8391",
            "accent": hex(accent_ui),
            "accent_hover": hex(accent_hover),
            "on_accent": on_accent,
            "danger": "#f5717f",
            "warning": "#f2b85c",
            "overlay": hex(mix([0x22, 0x27, 0x2e], raw, 0.16)),
            "tint": format!("#{:02x}{:02x}{:02x}26", raw[0], raw[1], raw[2]),
        })
    } else {
        serde_json::json!({
            "window": hex(mix([0xf8, 0xf9, 0xfb], raw, 0.05)),
            "panel": hex(mix([0xff, 0xff, 0xff], raw, 0.03)),
            "surface": hex(mix([0xee, 0xf0, 0xf3], raw, 0.08)),
            "surface_hover": hex(mix([0xe3, 0xe6, 0xeb], raw, 0.11)),
            "surface_active": hex(mix([0xd7, 0xdb, 0xe1], raw, 0.14)),
            "outline": hex(mix([0xdd, 0xe1, 0xe6], raw, 0.12)),
            "text": "#14171a",
            "secondary": "#535b66",
            "dim": "#8b939e",
            "accent": hex(accent_ui),
            "accent_hover": hex(accent_hover),
            "on_accent": on_accent,
            "danger": "#d63b4c",
            "warning": "#b87a14",
            "overlay": hex(mix([0xff, 0xff, 0xff], raw, 0.04)),
            "tint": format!("#{:02x}{:02x}{:02x}18", raw[0], raw[1], raw[2]),
        })
    };

    let doc = serde_json::json!({
        "base": if dark { "dark" } else { "light" },
        "colors": colors,
    });
    serde_json::to_string_pretty(&doc).ok()
}

fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, content.as_bytes())?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(path);
        fs::rename(&tmp, path)?;
    }
    Ok(())
}

/// Writes `accent-sync.json` + `accent-sync-light.json` and notifies a running
/// Spotifast instance whenever `accent_hex` changes.
pub fn sync_accent(accent_hex: &str) {
    let norm = accent_hex.trim().to_ascii_uppercase();
    if parse_hex(&norm).is_none() {
        return;
    }
    {
        let mut last = LAST_ACCENT.lock().unwrap();
        if last.as_deref() == Some(norm.as_str()) {
            return;
        }
        *last = Some(norm.clone());
    }
    let _ = std::thread::Builder::new()
        .name("spotifast-accent-sync".into())
        .spawn(move || apply_accent(&norm));
}

fn apply_accent(accent_hex: &str) {
    let Some(exe) = crate::spotify::spotifast_exe() else { return };
    let Some(dir) = themes_dir_for_exe(&exe) else { return };
    let Some(dark_json) = build_theme_json(accent_hex, true) else { return };
    let Some(light_json) = build_theme_json(accent_hex, false) else { return };
    if let Err(err) = fs::create_dir_all(&dir) {
        crate::log::line(format!("spotifast theme dir failed: {err}"));
        return;
    }
    if let Err(err) = write_atomic(&dir.join("accent-sync.json"), &dark_json) {
        crate::log::line(format!("spotifast dark theme write failed: {err}"));
        return;
    }
    if let Err(err) = write_atomic(&dir.join("accent-sync-light.json"), &light_json) {
        crate::log::line(format!("spotifast light theme write failed: {err}"));
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new(&exe)
            .arg("reload-themes")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_hex_color(s: &str) -> bool {
        let Some(rest) = s.strip_prefix('#') else { return false };
        (rest.len() == 6 || rest.len() == 8) && rest.bytes().all(|b| b.is_ascii_hexdigit())
    }

    #[test]
    fn builds_valid_dark_and_light_themes_for_diverse_accents() {
        for hex_in in ["#8B54B9", "#111111", "#FFF200", "#394526", "#D13438"] {
            for (dark, expected_base) in [(true, "dark"), (false, "light")] {
                let raw = build_theme_json(hex_in, dark).expect("valid json");
                let parsed: serde_json::Value = serde_json::from_str(&raw).expect("parse json");
                assert_eq!(parsed["base"], expected_base);
                let colors = parsed["colors"].as_object().expect("colors object");
                assert!(colors.len() >= 15);
                for (k, v) in colors {
                    let s = v.as_str().expect("string color");
                    assert!(is_hex_color(s), "invalid hex for {hex_in} ({expected_base}) {k}: {s}");
                }
            }
        }
        assert!(build_theme_json("not-a-color", true).is_none());
    }

    #[test]
    fn resolves_portable_themes_dir_when_marker_exists() {
        let base = std::env::temp_dir().join(format!("hoot-spotifast-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let exe = base.join("spotifast.exe");
        fs::write(&exe, b"").unwrap();
        fs::write(base.join("spotifast-portable.txt"), b"portable").unwrap();

        let dir = themes_dir_for_exe(&exe).unwrap();
        assert_eq!(dir, base.join("spotifast-data").join("config").join("themes"));

        let _ = fs::remove_dir_all(&base);
    }
}
