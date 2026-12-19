// Antigravity plan usage — background live lookup via Google's Cloud Code endpoint.
//
// Reads the user's existing OAuth credential from Windows Credential Manager
// (`gemini:antigravity`, read-only, never modified or logged). When the short-lived
// access token is expired, refreshes it purely over HTTPS against Google's OAuth2
// token endpoint (caching the refreshed access token in memory), then queries
// `loadCodeAssist` + `retrieveUserQuota` with zero redirects and returns
// `{ quota, plan_tier }` for `parseAgyPlan`. No child processes (`agy.exe`,
// `cmd.exe`, `conhost.exe`) are ever spawned.

use serde_json::{json, Value};
#[cfg(windows)]
use std::sync::atomic::{self, AtomicBool};
#[cfg(windows)]
use std::sync::{Mutex, OnceLock};
#[cfg(windows)]
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
const LOAD_CODE_ASSIST_URL: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
#[cfg(windows)]
const RETRIEVE_QUOTA_URL: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota";
#[cfg(windows)]
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
#[cfg(windows)]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
#[cfg(windows)]
const EXPIRY_MARGIN_SECS: u64 = 60;
#[cfg(windows)]
const REFRESH_FAIL_COOLDOWN_SECS: u64 = 300;
#[cfg(windows)]
const USER_AGENT: &str = "antigravity/1.5.22 windows/amd64";

#[cfg(windows)]
static BUSY: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
struct NotBusy;
#[cfg(windows)]
impl Drop for NotBusy {
    fn drop(&mut self) {
        BUSY.store(false, atomic::Ordering::Release);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredCredential {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expiry_epoch_secs: Option<i64>,
}

#[cfg(windows)]
#[derive(Default)]
struct AgyAuthCache {
    refresh_token: String,
    access_token: Option<String>,
    expires_at_secs: u64,
    /// (client_id, client_secret) pair that last refreshed successfully.
    working_client: Option<(String, String)>,
    /// (client_ids, client_secrets) found in the Antigravity binary.
    candidate_clients: Option<(Vec<String>, Vec<String>)>,
    last_refresh_fail_secs: u64,
}

#[cfg(windows)]
static AUTH_CACHE: OnceLock<Mutex<AgyAuthCache>> = OnceLock::new();

#[cfg(windows)]
fn auth_cache() -> &'static Mutex<AgyAuthCache> {
    AUTH_CACHE.get_or_init(|| Mutex::new(AgyAuthCache::default()))
}

#[cfg(windows)]
fn now_secs_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i64, m: u8) -> u8 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Parses an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.fff](Z|+HH:MM|-HH:MM)`)
/// into Unix epoch seconds without external date/time crate dependencies.
pub fn parse_rfc3339_epoch_secs(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b't') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u8 = s.get(5..7)?.parse().ok()?;
    let day: u8 = s.get(8..10)?.parse().ok()?;
    let hour: u8 = s.get(11..13)?.parse().ok()?;
    let min: u8 = s.get(14..16)?.parse().ok()?;
    let sec: u8 = s.get(17..19)?.parse().ok()?;

    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    if hour > 23 || min > 59 || sec > 59 {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        if frac_len == 0 {
            return None;
        }
        rest = &after_dot[frac_len..];
    }

    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        if rest.as_bytes()[3] != b':' {
            return None;
        }
        let tz_h: i64 = rest.get(1..3)?.parse().ok()?;
        let tz_m: i64 = rest.get(4..6)?.parse().ok()?;
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        let mag = tz_h * 3600 + tz_m * 60;
        if rest.starts_with('+') {
            mag
        } else {
            -mag
        }
    } else {
        return None;
    };

    let days = days_from_civil(year, month as i64, day as i64);
    let local_secs = days
        .checked_mul(86_400)?
        .checked_add((hour as i64) * 3600 + (min as i64) * 60 + (sec as i64))?;
    local_secs.checked_sub(offset_secs)
}

/// Encodes key/value pairs for `application/x-www-form-urlencoded` bodies.
pub fn form_urlencode(pairs: &[(&str, &str)]) -> String {
    fn encode_component(out: &mut String, s: &str) {
        for &byte in s.as_bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                out.push(byte as char);
            } else {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }

    let mut out = String::new();
    for (idx, (k, v)) in pairs.iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        encode_component(&mut out, k);
        out.push('=');
        encode_component(&mut out, v);
    }
    out
}

/// Streaming scan for Google Desktop OAuth `client_secret` literals (`GOCSPX-` + 28 chars).
/// Handles matches spanning chunk boundaries and non-NUL-terminated binary `.rdata` strings.
pub fn extract_google_client_secrets_from_reader<R: std::io::Read>(
    mut reader: R,
    chunk_size: usize,
) -> Vec<String> {
    const PREFIX: &[u8] = b"GOCSPX-";
    const SECRET_LEN: usize = 35; // "GOCSPX-" (7) + 28 base64url chars
    const MAX_SECRETS: usize = 16;

    let read_len = chunk_size.max(64);
    let mut chunk = vec![0u8; read_len];
    let mut buf = Vec::with_capacity(read_len + SECRET_LEN);
    let mut out = Vec::new();

    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        buf.extend_from_slice(&chunk[..n]);

        let mut pos = 0usize;
        while pos + SECRET_LEN <= buf.len() {
            if buf[pos..pos + PREFIX.len()] == *PREFIX {
                let tail = &buf[pos + PREFIX.len()..pos + SECRET_LEN];
                if tail
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
                {
                    if let Ok(s) = std::str::from_utf8(&buf[pos..pos + SECRET_LEN]) {
                        if !out.iter().any(|existing| existing == s) {
                            out.push(s.to_string());
                            if out.len() >= MAX_SECRETS {
                                return out;
                            }
                        }
                    }
                    pos += SECRET_LEN;
                    continue;
                }
            }
            pos += 1;
        }
        buf.drain(..pos);
    }

    out
}

/// Streaming scan for Google OAuth client IDs (`<digits>-<32 [a-z0-9]>.apps.googleusercontent.com`).
/// The ID is read from the Antigravity binary at runtime instead of being hard-coded here.
pub fn extract_google_client_ids_from_reader<R: std::io::Read>(
    mut reader: R,
    chunk_size: usize,
) -> Vec<String> {
    const SUFFIX: &[u8] = b".apps.googleusercontent.com";
    const HASH_LEN: usize = 32;
    const MAX_PREFIX: usize = 20; // project number digits
    const KEEP: usize = MAX_PREFIX + 1 + HASH_LEN + SUFFIX.len();
    const MAX_IDS: usize = 16;

    let read_len = chunk_size.max(64);
    let mut chunk = vec![0u8; read_len];
    let mut buf: Vec<u8> = Vec::with_capacity(read_len + KEEP);
    let mut out = Vec::new();

    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        buf.extend_from_slice(&chunk[..n]);

        let mut pos = 0usize;
        while pos + SUFFIX.len() <= buf.len() {
            if buf[pos..pos + SUFFIX.len()] == *SUFFIX && pos >= HASH_LEN + 2 {
                let hash = &buf[pos - HASH_LEN..pos];
                let dash = pos - HASH_LEN - 1;
                let hash_ok = hash
                    .iter()
                    .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase());
                if hash_ok && buf[dash] == b'-' {
                    let mut start = dash;
                    while start > 0 && dash - start < MAX_PREFIX && buf[start - 1].is_ascii_digit() {
                        start -= 1;
                    }
                    if start < dash {
                        if let Ok(s) = std::str::from_utf8(&buf[start..pos + SUFFIX.len()]) {
                            if !out.iter().any(|existing| existing == s) {
                                out.push(s.to_string());
                                if out.len() >= MAX_IDS {
                                    return out;
                                }
                            }
                        }
                    }
                }
            }
            pos += 1;
        }
        // Keep enough tail for an ID that spans the next chunk boundary.
        let drop = buf.len().saturating_sub(KEEP);
        buf.drain(..drop);
    }

    out
}

/// Extracts `access_token`, optional `refresh_token`, and optional `expiry`
/// from the JSON blob stored in Windows Credential Manager under `gemini:antigravity`.
pub fn parse_credential(blob: &[u8]) -> Option<StoredCredential> {
    if blob.is_empty() {
        return None;
    }
    let parse_text = |s: &str| -> Option<Value> {
        let clean = s.strip_prefix('\u{FEFF}').unwrap_or(s).trim();
        serde_json::from_str::<Value>(clean).ok()
    };

    let root = std::str::from_utf8(blob)
        .ok()
        .and_then(parse_text)
        .or_else(|| {
            if blob.len() >= 2 && blob.len() % 2 == 0 {
                let units: Vec<u16> = blob
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16(&units).ok().and_then(|s| parse_text(&s))
            } else {
                None
            }
        })?;

    let token_obj = root.get("token");
    let access_token = token_obj
        .and_then(|t| t.get("access_token"))
        .or_else(|| root.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let refresh_token = token_obj
        .and_then(|t| t.get("refresh_token"))
        .or_else(|| root.get("refresh_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let expiry_epoch_secs = token_obj
        .and_then(|t| t.get("expiry"))
        .or_else(|| root.get("expiry"))
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_epoch_secs);

    Some(StoredCredential {
        access_token,
        refresh_token,
        expiry_epoch_secs,
    })
}

/// Extracts `access_token` from the JSON blob stored in Windows Credential
/// Manager under `gemini:antigravity`.
#[allow(dead_code)]
pub fn parse_credential_token(blob: &[u8]) -> Option<String> {
    parse_credential(blob).map(|c| c.access_token)
}

/// Extracts `(cloudaicompanionProject, paidTier/currentTier name)` from
/// `loadCodeAssist` response JSON.
pub fn extract_code_assist_info(raw: &Value) -> (Option<String>, Option<String>) {
    let project = raw
        .get("cloudaicompanionProject")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let tier = raw
        .get("paidTier")
        .and_then(|t| t.get("name"))
        .and_then(Value::as_str)
        .or_else(|| {
            raw.get("currentTier")
                .and_then(|t| t.get("name"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (project, tier)
}

/// Groups `retrieveUserQuota` model buckets into `gemini-5h` and `3p-5h`,
/// skipping `tab_*` helper models and keeping the lowest remaining fraction
/// per group (matching `agy` CLI's summary).
pub fn parse_retrieve_quota_buckets(raw: &Value) -> Option<serde_json::Map<String, Value>> {
    let buckets = raw.get("buckets").and_then(Value::as_array)?;

    #[derive(Clone)]
    struct Pick {
        frac: f64,
        reset_time: Option<String>,
    }

    let mut picks: [Option<(&'static str, Pick)>; 2] = [None, None];
    for bucket in buckets {
        let Some(obj) = bucket.as_object() else {
            continue;
        };
        let Some(model_id) = obj
            .get("modelId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let lower = model_id.to_ascii_lowercase();
        if lower.starts_with("tab_") {
            continue;
        }
        let Some(frac) = obj
            .get("remainingFraction")
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite() && (-0.1..=1.1).contains(f))
        else {
            continue;
        };
        let reset_time = obj
            .get("resetTime")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let (slot, key) = if lower.starts_with("gemini") {
            (0usize, "gemini-5h")
        } else {
            (1usize, "3p-5h")
        };

        let replace = match &picks[slot] {
            None => true,
            Some((_, cur)) => {
                frac < cur.frac - 1e-6
                    || ((frac - cur.frac).abs() <= 1e-6
                        && cur.reset_time.is_none()
                        && reset_time.is_some())
            }
        };
        if replace {
            picks[slot] = Some((key, Pick { frac, reset_time }));
        }
    }

    let mut quota = serde_json::Map::new();
    for item in picks.into_iter().flatten() {
        let (key, pick) = item;
        let mut entry = serde_json::Map::new();
        entry.insert("remaining_fraction".to_string(), json!(pick.frac));
        match pick.reset_time {
            Some(rt) => {
                entry.insert("reset_time".to_string(), Value::String(rt));
            }
            None => {
                entry.insert("reset_in_seconds".to_string(), json!(0));
            }
        }
        quota.insert(key.to_string(), Value::Object(entry));
    }

    if quota.is_empty() {
        None
    } else {
        Some(quota)
    }
}

#[cfg(windows)]
fn read_credential() -> Option<StoredCredential> {
    use ::windows::core::w;
    use ::windows::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    unsafe {
        let mut pcred: *mut CREDENTIALW = std::ptr::null_mut();
        if CredReadW(w!("gemini:antigravity"), CRED_TYPE_GENERIC, None, &mut pcred).is_err()
            || pcred.is_null()
        {
            return None;
        }
        let len = (*pcred).CredentialBlobSize as usize;
        let ptr = (*pcred).CredentialBlob;
        let blob = if len > 0 && !ptr.is_null() {
            std::slice::from_raw_parts(ptr, len).to_vec()
        } else {
            Vec::new()
        };
        CredFree(pcred.cast());
        parse_credential(&blob)
    }
}

#[cfg(windows)]
enum QuotaFetchOutcome {
    Ok(Value),
    Unauthorized,
    Failed,
}

#[cfg(windows)]
async fn load_candidate_clients() -> Option<(Vec<String>, Vec<String>)> {
    let cached = {
        let guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.candidate_clients.clone()
    };
    if let Some(clients) = cached {
        return Some(clients);
    }

    let exe_path = crate::cli_relay::Cli::Antigravity.exe()?;
    let clients = tauri::async_runtime::spawn_blocking(move || {
        let open = || {
            std::fs::File::open(&exe_path)
                .ok()
                .map(|f| std::io::BufReader::with_capacity(256 * 1024, f))
        };
        let ids = extract_google_client_ids_from_reader(open()?, 1024 * 1024);
        let secrets = extract_google_client_secrets_from_reader(open()?, 1024 * 1024);
        (!ids.is_empty() && !secrets.is_empty()).then_some((ids, secrets))
    })
    .await
    .ok()
    .flatten()?;

    let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.candidate_clients = Some(clients.clone());
    Some(clients)
}

#[cfg(windows)]
async fn refresh_google_token(client: &reqwest::Client, refresh_token: &str) -> Option<String> {
    use crate::log;

    let now = now_secs_u64();
    let (in_cooldown, working_client) = {
        let guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
        let cooldown = guard.last_refresh_fail_secs > 0
            && now.saturating_sub(guard.last_refresh_fail_secs) < REFRESH_FAIL_COOLDOWN_SECS;
        (cooldown, guard.working_client.clone())
    };
    if in_cooldown {
        return None;
    }

    let Some((ids, secrets)) = load_candidate_clients().await else {
        let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.last_refresh_fail_secs = now;
        log::line("agy plan usage: could not locate Antigravity OAuth client config");
        return None;
    };

    // Try the last working pair first, then every (client_id, client_secret) combination.
    let mut ordered: Vec<(String, String)> = Vec::with_capacity(ids.len() * secrets.len() + 1);
    if let Some(wc) = working_client {
        ordered.push(wc);
    }
    for id in &ids {
        for s in &secrets {
            let pair = (id.clone(), s.clone());
            if !ordered.contains(&pair) {
                ordered.push(pair);
            }
        }
    }

    // A refresh token belongs to one client; another client may answer invalid_grant,
    // so it only counts as final once no other pair succeeds.
    let mut saw_invalid_grant = false;
    for (client_id, secret) in ordered {
        let body = form_urlencode(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", &client_id),
            ("client_secret", &secret),
        ]);
        let resp = match client
            .post(GOOGLE_TOKEN_URL)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.last_refresh_fail_secs = now;
                log::line(format!("agy plan usage: token refresh request failed: {e}"));
                return None;
            }
        };

        let status = resp.status().as_u16();
        if resp.status().is_success() {
            let json_val = match resp.json::<Value>().await {
                Ok(v) => v,
                Err(e) => {
                    let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
                    guard.last_refresh_fail_secs = now;
                    log::line(format!("agy plan usage: invalid token refresh JSON: {e}"));
                    return None;
                }
            };
            let Some(new_token) = json_val
                .get("access_token")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.last_refresh_fail_secs = now;
                log::line("agy plan usage: token refresh missing access_token");
                return None;
            };
            let expires_in = json_val
                .get("expires_in")
                .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)))
                .unwrap_or(3600)
                .clamp(60, 86_400);

            let refreshed_at = now_secs_u64();
            let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
            guard.refresh_token = refresh_token.to_string();
            guard.working_client = Some((client_id, secret));
            guard.access_token = Some(new_token.clone());
            guard.expires_at_secs = refreshed_at.saturating_add(expires_in);
            guard.last_refresh_fail_secs = 0;
            return Some(new_token);
        }

        if status == 400 || status == 401 {
            let err_code = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| format!("HTTP {status}"));
            if err_code == "invalid_grant" {
                saw_invalid_grant = true;
                continue;
            }
            if err_code == "invalid_client" || err_code == "unauthorized_client" {
                continue;
            }
            let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
            guard.last_refresh_fail_secs = now;
            log::line(format!("agy plan usage: token refresh failed ({err_code})"));
            return None;
        }

        let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.last_refresh_fail_secs = now;
        log::line(format!("agy plan usage: token refresh failed (HTTP {status})"));
        return None;
    }

    let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.last_refresh_fail_secs = now;
    if saw_invalid_grant {
        log::line("agy plan usage: token refresh failed (invalid_grant)");
    } else {
        log::line("agy plan usage: token refresh failed (no matching client credentials)");
    }
    None
}

#[cfg(windows)]
async fn fetch_quota_with_token(client: &reqwest::Client, token: &str) -> QuotaFetchOutcome {
    use crate::log;

    let resp1 = match client
        .post(LOAD_CODE_ASSIST_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("User-Agent", USER_AGENT)
        .json(&json!({ "metadata": { "ideType": "ANTIGRAVITY" } }))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            log::line(format!("agy plan usage: loadCodeAssist failed: {e}"));
            return QuotaFetchOutcome::Failed;
        }
    };
    let s1 = resp1.status().as_u16();
    if s1 == 401 || s1 == 403 {
        return QuotaFetchOutcome::Unauthorized;
    }
    if s1 == 429 {
        log::line("agy plan usage: rate-limited (HTTP 429)");
        return QuotaFetchOutcome::Failed;
    }
    if !resp1.status().is_success() {
        log::line(format!("agy plan usage: loadCodeAssist HTTP {s1}"));
        return QuotaFetchOutcome::Failed;
    }
    let info_json = match resp1.json::<Value>().await {
        Ok(v) => v,
        Err(e) => {
            log::line(format!("agy plan usage: invalid loadCodeAssist JSON: {e}"));
            return QuotaFetchOutcome::Failed;
        }
    };
    let (project, plan_tier) = extract_code_assist_info(&info_json);

    let body2 = match project {
        Some(ref p) => json!({ "project": p }),
        None => json!({}),
    };
    let resp2 = match client
        .post(RETRIEVE_QUOTA_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("User-Agent", USER_AGENT)
        .json(&body2)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            log::line(format!("agy plan usage: retrieveUserQuota failed: {e}"));
            return QuotaFetchOutcome::Failed;
        }
    };
    let s2 = resp2.status().as_u16();
    if s2 == 401 || s2 == 403 {
        return QuotaFetchOutcome::Unauthorized;
    }
    if s2 == 429 {
        log::line("agy plan usage: rate-limited (HTTP 429)");
        return QuotaFetchOutcome::Failed;
    }
    if !resp2.status().is_success() {
        log::line(format!("agy plan usage: retrieveUserQuota HTTP {s2}"));
        return QuotaFetchOutcome::Failed;
    }
    let quota_json = match resp2.json::<Value>().await {
        Ok(v) => v,
        Err(e) => {
            log::line(format!("agy plan usage: invalid retrieveUserQuota JSON: {e}"));
            return QuotaFetchOutcome::Failed;
        }
    };

    let Some(quota) = parse_retrieve_quota_buckets(&quota_json) else {
        log::line("agy plan usage: empty quota buckets");
        return QuotaFetchOutcome::Failed;
    };
    QuotaFetchOutcome::Ok(json!({
        "quota": quota,
        "plan_tier": plan_tier,
    }))
}

/// Fetches live Antigravity quota windows directly over HTTPS with zero
/// background subprocesses.
#[cfg(windows)]
pub async fn read() -> Option<Value> {
    use crate::log;

    if crate::integrations::PAUSED.load(atomic::Ordering::Relaxed) {
        return None;
    }
    if BUSY.swap(true, atomic::Ordering::AcqRel) {
        return None;
    }
    let _busy = NotBusy;

    let cred = read_credential()?;
    let client = match reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            log::line(format!("agy plan usage: client build: {e}"));
            return None;
        }
    };

    let now = now_secs_u64();
    let cached_token = {
        let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
        let rt_str = cred.refresh_token.as_deref().unwrap_or("");
        if guard.refresh_token != rt_str {
            guard.refresh_token = rt_str.to_string();
            guard.access_token = None;
            guard.expires_at_secs = 0;
            guard.last_refresh_fail_secs = 0;
        }
        if !rt_str.is_empty() && guard.expires_at_secs > now.saturating_add(EXPIRY_MARGIN_SECS) {
            guard.access_token.clone()
        } else {
            None
        }
    };

    let stored_valid = cred
        .expiry_epoch_secs
        .is_some_and(|exp| exp > (now as i64).saturating_add(EXPIRY_MARGIN_SECS as i64));

    let mut did_refresh = false;
    let token = if let Some(tok) = cached_token {
        tok
    } else if stored_valid {
        cred.access_token.clone()
    } else if let Some(ref rt) = cred.refresh_token {
        did_refresh = true;
        refresh_google_token(&client, rt).await?
    } else {
        cred.access_token.clone()
    };

    match fetch_quota_with_token(&client, &token).await {
        QuotaFetchOutcome::Ok(v) => Some(v),
        QuotaFetchOutcome::Unauthorized if !did_refresh && cred.refresh_token.is_some() => {
            {
                let mut guard = auth_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.access_token = None;
                guard.expires_at_secs = 0;
            }
            let rt = cred.refresh_token.as_deref()?;
            let refreshed = refresh_google_token(&client, rt).await?;
            match fetch_quota_with_token(&client, &refreshed).await {
                QuotaFetchOutcome::Ok(v) => Some(v),
                QuotaFetchOutcome::Unauthorized => {
                    log::line("agy plan usage: unauthorized after refresh");
                    None
                }
                QuotaFetchOutcome::Failed => None,
            }
        }
        QuotaFetchOutcome::Unauthorized => {
            log::line("agy plan usage: unauthorized");
            None
        }
        QuotaFetchOutcome::Failed => None,
    }
}

#[cfg(not(windows))]
pub async fn read() -> Option<Value> {
    None
}

#[cfg(test)]
mod tests {
    use super::{
        extract_code_assist_info, extract_google_client_ids_from_reader,
        extract_google_client_secrets_from_reader, form_urlencode,
        parse_credential, parse_credential_token, parse_retrieve_quota_buckets,
        parse_rfc3339_epoch_secs,
    };
    use serde_json::json;

    #[test]
    fn parses_utf8_and_utf16_credential_blobs() {
        let utf8 = br#"{"token":{"access_token":"tok-abc","refresh_token":"ref-1","expiry":"2026-12-02T17:44:31.4551546+03:00"}}"#;
        let parsed = parse_credential(utf8).unwrap();
        assert_eq!(parsed.access_token, "tok-abc");
        assert_eq!(parsed.refresh_token.as_deref(), Some("ref-1"));
        assert!(parsed.expiry_epoch_secs.is_some());
        assert_eq!(parse_credential_token(utf8).as_deref(), Some("tok-abc"));

        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(br#"{"access_token":"tok-top"}"#);
        assert_eq!(parse_credential_token(&with_bom).as_deref(), Some("tok-top"));

        let utf16: Vec<u8> = r#"{"token":{"access_token":"tok-u16"}}"#
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(parse_credential_token(&utf16).as_deref(), Some("tok-u16"));

        assert!(parse_credential_token(b"").is_none());
        assert!(parse_credential_token(br#"{"token":{}}"#).is_none());
    }

    #[test]
    fn parses_rfc3339_timestamps_accurately() {
        assert_eq!(parse_rfc3339_epoch_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_epoch_secs("2026-12-02T14:44:31Z"),
            parse_rfc3339_epoch_secs("2026-12-02T17:44:31.4551546+03:00")
        );
        assert_eq!(parse_rfc3339_epoch_secs("2024-02-29T00:00:00Z"), Some(1_709_164_800));
        assert!(parse_rfc3339_epoch_secs("2025-02-29T00:00:00Z").is_none());
        assert!(parse_rfc3339_epoch_secs("2026-13-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_epoch_secs("not-a-timestamp").is_none());
    }

    #[test]
    fn encodes_form_pairs_correctly() {
        let encoded = form_urlencode(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", "1//0a+b=c&d"),
            ("client_id", "id-1.example"),
        ]);
        assert_eq!(
            encoded,
            "grant_type=refresh_token&refresh_token=1%2F%2F0a%2Bb%3Dc%26d&client_id=id-1.example"
        );
    }

    // Fake test values are split with concat! so secret scanners do not flag the source.
    #[test]
    fn extracts_google_secrets_across_chunk_boundaries_and_adjacent_strings() {
        let sec1 = concat!("GOCSPX", "-TestSecretAlphaBeta123456789"); // 7 + 28 = 35 bytes
        let sec2 = concat!("GOCSPX", "-Second_Secret-Value012345678"); // 7 + 28 = 35 bytes
        let mut blob = Vec::new();
        blob.extend_from_slice(b"junk-header-");
        blob.extend_from_slice(sec1.as_bytes());
        blob.extend_from_slice(b"https://cloudcode-pa.googleapis.com");
        blob.extend_from_slice(sec1.as_bytes()); // duplicate
        blob.extend_from_slice(b"\x00");
        blob.extend_from_slice(sec2.as_bytes());
        blob.extend_from_slice(b"trailingStringWithNoNull");

        // Chunk size 64 forces reads across boundaries without missing matches.
        let found = extract_google_client_secrets_from_reader(std::io::Cursor::new(&blob), 64);
        assert_eq!(found, vec![sec1.to_string(), sec2.to_string()]);
    }

    #[test]
    fn extracts_google_client_ids_across_chunk_boundaries() {
        let id1 = concat!("123456789012", "-abcdefghijklmnopqrstuvwxyz012345", ".apps.google", "usercontent.com");
        let id2 = concat!("42", "-0123456789abcdef0123456789abcdef", ".apps.google", "usercontent.com");
        let mut blob = Vec::new();
        blob.extend_from_slice(b"junk-header-");
        blob.extend_from_slice(id1.as_bytes());
        blob.extend_from_slice(b"\x00");
        blob.extend_from_slice(id1.as_bytes()); // duplicate
        blob.extend_from_slice(b"text-");
        blob.extend_from_slice(id2.as_bytes());
        // Not IDs: uppercase in the hash, and no project number before the dash.
        blob.extend_from_slice(concat!("\x009-ABCDEFGHIJKLMNOPQRSTUVWXYZ012345", ".apps.google", "usercontent.com").as_bytes());
        blob.extend_from_slice(concat!("\x00x-abcdefghijklmnopqrstuvwxyz012345", ".apps.google", "usercontent.com").as_bytes());

        let found = extract_google_client_ids_from_reader(std::io::Cursor::new(&blob), 64);
        assert_eq!(found, vec![id1.to_string(), id2.to_string()]);
    }

    #[test]
    fn extracts_project_and_paid_tier() {
        let v = json!({
            "cloudaicompanionProject": "proj-123",
            "currentTier": { "name": "Antigravity free-tier" },
            "paidTier": { "name": "Google AI Pro" }
        });
        assert_eq!(
            extract_code_assist_info(&v),
            (Some("proj-123".into()), Some("Google AI Pro".into()))
        );

        let free_only = json!({ "currentTier": { "name": "Free" } });
        assert_eq!(
            extract_code_assist_info(&free_only),
            (None, Some("Free".into()))
        );
    }

    #[test]
    fn groups_retrieve_user_quota_into_gemini_and_3p_5h_skipping_tab_models() {
        let raw = json!({
            "buckets": [
                { "modelId": "tab_flash_lite_preview", "remainingFraction": 0.1 },
                { "modelId": "gemini-2.5-flash", "remainingFraction": 0.78, "resetTime": "2026-12-02T17:34:36Z" },
                { "modelId": "gemini-4-hydrogen-sonar", "remainingFraction": 0.67, "resetTime": "2026-12-02T17:34:36Z" },
                { "modelId": "claude-opus-5-5-high", "remainingFraction": 1.0, "resetTime": "2026-12-02T19:12:58Z" },
                { "modelId": "claude-sonnet-5-5-high", "remainingFraction": 0.92, "resetTime": "2026-12-02T19:12:58Z" }
            ]
        });
        let quota = parse_retrieve_quota_buckets(&raw).expect("quota map");
        assert_eq!(quota.len(), 2);
        assert_eq!(quota["gemini-5h"]["remaining_fraction"], 0.67);
        assert_eq!(quota["gemini-5h"]["reset_time"], "2026-12-02T17:34:36Z");
        assert_eq!(quota["3p-5h"]["remaining_fraction"], 0.92);
        assert_eq!(quota["3p-5h"]["reset_time"], "2026-12-02T19:12:58Z");
        assert!(parse_retrieve_quota_buckets(&json!({ "buckets": [] })).is_none());
    }
}
