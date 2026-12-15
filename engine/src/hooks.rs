//! Claude Code hooks for yap-fc: `hook post` shows the user's unanswered phone words after every tool call,
//! `hook stop` refuses to stop while they wait, `hook permission` phones them for a tool approval. This file adds and removes only those entries in
//! `~/.claude/settings.json` and never touches anything else in it.

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::path::Path;

const EVENTS: [(&str, &str); 3] = [("PostToolUse", "post"), ("Stop", "stop"), ("PermissionRequest", "permission")];

fn command(exe: &str, kind: &str) -> String {
    format!("\"{}\" hook {kind}", exe.replace('\\', "/"))
}

/// One of our own entries: a yap-fc-mcp `hook post|stop` command (whatever path the exe had).
fn is_ours(cmd: &str) -> bool {
    cmd.contains("mcp") && [" hook post", " hook stop", " hook permission"].iter().any(|s| cmd.ends_with(s))
}

/// Settings without any of our entries; groups that held only ours are dropped, everything else is kept.
pub fn strip(mut v: Value) -> Value {
    let Some(hooks) = v.get_mut("hooks").and_then(Value::as_object_mut) else { return v };
    for (_, groups) in hooks.iter_mut() {
        let Some(groups) = groups.as_array_mut() else { continue };
        for g in groups.iter_mut() {
            if let Some(list) = g.get_mut("hooks").and_then(Value::as_array_mut) {
                list.retain(|h| !h["command"].as_str().is_some_and(is_ours));
            }
        }
        groups.retain(|g| g.get("hooks").and_then(Value::as_array).is_none_or(|l| !l.is_empty()));
    }
    hooks.retain(|_, g| g.as_array().is_none_or(|a| !a.is_empty()));
    if hooks.is_empty() {
        v.as_object_mut().map(|o| o.remove("hooks"));
    }
    v
}

/// Settings with exactly one entry of ours per event, pointing at `exe`.
pub fn merge(v: Value, exe: &str) -> Value {
    let mut v = strip(v);
    let Some(root) = v.as_object_mut() else { return v };
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else { return v };
    for (event, kind) in EVENTS {
        let groups = hooks.entry(event).or_insert_with(|| json!([]));
        if let Some(a) = groups.as_array_mut() {
            let mut h = json!({"type": "command", "command": command(exe, kind)});
            if kind == "permission" {
                h["timeout"] = json!(150); // dial + ring + a spoken answer outlasts the default
            }
            a.push(json!({"hooks": [h]}));
        }
    }
    v
}

fn rewrite(path: &Path, f: impl FnOnce(Value) -> Value) -> Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let cur: Value = if text.trim().is_empty() {
        json!({})
    } else {
        // a settings file we cannot parse is left alone: never overwrite the user's config
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| anyhow!("{} is not valid JSON ({e}), left untouched", path.display()))?
    };
    if !cur.is_object() {
        return Err(anyhow!("{} is not a JSON object, left untouched", path.display()));
    }
    let new = f(cur.clone());
    if new == cur {
        return Ok(());
    }
    if !text.trim().is_empty() {
        std::fs::write(path.with_extension("json.yapfc-bak"), &text)?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(&new)? + "\n")?;
    Ok(())
}

/// Adds (or repoints) our two hooks in the settings file at `path`.
pub fn install(path: &Path, exe: &str) -> Result<()> {
    rewrite(path, |v| merge(v, exe))
}

/// Removes our two hooks from the settings file at `path`.
pub fn remove(path: &Path) -> Result<()> {
    rewrite(path, strip)
}

/// The process that started this one (for the MCP wrapper that is the Claude Code session itself).
pub fn parent_pid() -> u32 {
    ancestors_of(std::process::id()).first().copied().unwrap_or(0)
}

/// Every ancestor of this process, nearest first. A hook is started by its Claude Code session, so the
/// session that owns a call is the one whose process shows up here.
pub fn ancestors() -> Vec<u32> {
    ancestors_of(std::process::id())
}

/// Every ancestor of `pid`, nearest first (empty when the process or its parent is unknown).
pub fn ancestors_of(pid: u32) -> Vec<u32> {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let mut out = Vec::new();
    let mut cur = Some(sysinfo::Pid::from_u32(pid));
    while let Some(p) = cur.and_then(|p| sys.process(p)).and_then(|p| p.parent()) {
        if out.contains(&p.as_u32()) || out.len() > 32 {
            break;
        }
        out.push(p.as_u32());
        cur = Some(p);
    }
    out
}

/// Does a hook with these ancestors belong to the session that owns the call? Fails open when either side is unknown.
pub fn is_owner(owner_pid: u32, ancestors: &str) -> bool {
    let list: Vec<u32> = ancestors.split(',').filter_map(|s| s.trim().parse().ok()).collect();
    owner_pid == 0 || list.is_empty() || list.contains(&owner_pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Users\a\yap-fc\mcp\yap-fc-mcp.exe";

    #[test]
    fn merge_keeps_other_hooks_and_is_idempotent() {
        let user = json!({"model": "x", "hooks": {"PostToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo hi"}]}], "SessionStart": [{"hooks": [{"type": "command", "command": "a"}]}]}});
        let once = merge(user.clone(), EXE);
        assert_eq!(merge(once.clone(), EXE), once);
        let post = once["hooks"]["PostToolUse"].as_array().unwrap();
        assert_eq!(post.len(), 2);
        assert_eq!(post[0]["hooks"][0]["command"], "echo hi");
        assert_eq!(once["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(once["hooks"]["SessionStart"], user["hooks"]["SessionStart"]);
        assert_eq!(once["model"], "x");
    }

    #[test]
    fn a_moved_exe_is_repointed_not_duplicated() {
        let a = merge(json!({}), EXE);
        let b = merge(a, "/opt/yap-fc/yap-fc-mcp");
        assert_eq!(b["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert!(b["hooks"]["Stop"][0]["hooks"][0]["command"].as_str().unwrap().contains("/opt/yap-fc"));
    }

    #[test]
    fn strip_removes_only_ours() {
        let user = json!({"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "echo hi"}]}]}});
        assert_eq!(strip(merge(user.clone(), EXE)), user);
        assert_eq!(strip(merge(json!({}), EXE)), json!({}));
    }

    #[test]
    fn a_broken_settings_file_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("yapfc-hooks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        std::fs::write(&f, "{ not json").unwrap();
        assert!(install(&f, EXE).is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{ not json");
        std::fs::write(&f, r#"{"a":1}"#).unwrap();
        install(&f, EXE).unwrap();
        assert!(std::fs::read_to_string(dir.join("settings.json.yapfc-bak")).is_ok());
        remove(&f).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&f).unwrap()).unwrap(), json!({"a": 1}));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sleeper() -> std::process::Child {
        let mut c = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "6", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("5");
            c
        };
        c.stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    #[test]
    fn a_child_sees_us_as_its_parent() {
        let mut child = sleeper();
        let anc = ancestors_of(child.id());
        let _ = child.kill();
        assert_eq!(anc.first(), Some(&std::process::id()), "ancestors {anc:?}");
    }

    #[test]
    fn our_own_parent_is_found() {
        let p = parent_pid();
        assert_ne!(p, 0, "parent lookup returned nothing");
        assert_ne!(p, std::process::id());
        assert_eq!(ancestors().first(), Some(&p));
    }

    #[test]
    fn ancestors_walk_up_without_loops_and_unknown_pid_is_empty() {
        let a = ancestors();
        let mut seen = a.clone();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), a.len());
        assert!(ancestors_of(u32::MAX - 1).is_empty());
    }

    #[test]
    fn only_the_owning_session_sees_the_call() {
        assert!(is_owner(100, "5,100,1"));
        assert!(!is_owner(100, "5,6,1"));
        assert!(is_owner(0, "5,6")); // no owner known
        assert!(is_owner(100, "")); // hook could not list its ancestors
    }
}
