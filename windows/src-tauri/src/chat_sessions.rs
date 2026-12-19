// Local change: the saved Claude Code sessions of the chat folder
// (claude_code::chat_dir), whoever started them: the desktop app, a terminal
// or Coucou's chat. Claude Code keeps them all as transcripts in one project
// folder; the chat view lists them, shows one again and continues it.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Value};

use crate::platform;

/// How many sessions the list shows.
const MAX_ENTRIES: usize = 50;
const TITLE_CHARS: usize = 60;
/// How much of a transcript is read for its source and title: the start (first
/// message) and the end (titles the app sets later). Transcripts run to megabytes.
const HEAD_BYTES: u64 = 256 * 1024;
const TAIL_BYTES: u64 = 64 * 1024;

const MAX_RECENT_FILES: usize = 60;
const LAST_LINE_CHARS: usize = 140;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentSession {
    pub id: String,
    pub bridge_session_id: Option<String>,
    pub title: String,
    pub project: String,
    pub cwd: Option<String>,
    pub updated: i64,
    pub source: String,
    pub last_line: Option<String>,
    pub needs_reply: bool,
}

enum RecentKind {
    Claude(String),
    Antigravity(&'static str),
}

/// All saved Claude Code and Antigravity sessions modified within `hours` hours, newest first.
pub fn list_recent_all(hours: u64) -> Vec<RecentSession> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let cutoff = now.saturating_sub((hours as i64).saturating_mul(3600));
    let home = platform::home_dir();
    let claude_root = home.join(".claude").join("projects");
    let agy_ide = home.join(".gemini").join("antigravity").join("brain");
    let agy_cli = home.join(".gemini").join("antigravity-cli").join("brain");
    list_recent_sources(&claude_root, &[(&agy_ide, "antigravity"), (&agy_cli, "antigravity-cli")], cutoff)
}

fn file_mtime_secs(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).map_err(std::io::Error::other))
        .map(|d| d.as_secs() as i64)
        .ok()
}

fn list_recent_sources(claude_root: &Path, agy_roots: &[(&Path, &'static str)], cutoff: i64) -> Vec<RecentSession> {
    let mut files: Vec<(PathBuf, String, i64, RecentKind)> = Vec::new();
    if let Ok(proj_dirs) = std::fs::read_dir(claude_root) {
        for proj in proj_dirs.flatten() {
            let proj_path = proj.path();
            if !proj_path.is_dir() {
                continue;
            }
            let proj_name = proj.file_name().to_string_lossy().into_owned();
            let Ok(entries) = std::fs::read_dir(&proj_path) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|x| x != "jsonl") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if stem.starts_with("agent-") {
                    continue;
                }
                let Some(secs) = file_mtime_secs(&path) else {
                    continue;
                };
                if secs >= cutoff {
                    let id = stem.to_string();
                    files.push((path, id, secs, RecentKind::Claude(proj_name.clone())));
                }
            }
        }
    }
    for &(brain_root, source) in agy_roots {
        let Ok(dirs) = std::fs::read_dir(brain_root) else {
            continue;
        };
        for conv in dirs.flatten() {
            let conv_path = conv.path();
            if !conv_path.is_dir() {
                continue;
            }
            let id = conv.file_name().to_string_lossy().into_owned();
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                continue;
            }
            let transcript = conv_path.join(".system_generated").join("logs").join("transcript.jsonl");
            let Some(secs) = file_mtime_secs(&transcript) else {
                continue;
            };
            if secs >= cutoff {
                files.push((transcript, id, secs, RecentKind::Antigravity(source)));
            }
        }
    }
    files.sort_by(|a, b| b.2.cmp(&a.2));
    files
        .into_iter()
        .take(MAX_RECENT_FILES)
        .filter_map(|(path, id, updated, kind)| {
            let text = read_ends(&path)?;
            let desc = match kind {
                RecentKind::Claude(proj_name) => describe_recent(&text, &proj_name)?,
                RecentKind::Antigravity(source) => describe_antigravity_transcript(&text, source)?,
            };
            Some(RecentSession {
                id,
                bridge_session_id: desc.bridge_session_id,
                title: desc.title,
                project: desc.project,
                cwd: desc.cwd,
                updated,
                source: desc.source,
                last_line: desc.last_line,
                needs_reply: desc.needs_reply,
            })
        })
        .collect()
}

struct RecentDesc {
    bridge_session_id: Option<String>,
    title: String,
    project: String,
    cwd: Option<String>,
    source: String,
    last_line: Option<String>,
    needs_reply: bool,
}

fn valid_bridge_id(raw: &str) -> bool {
    (raw.starts_with("cse_") || raw.starts_with("session_"))
        && raw.len() <= 128
        && raw.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn truncate_one_line(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= max_chars {
        collapsed
    } else {
        let mut s: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

fn project_label(cwd: Option<&str>, proj_dir_name: &str) -> String {
    if let Some(dir) = cwd {
        let last = dir.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("");
        if !last.is_empty() {
            return last.to_string();
        }
    }
    let cleaned = proj_dir_name.trim_matches('-');
    cleaned
        .rsplit('-')
        .find(|s| !s.is_empty())
        .unwrap_or(proj_dir_name)
        .to_string()
}

fn assistant_text(entry: &Value) -> Option<String> {
    if entry.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let blocks = entry["message"]["content"].as_array()?;
    let text = blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n\n");
    let trimmed = text.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn meaningful_last_line(raw: &str) -> &str {
    raw.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("```"))
        .unwrap_or_else(|| raw.trim())
}

fn describe_recent(text: &str, proj_dir_name: &str) -> Option<RecentDesc> {
    let mut source = None;
    let mut bridge_session_id: Option<String> = None;
    let mut first_message = None;
    let mut set_title = None;
    let mut cwd: Option<String> = None;
    let mut last_role: Option<&str> = None;
    let mut last_text: Option<String> = None;

    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        if bridge_session_id.is_none() {
            bridge_session_id = entry
                .get("bridgeSessionId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| valid_bridge_id(id))
                .map(str::to_string);
        }
        if source.is_none() {
            source = entry.get("entrypoint").and_then(Value::as_str).map(|e| match e {
                "claude-desktop" => "desktop",
                "sdk-cli" => "coucou",
                _ => "terminal",
            });
        }
        if let Some(c) = entry.get("cwd").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty()) {
            cwd = Some(c.to_string());
        }
        match entry.get("type").and_then(Value::as_str) {
            Some("custom-title") => set_title = entry.get("customTitle").and_then(Value::as_str).map(str::to_string),
            Some("ai-title") if set_title.is_none() => {
                set_title = entry.get("aiTitle").and_then(Value::as_str).map(str::to_string)
            }
            Some("user") => {
                if let Some(msg) = typed_text(&entry) {
                    if first_message.is_none() {
                        first_message = Some(msg.clone());
                    }
                    last_role = Some("user");
                    last_text = Some(msg);
                }
            }
            Some("assistant") => {
                if let Some(msg) = assistant_text(&entry) {
                    last_role = Some("assistant");
                    last_text = Some(msg);
                }
            }
            _ => {}
        }
    }

    let raw_title = set_title.filter(|t| !t.trim().is_empty()).or(first_message)?;
    let title: String = raw_title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_CHARS)
        .collect();
    let project = project_label(cwd.as_deref(), proj_dir_name);
    let (last_line, needs_reply) = match (last_role, last_text) {
        (Some("assistant"), Some(raw)) => {
            let line = meaningful_last_line(&raw);
            let needs = line.ends_with('?') || (line.contains('?') && line.chars().count() <= 200);
            (Some(truncate_one_line(line, LAST_LINE_CHARS)), needs)
        }
        (Some("user"), Some(raw)) => (Some(truncate_one_line(&raw, LAST_LINE_CHARS)), false),
        _ => (None, false),
    };

    Some(RecentDesc {
        bridge_session_id,
        title,
        project,
        cwd,
        source: source.unwrap_or("terminal").to_string(),
        last_line,
        needs_reply,
    })
}

fn extract_user_request(raw: &str) -> &str {
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let after = &raw[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after.find("</USER_REQUEST>") {
            return after[..end].trim();
        }
        return after.trim();
    }
    raw.trim()
}

fn describe_antigravity_transcript(text: &str, source: &str) -> Option<RecentDesc> {
    let mut first_user: Option<String> = None;
    let mut last_role: Option<&str> = None;
    let mut last_text: Option<String> = None;

    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        match entry.get("type").and_then(Value::as_str) {
            Some("USER_INPUT") => {
                if let Some(raw) = entry.get("content").and_then(Value::as_str) {
                    let req = extract_user_request(raw);
                    if !req.is_empty() {
                        if first_user.is_none() {
                            first_user = Some(req.to_string());
                        }
                        last_role = Some("user");
                        last_text = Some(req.to_string());
                    }
                }
            }
            Some("PLANNER_RESPONSE") => {
                if let Some(raw) = entry.get("content").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    last_role = Some("assistant");
                    last_text = Some(raw.to_string());
                }
            }
            _ => {}
        }
    }

    let raw_title = first_user?;
    let title: String = raw_title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_CHARS)
        .collect();
    let project = if source == "antigravity-cli" { "Antigravity CLI" } else { "Antigravity" }.to_string();
    let (last_line, needs_reply) = match (last_role, last_text) {
        (Some("assistant"), Some(raw)) => {
            let line = meaningful_last_line(&raw);
            let needs = line.ends_with('?') || (line.contains('?') && line.chars().count() <= 200);
            (Some(truncate_one_line(line, LAST_LINE_CHARS)), needs)
        }
        (Some("user"), Some(raw)) => (Some(truncate_one_line(&raw, LAST_LINE_CHARS)), false),
        _ => (None, false),
    };

    Some(RecentDesc {
        bridge_session_id: None,
        title,
        project,
        cwd: None,
        source: source.to_string(),
        last_line,
        needs_reply,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub title: String,
    /// Unix seconds of the last change.
    pub updated: i64,
    /// Who started it: "desktop", "terminal" or "coucou".
    pub source: String,
}

/// Claude Code's transcript folder for project `dir`: every character that is
/// not a letter or a digit becomes `-` (D:\Notes\Vault → D--Notes-Vault).
fn project_dir(dir: &Path) -> PathBuf {
    let name: String =
        dir.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    platform::home_dir().join(".claude").join("projects").join(name)
}

/// The sessions of the chat folder, newest first.
pub fn list() -> Vec<Entry> {
    let Some(dir) = crate::claude_code::chat_dir() else { return Vec::new() };
    let Ok(read) = std::fs::read_dir(project_dir(&dir)) else { return Vec::new() };
    let mut files: Vec<(PathBuf, i64)> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|p| {
            let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?;
            let secs = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
            Some((p, secs))
        })
        .collect();
    files.sort_by(|a, b| b.1.cmp(&a.1));
    files
        .into_iter()
        .filter_map(|(path, updated)| {
            let id = path.file_stem()?.to_string_lossy().into_owned();
            let (title, source) = describe(&read_ends(&path)?)?;
            Some(Entry { id, title, updated, source })
        })
        .take(MAX_ENTRIES)
        .collect()
}

/// The start and the end of a transcript (all of it when it is small).
fn read_ends(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut head = Vec::new();
    (&mut file).take(HEAD_BYTES).read_to_end(&mut head).ok()?;
    let mut text = String::from_utf8_lossy(&head).into_owned();
    if len > HEAD_BYTES + TAIL_BYTES {
        file.seek(SeekFrom::Start(len - TAIL_BYTES)).ok()?;
        let mut tail = Vec::new();
        file.take(TAIL_BYTES).read_to_end(&mut tail).ok()?;
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(&tail));
    } else if len > HEAD_BYTES {
        file.seek(SeekFrom::Start(HEAD_BYTES)).ok()?;
        let mut rest = Vec::new();
        file.read_to_end(&mut rest).ok()?;
        text.push_str(&String::from_utf8_lossy(&rest));
    }
    Some(text)
}

/// The title and source of a transcript, from whole JSON lines (a line cut at
/// either end does not parse and is skipped). None for a session with no
/// message from the user.
fn describe(text: &str) -> Option<(String, String)> {
    let mut source = None;
    let mut first_message = None;
    let mut set_title = None;
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        if source.is_none() {
            source = entry.get("entrypoint").and_then(Value::as_str).map(|e| match e {
                "claude-desktop" => "desktop",
                "sdk-cli" => "coucou",
                _ => "terminal",
            });
        }
        match entry.get("type").and_then(Value::as_str) {
            // The latest title the user or the app gave wins.
            Some("custom-title") => set_title = entry.get("customTitle").and_then(Value::as_str).map(str::to_string),
            Some("ai-title") if set_title.is_none() => {
                set_title = entry.get("aiTitle").and_then(Value::as_str).map(str::to_string)
            }
            Some("user") if first_message.is_none() => first_message = typed_text(&entry),
            _ => {}
        }
    }
    let title = set_title.filter(|t| !t.trim().is_empty()).or(first_message)?;
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(TITLE_CHARS).collect();
    Some((title, source.unwrap_or("terminal").to_string()))
}

/// What the user typed in a transcript entry; None for meta entries and tool results.
fn typed_text(entry: &Value) -> Option<String> {
    if entry.get("isMeta").and_then(Value::as_bool) == Some(true)
        || entry.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let text = match &entry["message"]["content"] {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => {
            if blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")) {
                return None;
            }
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n\n")
        }
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty() && !is_system_notice(text)).then(|| text.to_string())
}

/// What the app or Claude Code put in the user's turn, not the user: a finished
/// background task, a reminder, a slash command and its output.
fn is_system_notice(text: &str) -> bool {
    ["<task-notification", "<system-reminder", "<command-", "<local-command-"].iter().any(|tag| text.starts_with(tag))
}

/// Claude Code's transcript of session `id`, wherever its project folder is.
fn transcript_path(id: &str) -> Option<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return None;
    }
    let projects = platform::home_dir().join(".claude").join("projects");
    std::fs::read_dir(projects).ok()?.flatten().map(|d| d.path().join(format!("{id}.jsonl"))).find(|p| p.is_file())
}

/// The plain `{"role", "content"}` turns of session `id`: what the user typed
/// and the text of the answers, without tool calls or hook context.
pub fn messages(id: &str) -> Result<Vec<Value>, String> {
    // A local change, so not in the translated strings.
    let path = transcript_path(id).ok_or_else(|| format!("Claude Code has no transcript for chat {id}."))?;
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(parse_transcript(&text))
}

fn parse_transcript(text: &str) -> Vec<Value> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        let said = match entry.get("type").and_then(Value::as_str) {
            Some("user") => typed_text(&entry).map(|t| ("user", t)),
            Some("assistant") => {
                let blocks = entry["message"]["content"].as_array().cloned().unwrap_or_default();
                let text = blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let text = text.trim().to_string();
                (!text.is_empty() && entry.get("isSidechain").and_then(Value::as_bool) != Some(true))
                    .then_some(("assistant", text))
            }
            _ => None,
        };
        let Some((role, said)) = said else { continue };
        match out.last_mut() {
            // One answer comes in several entries (text, tool calls, more text).
            Some((last, text)) if last == role && role == "assistant" => {
                text.push_str("\n\n");
                text.push_str(&said);
            }
            _ => out.push((role.to_string(), said)),
        }
    }
    out.into_iter().map(|(role, content)| json!({ "role": role, "content": content })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transcript_gives_the_typed_messages_and_the_answer_text() {
        let lines = [
            r#"{"type":"attachment"}"#,
            r#"{"type":"user","message":{"content":"hello"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"x"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read"}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"file"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hi"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"there"}]}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"meta"}}"#,
            r#"{"type":"user","message":{"content":"<task-notification>done</task-notification>"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/model</command-name>"}}"#,
            r#"not json"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"again"}]}}"#,
        ]
        .join("\n");
        assert_eq!(
            parse_transcript(&lines),
            vec![
                json!({"role":"user","content":"hello"}),
                json!({"role":"assistant","content":"Hi\n\nthere"}),
                json!({"role":"user","content":"again"}),
            ]
        );
    }

    #[test]
    fn the_title_is_the_one_set_last_or_the_first_message_and_the_source_the_entrypoint() {
        let desktop = [
            r#"{"type":"user","entrypoint":"claude-desktop","message":{"content":"  hello   there "}}"#,
            r#"{"type":"ai-title","aiTitle":"AI title"}"#,
            r#"{"type":"custom-title","customTitle":"First"}"#,
            r#"{"type":"custom-title","customTitle":"Renamed"}"#,
        ]
        .join("\n");
        assert_eq!(describe(&desktop), Some(("Renamed".into(), "desktop".into())));
        let terminal = r#"{"type":"user","entrypoint":"cli","message":{"content":"  hello   there "}}"#;
        assert_eq!(describe(terminal), Some(("hello there".into(), "terminal".into())));
        let coucou = r#"{"type":"user","entrypoint":"sdk-cli","message":{"content":"q"}}"#;
        assert_eq!(describe(coucou).unwrap().1, "coucou");
        assert_eq!(describe(r#"{"type":"attachment","entrypoint":"cli"}"#), None);
        let long = format!(r#"{{"type":"user","message":{{"content":"{}"}}}}"#, "x".repeat(200));
        assert_eq!(describe(&long).unwrap().0.chars().count(), TITLE_CHARS);
    }

    #[test]
    fn the_project_folder_is_named_as_claude_code_names_it() {
        let dir = project_dir(Path::new(r"D:\ObsidianMEMORY\HAFIZ"));
        assert_eq!(dir.file_name().unwrap(), "D--ObsidianMEMORY-HAFIZ");
    }

    #[test]
    fn only_a_session_id_can_name_a_transcript() {
        assert!(transcript_path("../../secret").is_none());
        assert!(transcript_path("").is_none());
    }

    #[test]
    fn recent_sessions_extract_cwd_project_last_line_and_question_flag() {
        let asking = [
            r#"{"type":"user","cwd":"D:\\ObsidianMEMORY\\HAFIZ","entrypoint":"cli","message":{"content":"Diski temizle"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"İnceledim.\n\nDiskte yer açmak için silinebilecekleri listeleyeyim mi?"}]}}"#,
        ]
        .join("\n");
        let desc = describe_recent(&asking, "D--ObsidianMEMORY-HAFIZ").unwrap();
        assert_eq!(desc.title, "Diski temizle");
        assert_eq!(desc.project, "HAFIZ");
        assert_eq!(desc.cwd.as_deref(), Some(r"D:\ObsidianMEMORY\HAFIZ"));
        assert_eq!(desc.source, "terminal");
        assert_eq!(
            desc.last_line.as_deref(),
            Some("Diskte yer açmak için silinebilecekleri listeleyeyim mi?")
        );
        assert!(desc.needs_reply);

        let finished = [
            r#"{"type":"user","cwd":"D:\\proj\\quil","entrypoint":"claude-desktop","message":{"content":"Kapak görseli"}}"#,
            r#"{"type":"custom-title","customTitle":"Quil videoları ve Instagram revizyonu"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"cover image delivered: kapak_duvar.jpg, 1080×1920"}]}}"#,
        ]
        .join("\n");
        let desc = describe_recent(&finished, "D--proj-quil").unwrap();
        assert_eq!(desc.title, "Quil videoları ve Instagram revizyonu");
        assert_eq!(desc.project, "quil");
        assert_eq!(desc.source, "desktop");
        assert!(!desc.needs_reply);
        assert_eq!(
            desc.last_line.as_deref(),
            Some("cover image delivered: kapak_duvar.jpg, 1080×1920")
        );

        let meta_only = r#"{"type":"attachment","entrypoint":"cli"}"#;
        assert!(describe_recent(meta_only, "D--proj").is_none());
    }

    #[test]
    fn antigravity_transcripts_extract_user_request_and_planner_question() {
        let asking = [
            r#"{"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\nhoot için kokpit düzeni\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>"}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","content":"Hazır.\n\nKurulumu da yapayım mı?"}"#,
        ]
        .join("\n");
        let desc = describe_antigravity_transcript(&asking, "antigravity").unwrap();
        assert_eq!(desc.title, "hoot için kokpit düzeni");
        assert_eq!(desc.project, "Antigravity");
        assert_eq!(desc.source, "antigravity");
        assert_eq!(desc.last_line.as_deref(), Some("Kurulumu da yapayım mı?"));
        assert!(desc.needs_reply);

        let cli_done = [
            r#"{"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>dag fix</USER_REQUEST>"}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","content":"All audit fixes completed."}"#,
        ]
        .join("\n");
        let desc = describe_antigravity_transcript(&cli_done, "antigravity-cli").unwrap();
        assert_eq!(desc.project, "Antigravity CLI");
        assert_eq!(desc.source, "antigravity-cli");
        assert!(!desc.needs_reply);

        assert!(describe_antigravity_transcript(r#"{"type":"SYSTEM_MESSAGE","content":"sys"}"#, "antigravity").is_none());
    }

    #[test]
    fn recent_sessions_extract_valid_bridge_session_id() {
        let with_bridge = [
            r#"{"type":"bridge-session","sessionId":"00ad07e8-6874-4d32-bb6e-f1c2d24c76e1","bridgeSessionId":"cse_01HRzNRUfCupgX2vrRxgT3Vd"}"#,
            r#"{"type":"user","entrypoint":"claude-desktop","message":{"content":"Temalar masaüstü uygulamasına"}}"#,
        ]
        .join("\n");
        let desc = describe_recent(&with_bridge, "D--ObsidianMEMORY-HAFIZ").unwrap();
        assert_eq!(desc.bridge_session_id.as_deref(), Some("cse_01HRzNRUfCupgX2vrRxgT3Vd"));

        let bad_bridge = [
            r#"{"type":"bridge-session","bridgeSessionId":"../evil?x=1"}"#,
            r#"{"type":"user","entrypoint":"claude-desktop","message":{"content":"Test"}}"#,
        ]
        .join("\n");
        let desc = describe_recent(&bad_bridge, "D--ObsidianMEMORY-HAFIZ").unwrap();
        assert_eq!(desc.bridge_session_id, None);
    }
}
