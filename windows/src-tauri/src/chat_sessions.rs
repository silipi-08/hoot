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
}
