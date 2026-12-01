// Antigravity plan usage — background quota capture via `agy`'s documented `statusLine`.
//
// `agy` has no separate non-prompt RPC/endpoint for plan quotas outside its own
// authenticated status bar updates. Running a silent prompt would spend model
// tokens and create stray conversations. Instead, when numbers are stale and
// Hoot is not paused, we start `agy --settings <temp_settings>` briefly inside a
// hidden Windows ConPTY (zero prompts, zero tokens spent), capture the first
// `quota` (+ optional `plan_tier`) delivered to `hoot-hook --statusline-capture`,
// and terminate `agy` cleanly.

use serde_json::Value;
#[cfg(windows)]
use std::sync::atomic::{self, AtomicBool, AtomicU64};

#[cfg(windows)]
static BUSY: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
struct NotBusy;
#[cfg(windows)]
impl Drop for NotBusy {
    fn drop(&mut self) {
        BUSY.store(false, atomic::Ordering::Release);
    }
}

/// Captures Antigravity `quota` and `plan_tier` without sending any prompt.
/// Blocking: call off the main thread.
#[cfg(windows)]
pub fn read() -> Option<Value> {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use crate::{agents, log, platform, settings};

    const TOTAL_TIMEOUT: Duration = Duration::from_secs(15);
    const TIER_GRACE: Duration = Duration::from_millis(1500);
    const POLL_STEP: Duration = Duration::from_millis(150);

    struct Cleanup(PathBuf, PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(&self.1);
            let _ = std::fs::remove_file(self.1.with_extension(format!("tmp.{}", std::process::id())));
        }
    }

    if crate::integrations::PAUSED.load(atomic::Ordering::Relaxed) {
        return None;
    }
    if BUSY.swap(true, atomic::Ordering::AcqRel) {
        return None;
    }
    let _busy = NotBusy;

    let agy_exe = platform::cli_candidates("agy").into_iter().next()?;
    let hook_exe = settings::hook_exe_path();
    if !hook_exe.is_file() {
        log::line("agy plan usage: hoot-hook.exe missing");
        return None;
    }

    let dir = settings::local_dir().join("agy-poll");
    if let Err(err) = platform::ensure_private_dir(&dir) {
        log::line(format!("agy plan usage: private dir error: {err}"));
        return None;
    }

    let seq = SEQ.fetch_add(1, atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let settings_path = dir.join(format!("settings-{pid}-{seq}.json"));
    let capture_path = dir.join(format!("capture-{pid}-{seq}.json"));
    let _cleanup = Cleanup(settings_path.clone(), capture_path.clone());

    let cmd_str = agents::relay_command(agents::Shell::Cmd, "--statusline-capture");
    let settings_json = serde_json::json!({
        "statusLine": {
            "type": "command",
            "command": cmd_str,
            "enabled": true,
        }
    });
    if let Err(err) = std::fs::write(&settings_path, settings_json.to_string()) {
        log::line(format!("agy plan usage: write settings failed: {err}"));
        return None;
    }

    let settings_arg = settings_path.to_string_lossy().to_string();
    let capture_env = capture_path.to_string_lossy().to_string();
    // Run in Hoot's private dir? Wait: agy only trusts pre-trusted folders or prompts workspace trust?
    // Tested live: in an empty temp dir `agy --settings ...` starts immediately and fires statusLine within ~2.5s
    // with 0 new conversations and 0 tokens spent.
    let child = match conpty::spawn(
        &agy_exe,
        &["--settings", &settings_arg],
        Path::new(&dir),
        &[("HOOT_STATUSLINE_CAPTURE", Some(&capture_env))],
    ) {
        Ok(c) => c,
        Err(err) => {
            log::line(format!("agy plan usage: spawn failed: {err}"));
            return None;
        }
    };

    let started = Instant::now();
    let mut latest: Option<Value> = None;
    let mut first_quota_at: Option<Instant> = None;

    while started.elapsed() < TOTAL_TIMEOUT {
        if let Ok(bytes) = std::fs::read(&capture_path) {
            if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                if has_non_empty_quota(&val) {
                    if first_quota_at.is_none() {
                        first_quota_at = Some(Instant::now());
                    }
                    let has_tier = val
                        .get("plan_tier")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    latest = Some(val);
                    if has_tier {
                        break;
                    }
                }
            }
        }
        if let Some(first) = first_quota_at {
            if first.elapsed() >= TIER_GRACE {
                break;
            }
        }
        if child.has_exited() {
            break;
        }
        std::thread::sleep(POLL_STEP);
    }

    drop(child);

    if latest.is_none() {
        log::line("agy plan usage: timed out waiting for statusLine quota");
    }
    latest
}

#[cfg(not(windows))]
pub fn read() -> Option<Value> {
    None
}

/// True when `v` has a non-empty `quota` object.
pub fn has_non_empty_quota(v: &Value) -> bool {
    v.get("quota")
        .and_then(Value::as_object)
        .is_some_and(|o| !o.is_empty())
}

#[cfg(windows)]
pub(crate) mod conpty {
    use std::ffi::{c_void, OsStr};
    use std::fs::File;
    use std::io::Read;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;

    use ::windows::core::{PCWSTR, PWSTR};
    use ::windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use ::windows::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, COORD, HPCON};
    use ::windows::Win32::System::Pipes::CreatePipe;
    use ::windows::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
        TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT,
        EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
        PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTUPINFOEXW,
    };

    /// Running child process attached to a hidden Windows ConPTY. Dropping it
    /// terminates the child and tears down the pseudo console cleanly.
    pub struct ConPtyChild {
        hpc: HPCON,
        process: HANDLE,
        thread: HANDLE,
        in_write: HANDLE,
        attr_buf: Vec<usize>,
    }

    impl ConPtyChild {
        pub fn has_exited(&self) -> bool {
            unsafe { WaitForSingleObject(self.process, 0) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for ConPtyChild {
        fn drop(&mut self) {
            unsafe {
                let _ = TerminateProcess(self.process, 0);
                let _ = WaitForSingleObject(self.process, 1_000);
                ClosePseudoConsole(self.hpc);
                DeleteProcThreadAttributeList(LPPROC_THREAD_ATTRIBUTE_LIST(
                    self.attr_buf.as_mut_ptr() as *mut c_void,
                ));
                let _ = CloseHandle(self.in_write);
                let _ = CloseHandle(self.thread);
                let _ = CloseHandle(self.process);
            }
        }
    }

    /// Quotes one Windows CreateProcess argument (handles empty strings and spaces).
    pub fn quote_arg(arg: &str) -> String {
        if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
            return arg.to_string();
        }
        let mut out = String::from('"');
        let mut slashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => slashes += 1,
                '"' => {
                    out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                    out.push('"');
                    slashes = 0;
                }
                _ => {
                    out.extend(std::iter::repeat_n('\\', slashes));
                    slashes = 0;
                    out.push(ch);
                }
            }
        }
        out.extend(std::iter::repeat_n('\\', slashes * 2));
        out.push('"');
        out
    }

    fn to_wide_z(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn build_env_block(exe: &Path, overrides: &[(&str, Option<&str>)]) -> Vec<u16> {
        let mut entries: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v.to_str()?.to_string())))
            .collect();

        if let Some(dir) = exe.parent() {
            let mut dirs = vec![dir.to_path_buf()];
            if let Some(path) = std::env::var_os("PATH") {
                dirs.extend(std::env::split_paths(&path));
            }
            if let Ok(joined) = std::env::join_paths(dirs) {
                let path_str = joined.to_string_lossy().to_string();
                entries.retain(|(k, _)| !k.eq_ignore_ascii_case("PATH"));
                entries.push(("PATH".to_string(), path_str));
            }
        }

        for (key, val) in overrides {
            entries.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
            if let Some(v) = val {
                entries.push(((*key).to_string(), (*v).to_string()));
            }
        }

        entries.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));

        let mut block = Vec::new();
        for (k, v) in entries {
            block.extend(OsStr::new(&k).encode_wide());
            block.push(b'=' as u16);
            block.extend(OsStr::new(&v).encode_wide());
            block.push(0);
        }
        if block.is_empty() {
            block.push(0);
        }
        block.push(0);
        block
    }

    /// Spawns `exe` with `args` inside a hidden 120x30 ConPTY.
    pub fn spawn(
        exe: &Path,
        args: &[&str],
        cwd: &Path,
        env_overrides: &[(&str, Option<&str>)],
    ) -> Result<ConPtyChild, String> {
        unsafe {
            let mut in_read = HANDLE::default();
            let mut in_write = HANDLE::default();
            let mut out_read = HANDLE::default();
            let mut out_write = HANDLE::default();

            CreatePipe(&mut in_read, &mut in_write, None, 0)
                .map_err(|e| format!("CreatePipe(in): {e}"))?;
            if let Err(e) = CreatePipe(&mut out_read, &mut out_write, None, 0) {
                let _ = CloseHandle(in_read);
                let _ = CloseHandle(in_write);
                return Err(format!("CreatePipe(out): {e}"));
            }

            let hpc = match CreatePseudoConsole(COORD { X: 120, Y: 30 }, in_read, out_write, 0) {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(in_read);
                    let _ = CloseHandle(in_write);
                    let _ = CloseHandle(out_read);
                    let _ = CloseHandle(out_write);
                    return Err(format!("CreatePseudoConsole: {e}"));
                }
            };
            // Parent must close the child sides immediately so EOF works cleanly.
            let _ = CloseHandle(in_read);
            let _ = CloseHandle(out_write);

            let mut attr_size = 0usize;
            let _ = InitializeProcThreadAttributeList(None, 1, Some(0), &mut attr_size);
            let word_count = attr_size.div_ceil(std::mem::size_of::<usize>()).max(1);
            let mut attr_buf = vec![0usize; word_count];
            let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as *mut c_void);

            if let Err(e) = InitializeProcThreadAttributeList(Some(attr_list), 1, Some(0), &mut attr_size) {
                ClosePseudoConsole(hpc);
                let _ = CloseHandle(in_write);
                let _ = CloseHandle(out_read);
                return Err(format!("InitializeProcThreadAttributeList: {e}"));
            }

            if let Err(e) = UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(hpc.0 as *const c_void),
                std::mem::size_of::<HPCON>(),
                None,
                None,
            ) {
                DeleteProcThreadAttributeList(attr_list);
                ClosePseudoConsole(hpc);
                let _ = CloseHandle(in_write);
                let _ = CloseHandle(out_read);
                return Err(format!("UpdateProcThreadAttribute: {e}"));
            }

            let is_script = exe
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));

            let inner_cmd = std::iter::once(quote_arg(&exe.to_string_lossy()))
                .chain(args.iter().map(|a| quote_arg(a)))
                .collect::<Vec<_>>()
                .join(" ");
            let full_cmd = if is_script {
                format!("cmd.exe /C \"{inner_cmd}\"")
            } else {
                inner_cmd
            };
            let mut cmd_wide = to_wide_z(OsStr::new(&full_cmd));
            let cwd_wide = to_wide_z(cwd.as_os_str());
            let env_block = build_env_block(exe, env_overrides);

            let mut si = STARTUPINFOEXW::default();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            si.lpAttributeList = attr_list;
            let mut pi = PROCESS_INFORMATION::default();

            let created = CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(cmd_wide.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                Some(env_block.as_ptr() as *const c_void),
                PCWSTR(cwd_wide.as_ptr()),
                &si.StartupInfo,
                &mut pi,
            );
            if let Err(e) = created {
                DeleteProcThreadAttributeList(attr_list);
                ClosePseudoConsole(hpc);
                let _ = CloseHandle(in_write);
                let _ = CloseHandle(out_read);
                return Err(format!("CreateProcessW: {e}"));
            }

            // Drain ConPTY output on a background thread so the child never stalls on a full pipe.
            let mut reader = File::from_raw_handle(out_read.0);
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                }
            });

            Ok(ConPtyChild {
                hpc,
                process: pi.hProcess,
                thread: pi.hThread,
                in_write,
                attr_buf,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::has_non_empty_quota;
    use serde_json::json;

    #[test]
    fn non_empty_quota_check() {
        assert!(!has_non_empty_quota(&json!({})));
        assert!(!has_non_empty_quota(&json!({ "quota": {} })));
        assert!(!has_non_empty_quota(&json!({ "quota": "bad" })));
        assert!(has_non_empty_quota(&json!({
            "quota": { "gemini-5h": { "remaining_fraction": 0.8, "reset_in_seconds": 120 } },
            "plan_tier": "Google AI Pro"
        })));
    }
}
