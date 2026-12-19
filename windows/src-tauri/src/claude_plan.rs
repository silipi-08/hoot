// Claude plan usage — background live lookup via Anthropic's OAuth usage endpoint.
//
// Reads the user's own OAuth token from `~/.claude/.credentials.json`,
// refreshes expired access tokens purely over HTTPS (coordinated via
// `~/.claude/.oauth_refresh.lock` and atomic write-back so rotating refresh
// tokens are never lost), calls `https://api.anthropic.com/api/oauth/usage`
// with no redirects, and returns sanitized `five_hour` / `seven_day` objects.
// Never spawns background child processes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{self, AtomicBool, AtomicU64};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::{log, platform};

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const OAUTH_BETA: &str = "oauth-2025-04-20";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const EXPIRY_MARGIN_SECS: f64 = 60.0;
const REFRESH_FAIL_COOLDOWN_SECS: u64 = 300;
const LOCK_STALE_SECS: u64 = 60;

static BUSY: AtomicBool = AtomicBool::new(false);
static LAST_REFRESH_FAIL_SECS: AtomicU64 = AtomicU64::new(0);

struct NotBusy;
impl Drop for NotBusy {
    fn drop(&mut self) {
        BUSY.store(false, atomic::Ordering::Release);
    }
}

struct RefreshLockGuard {
    path: PathBuf,
}

impl Drop for RefreshLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.path);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Credentials {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<f64>,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RefreshedToken {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: i64,
    pub refresh_token_expires_at_ms: Option<i64>,
    pub scopes: Option<Vec<String>>,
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

fn now_ms_i64() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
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
    let refresh_token = oauth
        .get("refreshToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let scopes = oauth
        .get("scopes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(Credentials {
        access_token,
        refresh_token,
        expires_at_ms,
        scopes,
    })
}

/// True when `expires_at_ms` is present and within `EXPIRY_MARGIN_SECS` of expiry.
pub fn is_expired(expires_at_ms: Option<f64>, now_secs: f64) -> bool {
    expires_at_ms.is_some_and(|ms| (ms / 1000.0) <= now_secs + EXPIRY_MARGIN_SECS)
}

/// Parses Anthropic `/v1/oauth/token` refresh payload without storing or logging secrets.
pub fn parse_refresh_response(raw: &Value, now_ms: i64) -> Option<RefreshedToken> {
    let obj = raw.as_object()?;
    let access_token = obj
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let expires_in = obj
        .get("expires_in")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 31_536_000.0)?;
    let expires_at_ms = now_ms.saturating_add((expires_in * 1000.0).round() as i64);

    let refresh_token = obj
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let refresh_token_expires_at_ms = obj
        .get("refresh_token_expires_in")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 315_360_000.0)
        .map(|secs| now_ms.saturating_add((secs * 1000.0).round() as i64));
    let scopes = obj
        .get("scope")
        .and_then(Value::as_str)
        .map(|s| {
            s.split_ascii_whitespace()
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());

    Some(RefreshedToken {
        access_token,
        refresh_token,
        expires_at_ms,
        refresh_token_expires_at_ms,
        scopes,
    })
}

/// Atomically updates `claudeAiOauth` token fields in `~/.claude/.credentials.json`,
/// preserving all unrelated fields.
pub fn apply_refreshed_credentials(
    creds_path: &Path,
    refreshed: &RefreshedToken,
) -> std::io::Result<()> {
    let bytes = std::fs::read(creds_path)?;
    let mut root: Value = serde_json::from_slice(&bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let oauth = root
        .get_mut("claudeAiOauth")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "missing claudeAiOauth object",
            )
        })?;

    oauth.insert(
        "accessToken".to_string(),
        Value::String(refreshed.access_token.clone()),
    );
    oauth.insert("expiresAt".to_string(), json!(refreshed.expires_at_ms));
    if let Some(ref rt) = refreshed.refresh_token {
        oauth.insert("refreshToken".to_string(), Value::String(rt.clone()));
    }
    if let Some(rt_exp) = refreshed.refresh_token_expires_at_ms {
        oauth.insert("refreshTokenExpiresAt".to_string(), json!(rt_exp));
    }
    if let Some(ref sc) = refreshed.scopes {
        oauth.insert("scopes".to_string(), json!(sc));
    }

    let serialized = serde_json::to_vec(&root)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let parent = creds_path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = parent.join(format!(".credentials.json.hoot.{}.tmp", std::process::id()));
    std::fs::write(&tmp_path, &serialized)?;
    if let Err(err) = std::fs::rename(&tmp_path, creds_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

async fn acquire_refresh_lock(creds_path: &Path) -> Option<RefreshLockGuard> {
    let lock_dir = creds_path.parent()?.join(".oauth_refresh.lock");
    for attempt in 0..5 {
        match std::fs::create_dir(&lock_dir) {
            Ok(()) => return Some(RefreshLockGuard { path: lock_dir }),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = std::fs::metadata(&lock_dir)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
                    .is_some_and(|age| age.as_secs() >= LOCK_STALE_SECS);
                if stale && std::fs::remove_dir(&lock_dir).is_ok() {
                    if std::fs::create_dir(&lock_dir).is_ok() {
                        return Some(RefreshLockGuard { path: lock_dir });
                    }
                }
                if attempt < 4 {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            }
            Err(_) => return None,
        }
    }
    None
}

async fn refresh_credentials(
    creds_path: &Path,
    previous_access_token: &str,
    force: bool,
) -> Option<Credentials> {
    let now = now_secs_u64();
    let prev_fail = LAST_REFRESH_FAIL_SECS.load(atomic::Ordering::Relaxed);
    if prev_fail > 0 && now.saturating_sub(prev_fail) < REFRESH_FAIL_COOLDOWN_SECS {
        return None;
    }

    let Some(_lock) = acquire_refresh_lock(creds_path).await else {
        let fresh = read_credentials_from(creds_path)?;
        let fresh_ready = !is_expired(fresh.expires_at_ms, now_secs_f64())
            && (!force || fresh.access_token != previous_access_token);
        return fresh_ready.then_some(fresh);
    };

    // Another process (e.g. Claude CLI) may have just completed the rotation.
    let fresh = read_credentials_from(creds_path)?;
    if !is_expired(fresh.expires_at_ms, now_secs_f64())
        && (!force || fresh.access_token != previous_access_token)
    {
        return Some(fresh);
    }

    let refresh_token = fresh.refresh_token.as_deref()?;
    let client = match reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            LAST_REFRESH_FAIL_SECS.store(now, atomic::Ordering::Release);
            log::line(format!("claude plan usage: refresh client build: {e}"));
            return None;
        }
    };

    let mut body = serde_json::Map::new();
    body.insert("grant_type".to_string(), json!("refresh_token"));
    body.insert("refresh_token".to_string(), json!(refresh_token));
    body.insert("client_id".to_string(), json!(OAUTH_CLIENT_ID));
    if !fresh.scopes.is_empty() {
        body.insert("scope".to_string(), json!(fresh.scopes.join(" ")));
    }

    let ua = format!("Hoot/{}", env!("CARGO_PKG_VERSION"));
    let resp = match client
        .post(TOKEN_URL)
        .header("User-Agent", ua)
        .json(&Value::Object(body))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            LAST_REFRESH_FAIL_SECS.store(now, atomic::Ordering::Release);
            log::line(format!("claude plan usage: token refresh request failed: {e}"));
            return None;
        }
    };

    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        LAST_REFRESH_FAIL_SECS.store(now, atomic::Ordering::Release);
        log::line(format!("claude plan usage: token refresh HTTP {status}"));
        return None;
    }

    let raw = match resp.json::<Value>().await {
        Ok(v) => v,
        Err(e) => {
            LAST_REFRESH_FAIL_SECS.store(now, atomic::Ordering::Release);
            log::line(format!("claude plan usage: invalid token refresh JSON: {e}"));
            return None;
        }
    };

    let Some(refreshed) = parse_refresh_response(&raw, now_ms_i64()) else {
        LAST_REFRESH_FAIL_SECS.store(now, atomic::Ordering::Release);
        log::line("claude plan usage: unexpected token refresh payload");
        return None;
    };

    if let Err(err) = apply_refreshed_credentials(creds_path, &refreshed) {
        log::line(format!(
            "claude plan usage: failed to save refreshed credentials ({:?})",
            err.kind()
        ));
    }

    LAST_REFRESH_FAIL_SECS.store(0, atomic::Ordering::Release);
    Some(read_credentials_from(creds_path).unwrap_or(Credentials {
        access_token: refreshed.access_token,
        refresh_token: refreshed.refresh_token.or(fresh.refresh_token),
        expires_at_ms: Some(refreshed.expires_at_ms as f64),
        scopes: refreshed.scopes.unwrap_or(fresh.scopes),
    }))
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
    let mut did_refresh = false;

    if is_expired(creds.expires_at_ms, now_secs_f64()) {
        creds.refresh_token.as_ref()?;
        creds = refresh_credentials(&creds_path, &creds.access_token, false).await?;
        did_refresh = true;
    }

    match fetch_usage(&creds.access_token).await {
        FetchOutcome::Ok(v) => Some(v),
        FetchOutcome::RateLimited => {
            log::line("claude plan usage: rate-limited (HTTP 429)");
            None
        }
        FetchOutcome::Unauthorized if !did_refresh && creds.refresh_token.is_some() => {
            let updated = refresh_credentials(&creds_path, &creds.access_token, true).await?;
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
            r#"{"claudeAiOauth":{"accessToken":"tok-123","refreshToken":"ref-1","expiresAt":1700001000000,"scopes":["user:profile","user:inference"]}}"#,
        )
        .unwrap();
        let creds = read_credentials_from(&file).unwrap();
        assert_eq!(creds.access_token, "tok-123");
        assert_eq!(creds.refresh_token.as_deref(), Some("ref-1"));
        assert_eq!(creds.expires_at_ms, Some(1_700_001_000_000.0));
        assert_eq!(
            creds.scopes,
            vec!["user:profile".to_string(), "user:inference".to_string()]
        );

        std::fs::write(&file, r#"{"claudeAiOauth":{}}"#).unwrap();
        assert!(read_credentials_from(&file).is_none());
        assert!(read_credentials_from(&dir.join("missing.json")).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_refresh_response_and_rejects_invalid() {
        let now_ms = 1_700_000_000_000i64;
        let parsed = parse_refresh_response(
            &json!({
                "access_token": "new-acc",
                "refresh_token": "new-ref",
                "expires_in": 7200,
                "refresh_token_expires_in": 2592000,
                "scope": "user:profile user:inference"
            }),
            now_ms,
        )
        .unwrap();
        assert_eq!(parsed.access_token, "new-acc");
        assert_eq!(parsed.refresh_token.as_deref(), Some("new-ref"));
        assert_eq!(parsed.expires_at_ms, now_ms + 7_200_000);
        assert_eq!(
            parsed.refresh_token_expires_at_ms,
            Some(now_ms + 2_592_000_000)
        );
        assert_eq!(
            parsed.scopes,
            Some(vec![
                "user:profile".to_string(),
                "user:inference".to_string()
            ])
        );

        assert!(parse_refresh_response(&json!({"expires_in": 3600}), now_ms).is_none());
        assert!(parse_refresh_response(&json!({"access_token": "a", "expires_in": 0}), now_ms).is_none());
    }

    #[test]
    fn applies_refreshed_credentials_preserving_other_fields() {
        let dir = std::env::temp_dir().join(format!("hoot-claude-apply-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".credentials.json");

        std::fs::write(
            &file,
            r#"{"otherTop":{"keep":true},"claudeAiOauth":{"accessToken":"old-acc","refreshToken":"old-ref","expiresAt":1700000000000,"scopes":["user:profile"],"subscriptionType":"pro","accountUuid":"acc-uuid"}}"#,
        )
        .unwrap();

        let refreshed = RefreshedToken {
            access_token: "new-acc".to_string(),
            refresh_token: Some("new-ref".to_string()),
            expires_at_ms: 1_700_007_200_000,
            refresh_token_expires_at_ms: Some(1_702_592_000_000),
            scopes: None,
        };
        apply_refreshed_credentials(&file, &refreshed).unwrap();

        let updated: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(updated["otherTop"]["keep"], true);
        assert_eq!(updated["claudeAiOauth"]["accessToken"], "new-acc");
        assert_eq!(updated["claudeAiOauth"]["refreshToken"], "new-ref");
        assert_eq!(updated["claudeAiOauth"]["expiresAt"], 1_700_007_200_000i64);
        assert_eq!(
            updated["claudeAiOauth"]["refreshTokenExpiresAt"],
            1_702_592_000_000i64
        );
        assert_eq!(updated["claudeAiOauth"]["subscriptionType"], "pro");
        assert_eq!(updated["claudeAiOauth"]["accountUuid"], "acc-uuid");
        assert_eq!(updated["claudeAiOauth"]["scopes"], json!(["user:profile"]));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
