// Claude plan usage — background live lookup via Anthropic's OAuth usage endpoint.
//
// Reads the user's own OAuth token from `~/.claude/.credentials.json` (read-only,
// never modified or logged), calls `https://api.anthropic.com/api/oauth/usage`
// with no redirects, and returns sanitized `five_hour` / `seven_day` objects.
// If the short-lived access token is expired (while a refresh token exists), a
// brief zero-token `claude` startup refresh is triggered inside a hidden ConPTY
// (rate-limited to once per 30 min) before retrying once.

use std::path::Path;
use std::sync::atomic::{self, AtomicBool, AtomicU64};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::{log, platform};

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const OAUTH_BETA: &str = "oauth-2025-04-20";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const EXPIRY_MARGIN_SECS: f64 = 60.0;
const REFRESH_COOLDOWN_SECS: u64 = 1_800;

static BUSY: AtomicBool = AtomicBool::new(false);
static LAST_REFRESH_ATTEMPT: AtomicU64 = AtomicU64::new(0);

struct NotBusy;
impl Drop for NotBusy {
    fn drop(&mut self) {
        BUSY.store(false, atomic::Ordering::Release);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Credentials {
    pub access_token: String,
    pub expires_at_ms: Option<f64>,
    pub has_refresh: bool,
}

enum FetchOutcome {
    Ok(Value),
    Unauthorized,
    RateLimited,
    Error(String),
}

fn now_secs_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Parses `~/.claude/.credentials.json` -> `claudeAiOauth`.
pub fn read_credentials_from(path: &Path) -> Option<Credentials> {
    let bytes = std::fs::read(path).ok()?;
    let root: Value = serde_json::from_slice(&bytes).ok()?;
    let oauth = root.get("claudeAiOauth")?.as_object()?;
    let access_token = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let expires_at_ms = oauth.get("expiresAt").and_then(Value::as_f64).filter(|v| v.is_finite());
    let has_refresh = oauth
        .get("refreshToken")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    Some(Credentials {
        access_token,
        expires_at_ms,
        has_refresh,
    })
}

/// True when `expires_at_ms` is present and within `EXPIRY_MARGIN_SECS` of expiry.
pub fn is_expired(expires_at_ms: Option<f64>, now_secs: f64) -> bool {
    expires_at_ms.is_some_and(|ms| (ms / 1000.0) <= now_secs + EXPIRY_MARGIN_SECS)
}

/// Extracts and validates only `five_hour` and `seven_day` from `/api/oauth/usage`.
pub fn sanitize_oauth_usage(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let mut out = serde_json::Map::new();
    for key in ["five_hour", "seven_day"] {
        let Some(win) = obj.get(key).and_then(Value::as_object) else {
            continue;
        };
        let Some(util) = win.get("utilization").and_then(Value::as_f64) else {
            continue;
        };
        if !util.is_finite() || !(0.0..=200.0).contains(&util) {
            continue;
        }
        let resets_at = match win.get("resets_at") {
            Some(Value::String(s)) if !s.trim().is_empty() => Value::String(s.clone()),
            Some(Value::Number(n)) if n.as_f64().is_some_and(|v| v > 0.0) => Value::Number(n.clone()),
            Some(Value::Null) | None if util == 0.0 => Value::Null,
            _ => continue,
        };
        out.insert(
            key.to_string(),
            json!({
                "used_percentage": util,
                "resets_at": resets_at,
            }),
        );
    }
    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

async fn fetch_usage(token: &str) -> FetchOutcome {
    let client = match reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(e) => return FetchOutcome::Error(format!("client build: {e}")),
    };
    let ua = format!("Hoot/{}", env!("CARGO_PKG_VERSION"));
    let resp = match client
        .get(USAGE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", OAUTH_BETA)
        .header("User-Agent", ua)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return FetchOutcome::Error(format!("request failed: {e}")),
    };
    let status = resp.status().as_u16();
    if status == 401 || status == 403 {
        return FetchOutcome::Unauthorized;
    }
    if status == 429 {
        return FetchOutcome::RateLimited;
    }
    if !resp.status().is_success() {
        return FetchOutcome::Error(format!("HTTP {status}"));
    }
    match resp.json::<Value>().await {
        Ok(v) => match sanitize_oauth_usage(&v) {
            Some(clean) => FetchOutcome::Ok(clean),
            None => FetchOutcome::Error("empty or unexpected usage payload".to_string()),
        },
        Err(e) => FetchOutcome::Error(format!("invalid JSON: {e}")),
    }
}

#[cfg(windows)]
fn try_cli_token_refresh(creds_path: &Path) -> bool {
    let now = now_secs_u64();
    let prev = LAST_REFRESH_ATTEMPT.load(atomic::Ordering::Relaxed);
    if now.saturating_sub(prev) < REFRESH_COOLDOWN_SECS {
        return false;
    }
    if LAST_REFRESH_ATTEMPT
        .compare_exchange(prev, now, atomic::Ordering::AcqRel, atomic::Ordering::Relaxed)
        .is_err()
    {
        return false;
    }

    let Some(exe) = crate::claude_code::exe() else {
        return false;
    };
    let relay_dir = crate::settings::local_dir().join("relay");
    let _ = std::fs::create_dir_all(&relay_dir);

    let child = match crate::agy_plan::conpty::spawn(
        &exe,
        &[
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--no-session-persistence",
            "--disable-slash-commands",
        ],
        &relay_dir,
        &[("CLAUDECODE", None)],
    ) {
        Ok(c) => c,
        Err(err) => {
            log::line(format!("claude plan usage: refresh spawn failed: {err}"));
            return false;
        }
    };

    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let mut refreshed = false;
    while std::time::Instant::now() < deadline {
        if let Some(c) = read_credentials_from(creds_path) {
            if !is_expired(c.expires_at_ms, now_secs_f64()) {
                refreshed = true;
                break;
            }
        }
        if child.has_exited() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    drop(child);
    refreshed
}

#[cfg(not(windows))]
fn try_cli_token_refresh(_creds_path: &Path) -> bool {
    false
}

/// Fetches live Claude usage windows, or `None` when paused, unauthenticated,
/// rate-limited, or unreachable.
pub async fn read() -> Option<Value> {
    if crate::integrations::PAUSED.load(atomic::Ordering::Relaxed) {
        return None;
    }
    if BUSY.swap(true, atomic::Ordering::AcqRel) {
        return None;
    }
    let _busy = NotBusy;

    let creds_path = platform::home_dir().join(".claude").join(".credentials.json");
    let mut creds = read_credentials_from(&creds_path)?;

    if is_expired(creds.expires_at_ms, now_secs_f64()) {
        if !creds.has_refresh {
            return None;
        }
        let path_for_refresh = creds_path.clone();
        let refreshed = tauri::async_runtime::spawn_blocking(move || try_cli_token_refresh(&path_for_refresh))
            .await
            .unwrap_or(false);
        if !refreshed {
            return None;
        }
        creds = read_credentials_from(&creds_path)?;
        if is_expired(creds.expires_at_ms, now_secs_f64()) {
            return None;
        }
    }

    match fetch_usage(&creds.access_token).await {
        FetchOutcome::Ok(v) => Some(v),
        FetchOutcome::RateLimited => {
            log::line("claude plan usage: rate-limited (HTTP 429)");
            None
        }
        FetchOutcome::Unauthorized if creds.has_refresh => {
            let path_for_refresh = creds_path.clone();
            let refreshed = tauri::async_runtime::spawn_blocking(move || try_cli_token_refresh(&path_for_refresh))
                .await
                .unwrap_or(false);
            if !refreshed {
                return None;
            }
            let updated = read_credentials_from(&creds_path)?;
            match fetch_usage(&updated.access_token).await {
                FetchOutcome::Ok(v) => Some(v),
                FetchOutcome::RateLimited => {
                    log::line("claude plan usage: rate-limited (HTTP 429)");
                    None
                }
                FetchOutcome::Unauthorized => {
                    log::line("claude plan usage: unauthorized after refresh");
                    None
                }
                FetchOutcome::Error(err) => {
                    log::line(format!("claude plan usage: {err}"));
                    None
                }
            }
        }
        FetchOutcome::Unauthorized => {
            log::line("claude plan usage: unauthorized");
            None
        }
        FetchOutcome::Error(err) => {
            log::line(format!("claude plan usage: {err}"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_full_and_zero_windows_and_drops_invalid() {
        let raw = json!({
            "five_hour": { "utilization": 0.0, "resets_at": null },
            "seven_day": { "utilization": 62.5, "resets_at": "2026-12-08T10:00:00Z" },
            "extra_metric": { "utilization": 99.0 }
        });
        let clean = sanitize_oauth_usage(&raw).unwrap();
        assert_eq!(clean["five_hour"]["used_percentage"], 0.0);
        assert!(clean["five_hour"]["resets_at"].is_null());
        assert_eq!(clean["seven_day"]["used_percentage"], 62.5);
        assert_eq!(clean["seven_day"]["resets_at"], "2026-12-08T10:00:00Z");
        assert!(clean.get("extra_metric").is_none());

        // Non-zero window without reset timestamp is rejected; out-of-range utilization is rejected.
        let bad = json!({
            "five_hour": { "utilization": 15.0, "resets_at": null },
            "seven_day": { "utilization": 250.0, "resets_at": "2026-12-08T10:00:00Z" }
        });
        assert!(sanitize_oauth_usage(&bad).is_none());
    }

    #[test]
    fn expiry_respects_margin() {
        let now = 1_700_000_000.0;
        assert!(!is_expired(None, now));
        assert!(is_expired(Some((now + 30.0) * 1000.0), now));
        assert!(!is_expired(Some((now + 120.0) * 1000.0), now));
    }

    #[test]
    fn reads_valid_credentials_and_rejects_bad() {
        let dir = std::env::temp_dir().join(format!("hoot-claude-creds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("creds.json");

        std::fs::write(
            &file,
            r#"{"claudeAiOauth":{"accessToken":"tok-123","refreshToken":"ref-1","expiresAt":1700001000000}}"#,
        )
        .unwrap();
        let creds = read_credentials_from(&file).unwrap();
        assert_eq!(creds.access_token, "tok-123");
        assert_eq!(creds.expires_at_ms, Some(1_700_001_000_000.0));
        assert!(creds.has_refresh);

        std::fs::write(&file, r#"{"claudeAiOauth":{}}"#).unwrap();
        assert!(read_credentials_from(&file).is_none());
        assert!(read_credentials_from(&dir.join("missing.json")).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
