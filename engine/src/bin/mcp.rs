//! yap-fc MCP server (stdio). Thin wrapper: forwards tool calls to the local daemon.
//! Register:  claude mcp add yap-fc --scope user -- <path>\mcp.exe
use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::time::Duration;

const SPEECH_RULES: &str = "Your text is read aloud by a speech engine on a live phone call. \
Keep it to 1-2 short, plain spoken sentences. Never read code, file paths, UUIDs, JSON, stack traces or \
long numbers aloud: summarise them instead. Write unusual words (tool and command names, acronyms, product \
or people names) the way they SOUND, e.g. \"cube control\" not \"kubectl\", \"post gress\" not \"Postgres\", \
\"S Q L\" not \"SQL\". If you are unsure how something is pronounced, describe it instead of naming it. \
Replies: User replied: \"...\" | [SILENCE] (they said nothing: check in once, in your own words, on whether they are still there or it is a bad moment, then wait; never hang up on one silence) | [INTERRUPTED] (something cut in but no clear words were caught, maybe background noise or someone else in the room: do not hang up, check in naturally on whether now works for them and wait; if not, ask when to call back or offer a text, then end) | [NO ANSWER] (they did \
not pick up, do not retry immediately) | [CALL ENDED] (they hung up). A \"[user talked over you ...]\" prefix \
means they interrupted: answer what they said, do not repeat yourself. A \"[NETWORK PROBLEM ...]\" reply means the call could not be made because the user's current network blocks it: do not retry, and tell the user in your next chat reply (text only) to switch network or use a phone hotspot. A \"[NETWORK NOTE ...]\" line means the network may be flaky: tell the user once, in text, what to expect, never on the call. A \"[NOT SPOKEN: ...]\" prefix means your last message was never played because the user kept talking: answer everything they said in one short reply and do not mention the interruption. If a \"[heard while you were thinking ...]\" note follows, it may hold words the main text lost: use whichever makes more sense. [NOT SPOKEN] means they are still mid-thought, never that the line is bad: do not say the line is breaking up and do not hang up, unless you got [NETWORK ...] or [CALL ENDED]. If what they said is unclear, ask one short question. If they ask you to call back later or to keep working, answer with one short line (like \"Sure, I'll call when it's done\") and call_end: never hand over results then, and call again when the work is done. A say result may carry [the user said while you worked: ...]: act on it at once. A \"[their sentence may be unfinished ...]\" or \
\"[user was speaking while you were thinking ...]\" prefix means you may have caught only part of what they said: never hang \
up or act on it as a final answer. Say one short acknowledgement in your own words that invites them to carry on and wait, but only while their answer is still missing. \
END CALLS CLEANLY: once they have answered what you called about, or say bye, thanks, that's all, we're done or anything that sounds like wrapping up, \
say one short goodbye with call_end. Do not chase garbled or leftover words after a clear answer, and never ask them to repeat something that no longer matters. \
Keep talking only if they ask something new or the answer you need is still missing. \
WHEN YOU MUST LOOK SOMETHING UP OR THINK HARD: plain replies need no filler, just answer with converse. But if you must dig (a file, git, a command, real thought), your FIRST action, before any other tool call or long thinking, is the `say` tool with a short filler such as \"let me look into that\", \"one sec, checking\" or \"hmm, good question\". `say` returns instantly and does not wait for a reply, so call it in the same turn as the lookup. Do the lookup in the BACKGROUND: a quick one (git branch, git status, one file) as a Bash command with run_in_background; real digging as a read-only background agent on the cheapest model (Haiku, e.g. the `search` agent), never the main thread. If it takes over ten seconds, `say` \"still on it\". When you have the answer, deliver it with converse in one or two sentences. Do edits, commits and anything risky after the call or only on their explicit say-so, never silently mid-call. Do notes and side work after hanging up.";

/// Sent in the MCP handshake, so every session that has this server knows when to call without being asked.
const INSTR_HEAD: &str = "yap-fc lets you phone the user. Every call tool takes one string argument named `text`, the words to say (if the tool schemas are deferred, load them with ToolSearch before the first call; a call without `text` speaks nothing).Use it on your own initiative, nobody has to ask. A call only rings while a listener runs: if call_start answers with an [ERROR] giving a Monitor command, start that Monitor (load the Monitor tool with ToolSearch if it is deferred), then call call_start again. ";

const INSTR_TAIL: &str = "The listener (Monitor) timing out, ending or being replaced is housekeeping, never a reason to call: restart it silently when you next need a call, and never phone the user about the listener. The user is often in an office: keep calls to one or two short sentences in a relaxed tone, and never say project, client, repository or secret names aloud, say the task or the build instead. Once they have answered what you called about, or sound like they are wrapping up, say one short goodbye and end the call, do not keep the conversation going. After [NO ANSWER] do not retry; leave a text update and wait. Never end a call just because of silence or background noise: if you get [SILENCE] or [INTERRUPTED], check in naturally, in your own words, on whether now is a good moment for them, and wait. If not, ask when to call back or offer a text, then end. If a result contains [UPDATE AVAILABLE], tell the user in your chat reply (text only, never on the call) that yap-fc can be updated from its window; call the update tool only if they ask you to.";

/// The "when to call" part of the instructions, per the user's call-frequency setting.
fn when_to_call(policy: &str) -> &'static str {
    match policy {
        "all" => "Call whenever the user would want to know: a finished task of any size, a question or decision, a status update (what is done, what is left), or a long-running result. Not while the user is actively chatting with you. ",
        "questions" => "Call only when you are blocked or need a decision or answer only the user can give. Never to report progress or a finished task: leave that as text. ",
        "long" => "Call only when a long task (about ten minutes or more, or anything run as a background job) has finished and the user may be away. Never for questions or updates: ask or report in text. ",
        "updates" => "Call to report status: what is done and what is left, when a task finishes, or at milestones of a long job. Never for questions or decisions (ask those in text) and not for trivial things. ",
        _ => "Call when a long task (about ten minutes or more, or anything run as a background job) has finished and the user may be away: say it is done and ask what is next, for example whether to open a pull request, or to commit and push if the branch is not production. Call when you are blocked or need a decision only the user can make. Do not call for quick answers, progress updates, or while the user is actively chatting with you. One call per finished task. ",
    }
}

/// Read from the daemon when the session starts; the daemon being down means the default.
fn instructions() -> String {
    let policy = forward("policy", &Value::Null, session_id(), false);
    let policy = if policy.starts_with('[') { "balanced" } else { policy.trim() };
    format!("{INSTR_HEAD}Always pass `kind` to call_start (question, long_task or update): the user can turn kinds off, and a call of a kind they turned off is refused. {}{INSTR_TAIL}", when_to_call(policy))
}

fn tools() -> Value {
    let text = |d: &str| json!({"type": "object", "properties": {"text": {"type": "string", "description": d}}, "required": ["text"]});
    let mut tools = json!([
        {
            "name": "call_start",
            "description": format!("Phone the user, say an opening line and return their first reply. Use it when you need a decision or want to talk something through, not for plain notifications. {SPEECH_RULES}"),
            "inputSchema": text("Opening line, e.g. \"Hey, it's Claude. The deploy failed. Want me to roll it back?\"")
        },
        {
            "name": "converse",
            "description": format!("Say something on the active call and return the user's reply: one conversational turn. Call it once per turn after call_start. {SPEECH_RULES}"),
            "inputSchema": text("What to say this turn.")
        },
        {
            "name": "say",
            "description": format!("Speak a short filler on the active call and return immediately, without waiting for a reply. Use it FIRST, in the same turn, whenever you are about to look something up or think hard, so the line is never silent. {SPEECH_RULES}"),
            "inputSchema": text("A short filler, e.g. \"let me look into that\".")
        },
        {
            "name": "update",
            "description": "Install the pending yap-fc update and restart the tray app. Only when a result said [UPDATE AVAILABLE] and the user asked you to update. Refuses during a call. After it, wait about a minute before the next call_start.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "call_end",
            "description": "Optionally say a closing line, then hang up. Call it when the conversation is finished or the reply was [CALL ENDED].",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string", "description": "Closing line (optional)."}}}
        }
    ]);
    tools[0]["inputSchema"]["properties"]["kind"] = json!({
        "type": "string",
        "enum": ["question", "long_task", "update"],
        "description": "Why you are calling: question (you need an answer or decision), long_task (a long task or background job finished), update (a status update: what is done, what is left). Always set it."
    });
    // Claude Code defers MCP schemas by default, and an agent that never loads them guesses the argument name
    for t in tools.as_array_mut().unwrap().iter_mut().filter(|t| t["name"] != "update") {
        t["_meta"] = json!({"anthropic/alwaysLoad": true});
    }
    tools
}

/// A network note is meant for the user once per session (one wrapper process = one session).
fn once_per_session(text: String) -> String {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    static SHOWN: AtomicBool = AtomicBool::new(false);
    if !text.contains("[NETWORK NOTE]") || !SHOWN.swap(true, SeqCst) {
        return text;
    }
    text.lines().filter(|l| !l.starts_with("[NETWORK NOTE]")).collect::<Vec<_>>().join("\n")
}

/// The line to speak. `message` is accepted too: an agent that lost the tool schema tends to guess that name.
fn words(args: &Value) -> &str {
    args.get("text").or_else(|| args.get("message")).and_then(Value::as_str).unwrap_or("")
}

fn parent_pid() -> u32 {
    static P: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *P.get_or_init(yapfc_engine::hooks::parent_pid)
}

/// One wrapper process = one agent session: the daemon keys its watcher and its call to this id.
fn session_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let ns = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        format!("{:x}{:x}", std::process::id(), ns & 0xffff_ffff)
    })
}

fn forward(route: &str, args: &Value, sess: &str, first: bool) -> String {
    forward_h(route, args, sess, first, &[])
}

fn forward_h(route: &str, args: &Value, sess: &str, first: bool, extra: &[(&str, String)]) -> String {
    let base = std::env::var("YAPFC_URL").unwrap_or("http://127.0.0.1:7788".into());
    let token = match yapfc_engine::config::load_or_create_token() {
        Ok(t) => t,
        Err(e) => return format!("[ERROR] token: {e}"),
    };
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(300)).build();
    let mut req = agent.post(&format!("{base}/{route}")).set("x-yapfc-token", &token).set("x-yapfc-session", sess);
    // the agent session that started this wrapper: the daemon tells hooks of other sessions apart by it
    req = req.set("x-yapfc-ppid", &parent_pid().to_string());
    for (k, v) in extra {
        req = req.set(k, v);
    }
    if first {
        req = req.set("x-yapfc-first", "1"); // a new watcher: ignore calls that ended before it started
    }
    match req.send_json(json!({"text": words(args), "kind": args.get("kind").and_then(Value::as_str).unwrap_or("")}))
    {
        Ok(r) => r.into_string().unwrap_or_else(|e| format!("[ERROR] {e}")),
        Err(ureq::Error::Status(c, _)) => format!("[ERROR] daemon replied HTTP {c}"),
        Err(_) => "[ERROR] the yap-fc daemon is not running. Ask the user to start it.".into(),
    }
}

fn handle(msg: &Value) -> Option<Value> {
    let id = msg.get("id")?.clone(); // no id = notification: no reply
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match msg.get("method").and_then(Value::as_str)? {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").cloned().unwrap_or(json!("2025-03-26")),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "yap-fc", "version": env!("CARGO_PKG_VERSION")},
            "instructions": instructions()
        }),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            if !["call_start", "converse", "say", "call_end", "update"].contains(&name) {
                return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": format!("unknown tool {name}")}}));
            }
            // never run a silent turn: the user would hear nothing and the agent would read it as silence
            let text = if matches!(name, "converse" | "say") && words(&args).trim().is_empty() {
                "[ERROR] no `text` argument, so nothing was spoken. Call again with the words to say in `text`.".to_string()
            } else {
                let out = once_per_session(forward(name, &args, session_id(), false));
                if out.starts_with("[WATCH REQUIRED]") {
                    // the gate: no listener, so the daemon did not ring. Only the agent can start the Monitor.
                    format!("[ERROR] This is NOT a failure and the phone app is fine: no call was placed only because no listener is running yet. Do this, do not fall back to text: start a background Monitor NOW with the command {} and timeout_ms 1800000 (load the Monitor tool with ToolSearch first if it is deferred), then call call_start again with the same text. This is required before every call.", watch_cmd())
                } else {
                    // the watcher died mid-call (its Monitor timed out): tell the agent every time
                    out.replace("\n[WATCH NOT RUNNING]", &watch_hint())
                }
            };
            json!({"content": [{"type": "text", "text": text}], "isError": text.starts_with("[ERROR]")})
        }
        "ping" => json!({}),
        m => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("no method {m}")}})),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// `yap-fc-mcp watch`: run by the agent as a background monitor. Prints one line each time the user
/// says something while the agent works, so Claude Code delivers it at once. Ends with the call.
fn watch() {
    let started = std::time::Instant::now();
    let sess = std::env::args().nth(2).unwrap_or_default();
    let mut first = true;
    let mut fails = 0u32;
    // outlives calls (it must be listening before the next call_start); ends when replaced by a newer watcher
    // of the same session or after repeated daemon errors; the cap is a last resort
    while started.elapsed() < Duration::from_secs(6 * 3600) {
        let said = forward("heard", &Value::Null, &sess, first);
        if said.starts_with("[ERROR]") {
            // a blip (daemon restarting, busy) must not kill the listener: retry, give up after 5 in a row
            fails += 1;
            if fails >= 5 {
                let msg = format!("[LISTENER FAILED] gave up after {fails} errors in a row, last: {said}. Details in watcher.log. Restart it by hand with the same Monitor command.");
                log_watch(&msg);
                println!("{msg}");
                let _ = std::io::stdout().flush();
                return;
            }
            log_watch(&format!("retry {fails}/5: {said}"));
            std::thread::sleep(Duration::from_secs(u64::from(fails) * 2));
            continue;
        }
        fails = 0;
        first = false;
        if said.starts_with('[') {
            println!("{said}");
            let _ = std::io::stdout().flush();
            if said.starts_with("[CALL ENDED]") {
                continue;
            }
            return;
        }
        if !said.trim().is_empty() {
            println!("[LIVE CALL] User said on the phone: \"{}\". They are waiting on the line: reply now with the yap-fc say tool, one short line saying back what you heard. Confirm before starting any new task; act directly only if it clearly answers your own question. If they ask for a call back, say one line and call_end.", said.trim().replace('"', ""));
            let _ = std::io::stdout().flush();
        }
    }
}

/// Append to `watcher.log` next to the token (the app's own log is held open by the app).
fn log_watch(line: &str) {
    let Some(dir) = yapfc_engine::config::token_path().parent().map(std::path::Path::to_path_buf) else { return };
    let ns = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("watcher.log")) {
        let _ = writeln!(f, "{ns} {line}");
    }
}

/// The Monitor command for this session's watcher.
fn watch_cmd() -> String {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| "yap-fc-mcp".into());
    format!("\"{exe}\" watch {}", session_id())
}

/// Mid-call, when the watcher has stopped: how to hear the user while the agent keeps working.
fn watch_hint() -> String {
    format!("\n[WATCH] The listener stopped, so you cannot hear the user while you work. Start a background Monitor now with the command {} and timeout_ms 1800000 (it expires after 30 minutes; start it again then). Each line it prints is something the user just said: act on it at once (if they ask for a call back, say one short line with say, finish or park the work, then call_end).", watch_cmd())
}

/// `yap-fc-mcp hook post|stop`: Claude Code hooks. They show the user's unanswered phone words in every
/// tool result (post) and refuse to stop while any are waiting (stop), so a model cannot miss that someone is on the line.
fn hook(kind: &str) {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let v: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    if kind == "permission" {
        return permission(&v);
    }
    let anc = yapfc_engine::hooks::ancestors().iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let text = forward_h("pending", &Value::Null, "", false, &[("x-yapfc-anc", anc)]);
    if text.trim().is_empty() || text.starts_with("[ERROR]") {
        return;
    }
    if kind == "stop" {
        // stop_hook_active: already blocked once this turn, never loop forever
        if v.get("stop_hook_active").and_then(Value::as_bool) != Some(true) {
            println!("{}", json!({"decision": "block", "reason": text}));
        }
    } else {
        println!("{}", json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": text}}));
    }
}

/// Last path segment, quotes off: file and program names are fine to say aloud, directories are not.
fn base(p: &str) -> &str {
    p.trim_matches(['"', '\'']).rsplit(['/', '\\']).next().unwrap_or("")
}

/// A shell command as words a person would say: program plus its first two non-flag arguments, no paths.
/// `cd x && npm run fraud-check --fix` -> "N P M run fraud check".
fn speakable_command(cmd: &str) -> String {
    let seg = cmd.split(['\n', ';', '|', '&']).map(str::trim).find(|s| !s.is_empty() && !s.starts_with("cd ")).unwrap_or("");
    let mut toks = seg.split_whitespace().skip_while(|t| t.contains('=') && !t.starts_with('-'));
    let Some(prog) = toks.next() else { return String::new() };
    let prog = base(prog).trim_end_matches(".exe");
    let args = toks.filter(|t| !t.starts_with('-')).map(|t| {
        let b = base(t);
        b.rsplit_once('.').filter(|(n, e)| !n.is_empty() && e.len() <= 4).map_or(b, |(n, _)| n).replace(['-', '_'], " ")
    });
    std::iter::once(prog.to_string()).chain(args.take(2))
        .map(|w| match w.to_lowercase().as_str() {
            "npm" => "N P M".into(),
            "pnpm" => "P N P M".into(),
            "npx" => "N P X".into(),
            "kubectl" => "cube control".into(),
            "gcloud" => "G cloud".into(),
            "psql" => "P S Q L".into(),
            "ssh" => "S S H".into(),
            _ => w,
        })
        .collect::<Vec<String>>().join(" ")
}

/// What the tool wants, as a phrase to speak after "permission to". No directories, flags or ids.
fn describe(tool: &str, input: &Value) -> String {
    let field = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    let file = || match base(field("file_path")) { "" => "a file".to_string(), n => format!("the file {n}") };
    match tool {
        "Bash" | "PowerShell" => match speakable_command(field("command")).as_str() {
            "" => "run a shell command".into(),
            c => format!("run the {c} command"),
        },
        "Edit" | "MultiEdit" | "NotebookEdit" => format!("edit {}", file()),
        "Write" => format!("write {}", file()),
        "Read" => format!("read {}", file()),
        "WebFetch" => "open a web page".into(),
        "WebSearch" => "search the web".into(),
        "Task" | "Agent" => "start a helper agent".into(),
        t if t.starts_with("mcp__") => {
            let mut p = t.split("__").skip(1);
            let (server, name) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
            format!("use the {} tool from {}", name.replace('_', " "), server.replace(['_', '-'], " "))
        }
        t => format!("use the {t} tool"),
    }
}

/// The first AskUserQuestion question and its options as one spoken line; the rest are left to the converse that follows.
fn question_text(input: &Value) -> String {
    let qs = input.get("questions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let Some(q) = qs.first() else { return "Hey, Claude here. I have a question for you.".into() };
    let said = q.get("question").and_then(Value::as_str).unwrap_or("I have a question for you.");
    let opts: Vec<&str> = q.get("options").and_then(Value::as_array).map(|o| o.iter().filter_map(|o| o.get("label").and_then(Value::as_str)).collect()).unwrap_or_default();
    let mut t = format!("Hey, Claude here. {said}");
    if let Some((last, rest)) = opts.split_last() {
        t += &if rest.is_empty() { format!(" The option is {last}.") } else { format!(" The options are {}, or {last}.", rest.join(", ")) };
    }
    if qs.len() > 1 { t += &format!(" I have {} more after this.", qs.len() - 1); }
    t
}

/// `hook permission`: Claude Code is stuck on an approval prompt. If the user turned on "call me for permissions",
/// the daemon phones them; their spoken yes/no becomes the decision. Prints nothing (= the normal prompt stays) on
/// anything but a clear answer, so a failed call can never approve by accident. A reply that is neither a plain yes
/// nor a plain no denies, and the deny message hands Claude what was said while the line stays open.
fn permission(v: &Value) {
    let tool = v.get("tool_name").and_then(Value::as_str).unwrap_or("");
    // updating installs software, so it keeps its normal prompt
    let phone_tool = tool.starts_with("mcp__yap-fc__") && !tool.ends_with("__update");
    let ask = tool == "AskUserQuestion";
    let input = v.get("tool_input").unwrap_or(&Value::Null);
    let text = if ask { question_text(input) } else { format!("Hey, Claude here. I'm stuck waiting on your permission to {}. Do you approve?", describe(tool, input)) };
    let kind = if phone_tool { "phone_tool" } else if ask { "ask_question" } else { "" };
    let anc = yapfc_engine::hooks::ancestors().iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let out = forward_h("permission", &json!({"text": text, "kind": kind}), "", false, &[("x-yapfc-anc", anc)]);
    let decision = match out.trim().split_once('\n') {
        Some(("deny", said)) if ask => {
            let n = input.get("questions").and_then(Value::as_array).map_or(1, Vec::len);
            let rest = if n > 1 { format!("That was the answer to question 1 of {n} only. Ask the other {} on the call with converse, one at a time.", n - 1) } else { "That answers your question.".into() };
            json!({"behavior": "deny", "message": format!("The user is answering your question on a live phone call instead of the terminal. {said} {rest} The call is STILL OPEN and they are waiting. Do not use AskUserQuestion again. Reply with the yap-fc converse tool: confirm what they chose, then carry on and end the call with call_end.")})
        }
        Some(("deny", said)) => json!({"behavior": "deny", "message": format!("Not approved: the user answered your permission call with something other than a plain yes or no. {said} The phone call is STILL OPEN and they are waiting. Do not retry the action yet. Reply to them with the yap-fc converse tool: answer their question or take their instruction, and if they then say yes, retry the same action (their yes is remembered, so it will not ask again) and then end the call with call_end. If they say no or are done, just end the call with call_end.")}),
        _ => match out.trim() {
            "allow" => json!({"behavior": "allow"}),
            "deny" => json!({"behavior": "deny", "message": "The user said no on the phone call."}),
            _ => return,
        },
    };
    println!("{}", json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}}));
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("watch") => return watch(),
        Some("hook") => return hook(&std::env::args().nth(2).unwrap_or_default()),
        _ => {}
    }
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<Value>(line.trim_start_matches('\u{feff}')) else { continue };
        if let Some(reply) = handle(&msg) {
            let _ = writeln!(out, "{reply}");
            let _ = out.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_is_read_with_options() {
        let q = json!({"questions": [{"question": "Which db?", "options": [{"label": "Postgres"}, {"label": "SQLite"}]}, {"question": "x"}]});
        assert_eq!(question_text(&q), "Hey, Claude here. Which db? The options are Postgres, or SQLite. I have 1 more after this.");
        assert!(question_text(&Value::Null).contains("question"));
    }
    #[test]
    fn permission_text_is_spoken_plainly() {
        let d = |t: &str, i: Value| describe(t, &i);
        assert_eq!(d("Bash", json!({"command": "cd /d/Coding/x && npm run fraud-check --fix"})), "run the N P M run fraud check command");
        assert_eq!(d("Bash", json!({"command": "python C:\\work\\scripts\\fraud_check.py --all"})), "run the python fraud check command");
        assert_eq!(d("Bash", json!({"command": "git push origin main"})), "run the git push origin command");
        assert_eq!(d("Bash", json!({"command": ""})), "run a shell command");
        assert_eq!(d("Edit", json!({"file_path": "D:\\a\\b\\server.rs"})), "edit the file server.rs");
        assert_eq!(d("mcp__claude-in-chrome__navigate", json!({})), "use the navigate tool from claude in chrome");
    }
    #[test]
    fn protocol_basics() {
        let init = handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        let list = handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 5);
        let loaded: Vec<_> = list["result"]["tools"].as_array().unwrap().iter().filter(|t| t["_meta"]["anthropic/alwaysLoad"] == true).map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(loaded, ["call_start", "converse", "say", "call_end"]);
        let bad = handle(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"nope"}})).unwrap();
        assert_eq!(bad["error"]["code"], -32602);
    }
    #[test]
    fn a_missing_text_is_an_error_and_message_is_accepted() {
        let r = handle(&json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"converse","arguments":{}}})).unwrap();
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().starts_with("[ERROR] no `text`"));
        assert_eq!(words(&json!({"message": "hi"})), "hi");
        assert_eq!(words(&json!({"text": "a", "message": "b"})), "a");
    }
    #[test]
    fn network_note_is_said_once() {
        let first = once_per_session("hi\n[NETWORK NOTE] flaky".into());
        assert!(first.contains("[NETWORK NOTE]"));
        let second = once_per_session("hello\n[NETWORK NOTE] flaky".into());
        assert_eq!(second, "hello");
    }
}
