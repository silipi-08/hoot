// The Claude Code relay: with no Anthropic API key saved, the chat, Flow's
// clean-up and the notes of a call are answered by the user's own Claude Code
// (`claude -p`), signed in with their own account. Coucou reads no credential
// and makes no network call of its own: Claude Code answers exactly as it does
// in a terminal.
//
// Each run is kept apart from the user's sessions: no settings file is loaded
// (so no hooks: Coucou's own would show the relay's runs as sessions), no MCP
// server, no skill, nothing saved to resume, and it runs in an empty folder of
// Coucou's, so no CLAUDE.md is picked up. It may only use the tools it is
// given: web search for the chat, and reading the one dropped file.
//
// Local change: when COUCOU_CLAUDE_CHAT_DIR names a folder, the chat runs
// there as a terminal session would: the user's settings, hooks, CLAUDE.md
// and permissions load, the session is saved, and later turns resume it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::chat::{self, ChatContext, ModelInfo};
use crate::i18n::{t, tf};
use crate::{platform, settings};

/// The models offered in the picker without a key. Claude Code takes these ids
/// as they are, and so does the API once a key is added.
const MODELS: [(&str, &str); 3] = [
    ("claude-opus-5", "Claude Opus 5"),
    ("claude-sonnet-5", "Claude Sonnet 5"),
    ("claude-haiku-4-5", "Claude Haiku 4.5"),
];

/// What one run of `claude -p` is asked.
pub struct Request<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub prompt: &'a str,
    /// Built-in tools the run may use; none at all when empty.
    pub tools: &'a [&'a str],
    /// A folder the run may read from, besides its own.
    pub read_dir: Option<&'a Path>,
    pub timeout: Duration,
    /// Run as a saved session in this folder (see chat_dir), not kept apart.
    pub home: Option<&'a Path>,
    /// The saved session to continue (only with `home`).
    pub resume: Option<&'a str>,
    /// Continue `resume` in a new session, leaving it as it was.
    pub fork: bool,
}

const CHAT_DIR_VAR: &str = "COUCOU_CLAUDE_CHAT_DIR";

/// The folder the chat runs in as a saved session, when COUCOU_CLAUDE_CHAT_DIR names one.
pub fn chat_dir() -> Option<PathBuf> {
    std::env::var_os(CHAT_DIR_VAR).map(PathBuf::from).filter(|p| p.is_dir())
}

/// The Claude Code CLI, when it is installed.
pub fn exe() -> Option<PathBuf> {
    platform::cli_candidates("claude").into_iter().next()
}

pub fn available() -> bool {
    exe().is_some()
}

/// The models offered in the picker when Claude Code answers.
pub fn models() -> Vec<ModelInfo> {
    MODELS.iter().map(|(id, label)| ModelInfo { id: (*id).into(), label: (*label).into() }).collect()
}

/// Runs `claude -p` once and returns the text of its answer, or why there is none.
pub async fn ask(request: &Request<'_>) -> Result<String, String> {
    ask_session(request).await.map(|(text, _)| text)
}

/// As `ask`, with the id of the session that answered.
pub async fn ask_session(request: &Request<'_>) -> Result<(String, Option<String>), String> {
    let exe = exe().ok_or_else(|| t("Claude Code is not installed."))?;
    let workdir = match request.home {
        Some(dir) => dir.to_path_buf(),
        None => settings::local_dir().join("relay"),
    };
    std::fs::create_dir_all(&workdir).map_err(|e| e.to_string())?;

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.args(args(request))
        .current_dir(&workdir)
        .env_remove("CLAUDECODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // An npm install is a `#!/usr/bin/env node` script: its own folder first on
    // PATH so it finds its Node, as codex_plan.rs does for Codex.
    if let Some(dir) = exe.parent() {
        let mut dirs = vec![dir.to_path_buf()];
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        if let Ok(joined) = std::env::join_paths(dirs) {
            cmd.env("PATH", joined);
        }
    }
    platform::no_console(cmd.as_std_mut());

    let mut child = cmd.spawn().map_err(|e| tf("Could not start Claude Code: {error}", &[("error", &e.to_string())]))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(request.prompt.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    let output = tokio::time::timeout(request.timeout, child.wait_with_output())
        .await
        .map_err(|_| t("Claude Code took too long to answer."))?
        .map_err(|e| e.to_string())?;
    parse(&output.stdout).map_err(|err| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        match stderr.trim() {
            "" => err,
            detail => format!("{err} ({})", detail.lines().last().unwrap_or(detail)),
        }
    })
}

fn args(request: &Request<'_>) -> Vec<OsString> {
    if request.home.is_some() {
        return home_args(request);
    }
    let mut out: Vec<OsString> = [
        "-p",
        "--output-format",
        "json",
        "--model",
        request.model,
        "--system-prompt",
        request.system,
        "--tools",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    out.push(request.tools.join(",").into());
    if !request.tools.is_empty() {
        out.push("--allowedTools".into());
        out.push(request.tools.join(",").into());
    }
    if let Some(dir) = request.read_dir {
        out.push("--add-dir".into());
        out.push(dir.as_os_str().to_owned());
    }
    for flag in ["--setting-sources", "", "--strict-mcp-config", "--no-session-persistence", "--disable-slash-commands"] {
        out.push(flag.into());
    }
    out
}

/// A saved session in the user's folder: their settings decide tools and
/// permissions, Claude Code's own prompt stays and Mochi's is added to it.
fn home_args(request: &Request<'_>) -> Vec<OsString> {
    let mut out: Vec<OsString> = ["-p", "--output-format", "json", "--model", request.model]
        .iter()
        .map(OsString::from)
        .collect();
    if !request.system.is_empty() {
        out.push("--append-system-prompt".into());
        out.push(request.system.into());
    }
    if let Some(id) = request.resume {
        out.push("--resume".into());
        out.push(id.into());
        if request.fork {
            out.push("--fork-session".into());
        }
    }
    if let Some(dir) = request.read_dir {
        out.push("--add-dir".into());
        out.push(dir.as_os_str().to_owned());
    }
    out
}

/// The answer's text and session id from `claude -p --output-format json`.
fn parse(stdout: &[u8]) -> Result<(String, Option<String>), String> {
    let json: Value = serde_json::from_slice(stdout).map_err(|_| t("Claude Code gave no answer."))?;
    let result = json.get("result").and_then(Value::as_str).unwrap_or("").trim();
    if json.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
        let why = if result.is_empty() { t("Claude Code could not answer.") } else { result.to_string() };
        return Err(why);
    }
    if result.is_empty() {
        return Err(t("No response text."));
    }
    let session = json.get("session_id").and_then(Value::as_str).map(str::to_string);
    Ok((result.to_string(), session))
}

/// One chat turn as a single prompt: the earlier plain turns, the context the
/// first question carries, then the question.
pub fn chat_prompt(history: &[Value], first: bool, context: Option<&ChatContext>, query: &str) -> String {
    let mut out = String::new();
    if !history.is_empty() {
        out.push_str("The conversation so far:\n<conversation>\n");
        for turn in history {
            let role = turn.get("role").and_then(Value::as_str).unwrap_or("user");
            let text = turn.get("content").and_then(Value::as_str).unwrap_or("");
            out.push_str(&format!("<{role}>\n{text}\n</{role}>\n"));
        }
        out.push_str("</conversation>\n\nThe user's new message:\n");
    }
    match context.filter(|_| first) {
        Some(ChatContext::File { name, path }) => {
            out.push_str(&format!("File: {name} (read it at {path})\n\n"));
        }
        Some(ChatContext::Window { app_name, title, url }) => {
            out.push_str(&chat::window_line(app_name, title, url.as_deref()));
            out.push_str("\n\n");
        }
        None => {}
    }
    out.push_str(query);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_run_loads_no_settings_and_only_the_tools_it_is_given() {
        let request = Request {
            model: "claude-x",
            system: "sys",
            prompt: "hi",
            tools: &[],
            read_dir: None,
            timeout: Duration::from_secs(1),
            home: None,
            resume: None,
            fork: false,
        };
        let a = strings(&args(&request));
        assert_eq!(&a[..8], ["-p", "--output-format", "json", "--model", "claude-x", "--system-prompt", "sys", "--tools"]);
        assert_eq!(a[8], "");
        assert!(!a.contains(&"--allowedTools".to_string()));
        assert!(!a.contains(&"--add-dir".to_string()));
        let sources = a.iter().position(|x| x == "--setting-sources").unwrap();
        assert_eq!(a[sources + 1], "");
        for flag in ["--strict-mcp-config", "--no-session-persistence", "--disable-slash-commands"] {
            assert!(a.contains(&flag.to_string()), "{flag}");
        }

        let inbox = PathBuf::from("/tmp/inbox");
        let request = Request { tools: &["WebSearch", "Read"], read_dir: Some(&inbox), ..request };
        let a = strings(&args(&request));
        assert_eq!(a[8], "WebSearch,Read");
        let allowed = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(a[allowed + 1], "WebSearch,Read");
        let dir = a.iter().position(|x| x == "--add-dir").unwrap();
        assert_eq!(a[dir + 1], "/tmp/inbox");
    }

    #[test]
    fn a_home_run_loads_the_users_settings_and_resumes_its_session() {
        let home = PathBuf::from("/vault");
        let request = Request {
            model: "claude-x",
            system: "sys",
            prompt: "hi",
            tools: &["WebSearch"],
            read_dir: None,
            timeout: Duration::from_secs(1),
            home: Some(&home),
            resume: None,
            fork: false,
        };
        let a = strings(&args(&request));
        assert_eq!(a, ["-p", "--output-format", "json", "--model", "claude-x", "--append-system-prompt", "sys"]);
        let a = strings(&args(&Request { resume: Some("abc"), ..request }));
        assert_eq!(&a[7..], ["--resume", "abc"]);
        let a = strings(&args(&Request { resume: Some("abc"), fork: true, ..request }));
        assert_eq!(&a[7..], ["--resume", "abc", "--fork-session"]);
    }

    #[test]
    fn the_answer_or_the_error_comes_from_the_result_field() {
        assert_eq!(
            parse(br#"{"type":"result","is_error":false,"result":" Hi ","session_id":"s1"}"#).unwrap(),
            ("Hi".to_string(), Some("s1".to_string()))
        );
        assert_eq!(parse(br#"{"type":"result","is_error":false,"result":" Hi "}"#).unwrap().0, "Hi");
        assert_eq!(parse(br#"{"is_error":true,"result":"Not logged in"}"#).unwrap_err(), "Not logged in");
        assert_eq!(parse(br#"{"is_error":true}"#).unwrap_err(), "Claude Code could not answer.");
        assert_eq!(parse(br#"{"is_error":false,"result":"  "}"#).unwrap_err(), "No response text.");
        assert_eq!(parse(b"[claude-code:unrecognized_model]").unwrap_err(), "Claude Code gave no answer.");
    }

    #[test]
    fn the_prompt_carries_the_history_then_the_context_then_the_question() {
        assert_eq!(chat_prompt(&[], true, None, "q"), "q");
        let history = vec![json!({"role":"user","content":"a"}), json!({"role":"assistant","content":"b"})];
        let p = chat_prompt(&history, false, None, "c");
        assert_eq!(
            p,
            "The conversation so far:\n<conversation>\n<user>\na\n</user>\n<assistant>\nb\n</assistant>\n</conversation>\n\nThe user's new message:\nc"
        );
        let file = ChatContext::File { name: "a.pdf".into(), path: "/inbox/a.pdf".into() };
        assert_eq!(chat_prompt(&[], true, Some(&file), "why?"), "File: a.pdf (read it at /inbox/a.pdf)\n\nwhy?");
        assert!(chat_prompt(&history, false, Some(&file), "why?").ends_with("message:\nwhy?"));
        let win = ChatContext::Window { app_name: "Code".into(), title: "main.rs".into(), url: None };
        assert_eq!(chat_prompt(&[], true, Some(&win), "q"), "Context — App: Code, Window: main.rs\n\nq");
    }

    #[test]
    fn the_picker_offers_the_same_models_as_the_settings() {
        let ids: Vec<String> = models().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["claude-opus-5", "claude-sonnet-5", "claude-haiku-4-5"]);
    }
}
