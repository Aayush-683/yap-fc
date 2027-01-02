//! Local HTTP API (127.0.0.1) that lets an agent phone you.
//!   POST /call_start {"text": "opening line"}   -> rings, speaks, returns the reply
//!   POST /converse   {"text": "..."}            -> speaks, returns the reply
//!   POST /say        {"text": "..."}            -> speaks, returns at once (a filler while the agent works)
//!   POST /call_end   {"text": "closing line"}   -> speaks (optional) and hangs up
//!   GET  /status
//! Every request needs header `x-yapfc-token`. Replies are plain text:
//! `User replied: "..."`, `[SILENCE]`, `[NO ANSWER]`, `[CALL ENDED]`.
use crate::speech::Voice;
use crate::call::{prerender, Call, SipConfig, Speech};
use anyhow::Result;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

pub struct App {
    pub cfg: std::sync::RwLock<SipConfig>, // the tray app edits it live
    pub speech: Arc<Speech>,
    token: String,
    call: Mutex<Option<Call>>, // one phone line: one call at a time
    gen: AtomicU64,            // bumped by every request, so a pending filler knows it was overtaken
    polls: std::sync::Mutex<std::collections::HashMap<String, Poll>>, // each agent session's /heard watcher
    owner: std::sync::Mutex<String>, // the session that placed the current call: only its watcher hears it
    cur_call: AtomicU64,             // bumped by every successful dial
    timed_out: AtomicBool,           // the daemon hung up after long dead air
    pub paused: AtomicBool,    // the tray's Pause: no new calls while set
    pub quiet: AtomicBool,     // inside the user's quiet hours, set by the tray app
    pub perm_call: AtomicBool, // the "call me for permissions" setting: the PermissionRequest hook may ring
    pub meeting_hold: AtomicBool, // the "hold calls during meetings" setting: no ring while the mic is in use
    pub policy: std::sync::RwLock<String>, // how often Claude may call: balanced | all | questions | long | updates
    pub wire: std::sync::RwLock<Option<crate::codec::Wire>>, // codec of the latest call
    pub update: std::sync::RwLock<Option<String>>, // version waiting to install, set by the tray app
    pub installer: std::sync::RwLock<Option<Arc<dyn Fn() + Send + Sync>>>, // starts that install
    pub notifier: std::sync::RwLock<Option<Arc<dyn Fn(&str, &str) + Send + Sync>>>, // desktop toast (title, body), set by the tray app
    pub on_call: std::sync::RwLock<Option<Arc<dyn Fn() + Send + Sync>>>, // fired when a call is answered, set by the tray app
    fillers: [std::sync::OnceLock<Vec<Line>>; 3], // rendered in the background at start-up, instant tier first
    acked: AtomicBool,                             // the last turn got an instant ack
    last_loss: std::sync::Mutex<Option<(String, f32)>>, // (local address, % packets lost) of the last call
    owner_pid: std::sync::atomic::AtomicU32, // the agent process behind `owner`: hooks of other sessions stay quiet
    perm_anc: std::sync::Mutex<Vec<u32>>, // ancestors of the hook that left a permission call open
    perm_ask: std::sync::Mutex<Option<(String, std::time::Instant)>>, // the permission request that was denied to talk it over: what was said aloud, and when
    perm_yes: AtomicBool, // the latest reply in that conversation was a plain yes
    perm_conv: AtomicBool, // the call is a permission conversation: no listener to nag about
    pending: std::sync::Mutex<Vec<(u64, String)>>, // what the user said that the agent has not answered yet (ms, words)
}

impl App {
    /// A desktop notification, when the tray app has hooked one up.
    pub fn notify(&self, title: &str, body: &str) {
        if let Some(f) = self.notifier.read().unwrap().as_ref() {
            f(title, body);
        }
    }

    /// True while a call is up (or being set up); the updater waits for it to end.
    pub fn in_call(&self) -> bool {
        self.call.try_lock().map_or(true, |c| c.is_some())
    }

    pub fn new(cfg: SipConfig, speech: Arc<Speech>, token: String) -> Arc<Self> {
        let app = Arc::new(Self { cfg: std::sync::RwLock::new(cfg), speech, token, call: Mutex::new(None), gen: AtomicU64::new(0), polls: Default::default(), owner: Default::default(), cur_call: AtomicU64::new(0), timed_out: AtomicBool::new(false), paused: AtomicBool::new(false), quiet: AtomicBool::new(false), perm_call: AtomicBool::new(true), meeting_hold: AtomicBool::new(true), policy: std::sync::RwLock::new("balanced".into()), wire: Default::default(), update: Default::default(), installer: Default::default(), notifier: Default::default(), on_call: Default::default(), fillers: Default::default(), acked: AtomicBool::new(false), last_loss: Default::default(), pending: Default::default(), owner_pid: Default::default(), perm_anc: Default::default(), perm_ask: Default::default(), perm_yes: AtomicBool::new(false), perm_conv: AtomicBool::new(false) });
        let a = app.clone();
        std::thread::spawn(move || {
            render_fillers(&a);
        });
        app
    }

    /// Rings the user, has them repeat a few words and sentences, and returns their voice prints
    /// (they are then the primary speaker).
    pub async fn enroll(self: &Arc<Self>) -> Result<Voice, String> {
        self.gen.fetch_add(1, SeqCst);
        let slot = self.call.lock().await;
        if slot.is_some() {
            return Err("A call is in progress. Try again when it ends.".into());
        }
        let cfg = self.cfg.read().unwrap().clone();
        let mut call = Call::dial(&cfg, self.speech.clone()).await.map_err(|e| e.to_string())?;
        call.no_barge = true; // the old print, or their own repeat, must not cut a prompt off
        let got = self.learn_voice(&mut call).await;
        let _ = call.say(if got.is_ok() { "Got it, thanks. Bye!" } else { "Sorry, that didn't work. Bye!" }).await;
        call.hangup().await;
        got
    }

    async fn learn_voice(&self, call: &mut Call) -> Result<Voice, String> {
        const WORDS: [&str; 5] = ["Stop.", "Wait.", "Yes.", "No, thanks.", "Hold on."];
        const SENTENCES: [&str; 5] = [
            "Go ahead and run the tests again.",
            "Actually, wait a second, I want to change that.",
            "That looks good to me, you can send it now.",
            "Before you push anything, tell me what changed and why it was needed.",
            "I'm stepping out for a while, so call me when the whole thing is finished.",
        ];
        let err = |e: anyhow::Error| e.to_string();
        call.say("Hi, it's Claude. I'm learning your voice so I can ignore other people nearby. After each beep, repeat what you just heard.").await.map_err(err)?;
        let (mut words, mut sentences) = (Vec::new(), Vec::new());
        for (phrase, short) in WORDS.map(|p| (p, true)).into_iter().chain(SENTENCES.map(|p| (p, false))) {
            let mut heard = Vec::new();
            for line in [phrase.to_string(), format!("I didn't catch that. {phrase}")] {
                call.say(&line).await.map_err(err)?;
                call.beep().await;
                heard = call.capture(if short { 0.1 } else { 1.5 }, Duration::from_secs(if short { 6 } else { 12 })).await.map_err(err)?;
                if !heard.is_empty() {
                    break;
                }
            }
            if heard.is_empty() {
                return Err("I didn't hear you. Try again somewhere quieter.".into());
            }
            if short { &mut words } else { &mut sentences }.extend(heard);
        }
        let sp = self.speech.clone();
        tokio::task::spawn_blocking(move || {
            let stt = sp.stt.lock().unwrap();
            [words, sentences].iter().map(|a| stt.embed(a)).collect::<Option<Voice>>()
        })
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Couldn't build your voice print. Is the speaker model installed?".to_string())
    }

    /// The app's "test call": speak, hear one reply, say goodbye and hang up.
    pub async fn test_call(self: &Arc<Self>, text: &str) -> String {
        let heard = run_start(self, text).await;
        let _ = run_end(self, "Great, the test worked. Talk to you later!", false).await;
        heard
    }
}

#[derive(Default)]
struct Poll {
    generation: u64, // bumped by each /heard poll: an older watcher of the same session sees it was replaced
    last: u64,       // when (ms) the watcher last polled
    reported: u64,   // the last call whose end this session's watcher has reported
}

fn header_u32(h: &HeaderMap, k: &str) -> u32 {
    h.get(k).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0)
}

fn session(h: &HeaderMap) -> String {
    h.get("x-yapfc-session").and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

#[derive(Deserialize, Default)]
struct Req {
    #[serde(default)]
    text: String,
    #[serde(default)]
    kind: String, // call_start only: question | long_task | update (why the agent is calling)
}

/// `owner` of a call a permission hook left open: no session id yet, the first of its own Claude Code process to use it takes over.
const PERM_OWNER: &str = "*perm";

/// Does the user's call-frequency setting allow a call of this kind? An unknown or missing kind is let through:
/// the agent's instructions already carry the policy, this only stops a call it labelled as one the user turned off.
pub fn policy_allows(policy: &str, kind: &str) -> bool {
    match (policy, kind) {
        (_, "question" | "long_task" | "update") => {}
        _ => return true,
    }
    match policy {
        "all" => true,
        "questions" => kind == "question",
        "long" => kind == "long_task",
        "updates" => kind != "question",
        _ => kind != "update", // balanced: decisions and finished long tasks
    }
}

fn authed(app: &App, h: &HeaderMap) -> Result<(), (StatusCode, String)> {
    match h.get("x-yapfc-token").and_then(|v| v.to_str().ok()) {
        Some(t) if t == app.token => Ok(()),
        _ => Err((StatusCode::UNAUTHORIZED, "bad token".into())),
    }
}

type Res = Result<String, (StatusCode, String)>;

fn reply(user: Option<String>, ended: bool) -> String {
    match (user, ended) {
        (Some(t), true) => format!("User replied: \"{t}\" then the call ENDED."),
        (Some(t), false) => format!("User replied: \"{t}\""),
        (None, true) => ENDED.into(),
        (None, false) => "[SILENCE] user said nothing. Do not hang up on one silence: check in once, in your own words, then wait.".into(),
    }
}

/// Lower-case letters and spaces only, for comparing what Whisper heard with a known line.
fn norm(t: &str) -> String {
    t.chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect::<String>().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when the text is just one of our own fillers coming back through the phone.
fn is_filler_echo(said: &str) -> bool {
    let n = norm(said);
    !n.is_empty() && TIERS.iter().flat_map(|t| t.iter()).any(|l| norm(l).contains(&n) || n.contains(&norm(l)))
}

/// `steer`: the user kept talking while the agent thought, so its answer to the earlier part is stale.
/// Don't speak it: hand the agent everything the user said instead (like a queued message in a chat).
async fn turn(call: &mut Call, text: &str, steer: bool) -> String {
    if call.is_ended() {
        return ENDED.into();
    }
    let mut steered = false;
    let mut raw = String::new();
    if steer {
        let _ = call.stash_gap();
        let said = call.gap_words().await.unwrap_or_default();
        if said.split_whitespace().count() >= 2 && !is_filler_echo(&said) {
            tracing::info!("steer: the user kept talking ({said:?}), not speaking {text:?}");
            steered = true;
            raw = said;
            call.interrupted = false;
        } else if !said.is_empty() {
            call.drop_gap(); // an echo of our own filler, or one stray word
        }
    }
    if !steered {
        if let Err(e) = call.say(text).await {
            return format!("[ERROR] {e}");
        }
    }
    if call.is_ended() {
        return ENDED.into();
    }
    let cut = call.interrupted;
    let gap = std::mem::take(&mut call.spoke_in_gap);
    let heard = call.listen().await;
    call.mark_handled();
    match heard {
        Ok(u) => {
            // something cut in but no words came out: background noise or someone else, not a hang-up
            let noise = cut && u.is_none() && !call.is_ended();
            let r = if noise {
                "[INTERRUPTED] something cut in but no clear words were caught, maybe background noise or someone else in the room. Do not hang up or give up: check in naturally, in your own words, on whether now works for them, and wait for the answer.".to_string()
            } else {
                reply(u, call.is_ended())
            };
            let mut pre = String::new();
            if steered {
                pre.push_str(&format!("[NOT SPOKEN: you were going to say \"{text}\"; the user kept talking. Reply to all of it in one short line and do not mention the cut] "));
                // the whole stretch heard while thinking is transcribed in one go, the turn's text in pieces: give both
                if norm(&raw) != norm(&r.trim_start_matches("User replied: ").replace('"', "")) {
                    pre.push_str(&format!("[heard while you were thinking, may be more complete: \"{}\"] ", raw.replace('"', "")));
                }
            } else if gap {
                pre.push_str("[user was speaking while you were thinking; their words below may answer an earlier turn] ");
            }
            if call.unfinished && !noise {
                pre.push_str("[their sentence may be unfinished, they probably have more to say] ");
            }
            if cut && !noise {
                pre.push_str("[user talked over you, your last message was cut off] ");
            }
            format!("{pre}{r}")
        }
        Err(e) => format!("[ERROR] {e}"),
    }
}

/// Short lines rendered once at start-up and played from memory, so they cost no synthesis time.
/// "Instant" acknowledges a longer reply the moment it is heard; "wait" and "later" cover a slow agent.
/// Every call-ended signal tells the agent what to do, so it calls back instead of falling back to text.
const ENDED: &str = "[CALL ENDED] the line is closed. Do not keep working silently: when the work is done, call_start (kind long_task) with the result. Call call_end only if a call is still up.";

/// What the idle listener prints when the call ends: news, not a task, so it cannot prompt a pointless call.
const ENDED_NOTE: &str = "[CALL ENDED] the call is over. Informational only: do nothing unless the user asked for work on that call that is still unfinished.";

const INSTANT: [&str; 6] = ["Right, okay.", "Okay, so.", "I see.", "Ah, right.", "Yeah, okay.", "Oh, okay."];
const WAIT: [&str; 3] = ["Hang on.", "Give me a sec.", "Okay, one moment."];
const LATER: [&str; 4] = ["Still here, one sec.", "Sorry, still on it.", "Almost there.", "Bear with me."];
const TIERS: [&[&str]; 3] = [&INSTANT, &WAIT, &LATER];

type Line = (&'static str, Vec<f32>);

/// Each tier is filled as soon as it is rendered, instant first. Audio is 24 kHz with the silence
/// Kokoro pads around a line trimmed off.
fn render_fillers(app: &App) {
    for (tier, lines) in TIERS.iter().enumerate() {
        let done: Vec<Line> = lines
            .iter()
            .filter_map(|&l| {
                std::thread::sleep(Duration::from_millis(150)); // let a real call's speech take the lock first
                let (s, rate) = app.speech.tts.lock().unwrap().speak(l).ok()?;
                let s = crate::speech::resample(&s, rate, 24000);
                let loud = |x: &f32| x.abs() > 0.01;
                let (a, b) = (s.iter().position(loud)?, s.iter().rposition(loud)?);
                Some((l, s[a.saturating_sub(480)..(b + 960).min(s.len())].to_vec()))
            })
            .collect();
        let _ = app.fillers[tier].set(done);
    }
}

fn pick(lines: &[Line], tier: usize) -> &Line {
    static LAST: [AtomicUsize; 3] = [AtomicUsize::new(usize::MAX), AtomicUsize::new(usize::MAX), AtomicUsize::new(usize::MAX)];
    let mut i = rand::random::<u8>() as usize % lines.len();
    if i == LAST[tier].load(SeqCst) {
        i = (i + 1) % lines.len(); // never the same line twice in a row
    }
    LAST[tier].store(i, SeqCst);
    &lines[i]
}

/// A reply long enough (or a question) that the agent will take a moment: worth an instant "okay".
/// Short answers like "yes" or "go" get a fast reply anyway, and an ack there sounds like a bot.
fn worth_ack(out: &str) -> bool {
    if !out.starts_with("User replied") || out.contains("ENDED") {
        return false;
    }
    let said = out.splitn(2, '"').nth(1).and_then(|s| s.rsplit_once('"')).map_or("", |(s, _)| s).trim();
    // only a finished sentence: "Okay, so." over someone mid-thought sounds like a bot
    said.ends_with(['.', '?', '!']) && (said.split_whitespace().count() >= 5 || said.ends_with('?'))
}

/// Plays the instant acknowledgement (if due) and returns a note for the agent so it does not repeat it.
fn instant_ack(app: &App, call: &Call, out: &str) -> String {
    let due = worth_ack(out) && !app.acked.load(SeqCst) && std::env::var("YAPFC_FILLER").as_deref() != Ok("0");
    let lines = app.fillers[0].get().filter(|l| due && !l.is_empty());
    app.acked.store(lines.is_some(), SeqCst); // never twice in a row
    let Some(lines) = lines else { return String::new() };
    let (text, audio) = pick(lines, 0);
    call.play_cached(audio);
    tracing::info!("instant ack {text:?}: {:.1}s of audio queued", audio.len() as f32 / 24_000.0);
    format!("\n[you already said \"{text}\" aloud while the user finished: do not open with okay, got it, right or one sec]")
}

/// Told to the user once per session (the MCP wrapper keeps the count): what to expect on this network.
fn net_note(app: &App, call: &Call) -> String {
    let said = "In your next chat reply (text only, never on the call) tell the user this once, in one short line.";
    if call.udp_fallback {
        return format!("\n[NETWORK NOTE] This network blocks secure call setup, so this call runs on plain UDP, which public or guest Wi-Fi often drops: the audio may cut out or the call may fail. {said}");
    }
    match app.last_loss.lock().unwrap().as_ref() {
        Some((ip, loss)) if *ip == call.local_ip && *loss > 5.0 => {
            format!("\n[NETWORK NOTE] The last call on this network lost {loss:.0}% of its audio packets, so this one may sound laggy or cut out. {said}")
        }
        _ => String::new(),
    }
}

fn record_loss(app: &App, ip: String, loss: Option<f32>) {
    if let Some(l) = loss {
        tracing::info!("call ended, {l:.1}% of audio packets lost");
        *app.last_loss.lock().unwrap() = Some((ip, l));
    }
}

/// While the agent thinks the line is never silent: "hang on" after 2.5 s (a quick answer takes
/// 1.2-2.3 s, and a filler plays from memory so it cannot block it), "still here" 5 s later. Skipped when another request
/// arrives first (the real answer). `YAPFC_FILLER=0` turns it off.
fn arm_filler(app: Arc<App>) {
    if std::env::var("YAPFC_FILLER").as_deref() == Ok("0") {
        return;
    }
    let g = app.gen.load(SeqCst);
    tokio::spawn(async move {
        for (tier, wait) in [(1usize, 2500u64), (2, 5000)] {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            if app.gen.load(SeqCst) != g {
                return;
            }
            // never over the user: if they are talking, wait for a gap (up to ~12 s) before the filler
            for _ in 0..30 {
                let slot = app.call.lock().await;
                if app.gen.load(SeqCst) != g {
                    return;
                }
                let Some(call) = slot.as_ref() else { return };
                if call.is_ended() {
                    return;
                }
                if !call.user_talking() {
                    if let Some(lines) = app.fillers[tier].get().filter(|l| !l.is_empty()) {
                        call.play_cached(&pick(lines, tier).1);
                    }
                    break;
                }
                drop(slot);
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
    });
}

async fn run_start(app: &Arc<App>, text: &str) -> String {
    app.perm_conv.store(false, SeqCst);
    app.gen.fetch_add(1, SeqCst);
    app.pending.lock().unwrap().clear();
    let mut slot = app.call.lock().await;
    if let Some(old) = slot.take() {
        old.hangup().await;
    }
    let cfg = app.cfg.read().unwrap().clone();
    // render the opening line while the phone rings, so it plays the moment they pick up
    let pre = tokio::spawn(prerender(app.speech.clone(), text.to_string()));
    let mut call = match Call::dial(&cfg, app.speech.clone()).await {
        Ok(c) => c,
        Err(e) => {
            let m = e.to_string();
            if m.starts_with("no answer") || m.starts_with("call rejected") {
                let said: String = text.chars().take(160).collect();
                app.notify("Missed call from Claude", &said);
            }
            return match m.strip_prefix("network: ") {
                Some(why) => format!("[NETWORK PROBLEM] The call could not be made: {why}. Do not retry on this network. In your next chat reply (text only) tell the user their current network is blocking calls and to switch network (or use a phone hotspot) and then ask you to call again."),
                None => format!("[NO ANSWER] {m}. Do not retry immediately."),
            };
        }
    };
    *app.wire.write().unwrap() = Some(call.wire);
    app.cur_call.fetch_add(1, SeqCst);
    if let Some(f) = app.on_call.read().unwrap().as_ref() {
        f();
    }
    app.timed_out.store(false, SeqCst);
    if let Ok(Some(r)) = pre.await {
        call.set_pre(text, r);
    }
    let mut out = turn(&mut call, text, false).await;
    if call.is_ended() {
        let ip = call.local_ip.clone();
        record_loss(app, ip, call.hangup().await);
    } else {
        let note = instant_ack(app, &call, &out);
        out.push_str(&note);
        out.push_str(&net_note(app, &call));
        *slot = Some(call);
        arm_filler(app.clone());
        arm_deadair(app.clone());
    }
    out
}

/// Dead air: the agent went quiet on a live call (heads-down in a tool). At 30 s the line gets a
/// "still here"; at 90 s the daemon says goodbye and hangs up itself, so nobody sits in silence.
/// Any request (say, converse, call_end) bumps `gen` and cancels it.
fn arm_deadair(app: Arc<App>) {
    if std::env::var("YAPFC_FILLER").as_deref() == Ok("0") {
        return;
    }
    let g = app.gen.load(SeqCst);
    tokio::spawn(async move {
        for round in 1..=3u32 {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let mut slot = app.call.lock().await;
            if app.gen.load(SeqCst) != g {
                return;
            }
            let Some(call) = slot.as_ref().filter(|c| !c.is_ended()) else { return };
            if call.user_talking() {
                continue;
            }
            if round == 3 {
                let mut call = slot.take().unwrap();
                let _ = call.say("This may take some time, I'll call back.").await;
                app.timed_out.store(true, SeqCst);
                let ip = call.local_ip.clone();
                record_loss(&app, ip, call.hangup().await);
                return;
            }
            if round % 2 == 1 {
                if let Some(lines) = app.fillers[2].get().filter(|l| !l.is_empty()) {
                    call.play_cached(&pick(lines, 2).1);
                }
            }
        }
    });
}

/// The reply when a tool needs a call and none is up.
fn no_call(app: &App, plain: &str) -> String {
    if app.timed_out.load(SeqCst) {
        "[CALL ENDED] the daemon hung up after about 90 seconds of dead air from you. Finish the work, then call_start again if the user still needs you.".into()
    } else {
        plain.into()
    }
}

/// Appended to call results (never mid-call) so Claude tells the user in chat, not on the phone.
fn update_note(app: &App) -> String {
    match app.update.read().unwrap().as_deref() {
        Some(v) => format!("\n[UPDATE AVAILABLE] yap-fc {v} is ready. In your next chat reply (text only, never say it on the call) tell the user they can update from the yap-fc window. Call the `update` tool only if they ask you to."),
        None => String::new(),
    }
}

async fn update(State(app): State<Arc<App>>, h: HeaderMap) -> Res {
    authed(&app, &h)?;
    let Some(v) = app.update.read().unwrap().clone() else { return Ok("[NO UPDATE] yap-fc is already up to date.".into()) };
    if app.in_call() {
        return Ok("[BUSY] a call is active. Ask again after call_end.".into());
    }
    let go = app.installer.read().unwrap().clone();
    match go {
        Some(go) => {
            go();
            Ok(format!("[UPDATING] installing yap-fc {v}. The tray app restarts, so wait about a minute before the next call_start."))
        }
        None => Ok("[ERROR] the updater isn't ready yet, try again in a minute.".into()),
    }
}

async fn call_start(State(app): State<Arc<App>>, h: HeaderMap, Json(r): Json<Req>) -> Res {
    authed(&app, &h)?;
    if app.paused.load(SeqCst) {
        return Ok("[PAUSED] the user paused calls from the tray. Do not retry; leave a text update and wait.".into());
    }
    if app.quiet.load(SeqCst) {
        return Ok("[PAUSED] it is the user's quiet hours. Do not retry; leave a text update and wait.".into());
    }
    let policy = app.policy.read().unwrap().clone();
    if !policy_allows(&policy, &r.kind) {
        return Ok(format!("[SKIPPED] the user's call setting ({policy}) does not allow a {} call. Do not ring: leave it as text in chat.", r.kind));
    }
    // not during our own call: a softphone on this computer holds the mic then
    if app.meeting_hold.load(SeqCst) && !app.in_call() && crate::mic::in_use() {
        return Ok("[IN A MEETING] the user's microphone is in use, so they are probably on a meeting or another call. Do not ring: leave your update as text in chat, or try call_start again later.".into());
    }
    let sess = session(&h);
    // one phone line: while another session is on a call, this one waits (checked first, so it never sets up a listener for nothing)
    {
        let slot = app.call.lock().await;
        if slot.as_ref().is_some_and(|c| !c.is_ended()) && *app.owner.lock().unwrap() != sess {
            return Ok("[BUSY] the user is on a call with another agent session right now, and there is one phone line. Do not ring: leave your update as text in chat, or try call_start again later once that call has ended.".into());
        }
    }
    // the gate: no call rings unless this session's watcher is polling, so the user is always heard
    if poll_age(&app, &sess) > 10_000 {
        return Ok("[WATCH REQUIRED]".into());
    }
    tracing::info!("call_start by session {sess} (agent pid {}): {:?}", header_u32(&h, "x-yapfc-ppid"), r.text);
    *app.owner.lock().unwrap() = sess.clone();
    app.owner_pid.store(header_u32(&h, "x-yapfc-ppid"), SeqCst);
    let out = run_start(&app, &r.text).await;
    // an old wrapper sends no pid: hooks of every session would then see this call. Say so instead of failing quietly.
    let ppid_note = if header_u32(&h, "x-yapfc-ppid") == 0 {
        tracing::warn!("call_start by session {sess} carried no agent pid: its yap-fc-mcp is an old build");
        "\n[NOTE] This session's yap-fc-mcp did not report its process id (an old build, or no parent found), so other sessions' hooks may see this call. In your next chat reply (text only) tell the user to restart this Claude Code session after updating yap-fc."
    } else {
        ""
    };
    Ok(format!("{out}{ppid_note}{}", update_note(&app)))
}

/// Another session's call is up: converse, say and call_end are not this session's to use (checked before
/// `gen` is bumped, so a stray request cannot cancel the owner's filler or dead-air timer).
fn foreign(app: &App, h: &HeaderMap) -> Option<String> {
    let sess = session(h);
    let mut owner = app.owner.lock().unwrap();
    if *owner == sess || !app.in_call() {
        return None;
    }
    // a permission call left open: the Claude Code session whose hook rang the user takes it over
    let ppid = header_u32(h, "x-yapfc-ppid");
    if *owner == PERM_OWNER && ppid != 0 && app.perm_anc.lock().unwrap().contains(&ppid) {
        *owner = sess;
        app.owner_pid.store(ppid, SeqCst);
        return None;
    }
    Some("[BUSY] the user is on a call that belongs to another agent session. Do not use converse, say or call_end on it; leave your update as text in chat.".into())
}

async fn converse(State(app): State<Arc<App>>, h: HeaderMap, Json(r): Json<Req>) -> Res {
    authed(&app, &h)?;
    let sess = session(&h);
    if let Some(busy) = foreign(&app, &h) {
        return Ok(busy);
    }
    app.gen.fetch_add(1, SeqCst);
    let missed = take_pending(&app); // converse answers them, but the agent has not seen them yet
    let mut slot = app.call.lock().await;
    let Some(call) = slot.as_mut() else { return Ok(no_call(&app, "[NO ACTIVE CALL] call call_start first")) };
    let mut out = format!("{missed}{}", turn(call, &r.text, true).await);
    if app.perm_ask.lock().unwrap().is_some() {
        app.perm_yes.store(verdict(&out) == Verdict::Yes, SeqCst);
    }
    if call.is_ended() {
        app.notify("Call ended", "The line closed mid-call. If Claude was still working, it will call back.");
        let ended = slot.take().unwrap();
        let ip = ended.local_ip.clone();
        record_loss(&app, ip, ended.hangup().await);
    } else {
        let note = instant_ack(&app, call, &out);
        out.push_str(&note);
        out.push_str(watch_note(&app, &sess));
        arm_filler(app.clone());
        arm_deadair(app.clone());
    }
    Ok(out)
}

/// Speak without listening: returns as soon as the line is played, so the agent can keep working.
async fn say_only(State(app): State<Arc<App>>, h: HeaderMap, Json(r): Json<Req>) -> Res {
    authed(&app, &h)?;
    let sess = session(&h);
    if let Some(busy) = foreign(&app, &h) {
        return Ok(busy);
    }
    app.gen.fetch_add(1, SeqCst);
    let mut slot = app.call.lock().await;
    let Some(call) = slot.as_mut() else { return Ok(no_call(&app, "[NO ACTIVE CALL]")) };
    if call.is_ended() {
        app.notify("Call ended", "The line closed mid-call. If Claude was still working, it will call back.");
        slot.take().unwrap().hangup().await;
        return Ok(ENDED.into());
    }
    // what the user said while the agent was working: nobody else would hand it over until the next converse.
    // Check before speaking: a stale "still on it" over their words is worse than saying nothing.
    let heard = |said: String, call: &mut Call| {
        if said.split_whitespace().count() >= 2 && !is_filler_echo(&said) {
            tracing::info!("say: the user spoke while the agent worked ({said:?})");
            call.drop_gap(); // reported here, so the next converse must not repeat it
            park(&app, &said);
            Some(said.replace('"', ""))
        } else {
            if !said.is_empty() {
                call.drop_gap();
            }
            None
        }
    };
    let _ = call.stash_gap();
    let said = call.gap_words().await.unwrap_or_default();
    if let Some(said) = heard(said, call) {
        arm_filler(app.clone());
        arm_deadair(app.clone());
        return Ok(format!("[NOT SPOKEN: you were going to say \"{}\"; the user spoke meanwhile] [the user said while you worked: \"{said}\"] They are waiting on the line: say back what you heard in one short line with say, and confirm before starting any new task; act directly only if it clearly answers your own question. If they ask for a call back, say one line and call_end.", r.text));
    }
    if let Err(e) = call.say(&r.text).await {
        return Ok(format!("[ERROR] {e}"));
    }
    let missed = take_pending(&app); // the line is spoken, but the agent has not seen these words yet
    call.mark_handled(); // the watcher starts fresh after our own line
    // they may also have cut in during the line itself
    let said = call.gap_words().await.unwrap_or_default();
    let mut out = format!("{missed}[SPOKEN] keep working, then use converse with the answer.{}", watch_note(&app, &sess));
    if let Some(said) = heard(said, call) {
        out.push_str(&format!(" [the user said while you worked: \"{said}\"] They are waiting on the line: say back what you heard in one short line with say, and confirm before starting any new task; act directly only if it clearly answers your own question. If they ask for a call back, say one line and call_end."));
    }
    arm_deadair(app.clone());
    Ok(out)
}

/// Takes the parked words as a tag for the agent's tool result (empty when none): the watcher's line can reach the agent late.
fn take_pending(app: &App) -> String {
    let p = std::mem::take(&mut *app.pending.lock().unwrap());
    if p.is_empty() { return String::new() }
    let w: Vec<String> = p.into_iter().map(|(_, w)| w).collect();
    format!("[the user said while you worked: \"{}\"] ", w.join("; "))
}

/// Remember something the user said until the agent answers (say/converse/call_end), so a hook can keep showing it.
fn park(app: &App, said: &str) {
    app.pending.lock().unwrap().push((now_ms(), said.to_string()));
}

/// The hooks' view: unanswered words with their age, or empty. Hooks run in every agent session, so it names the rule.
fn pending_text(app: &App) -> String {
    pending_msg(&app.pending.lock().unwrap(), now_ms())
}

fn pending_msg(p: &[(u64, String)], now: u64) -> String {
    if p.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = p.iter().map(|(t, w)| format!("\"{w}\" ({}s ago)", now.saturating_sub(*t) / 1000)).collect();
    format!("[LIVE CALL] The user is on a phone call and said, unanswered: {}. They are waiting on the line. Answer now with the yap-fc say tool, one short line saying back what you heard; confirm before starting any new task, act directly only if it answers your own question.", lines.join("; "))
}

async fn pending(State(app): State<Arc<App>>, h: HeaderMap) -> Res {
    authed(&app, &h)?;
    let anc = h.get("x-yapfc-anc").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !crate::hooks::is_owner(app.owner_pid.load(SeqCst), anc) {
        return Ok(String::new()); // another agent session's hook: this call is not theirs
    }
    // the line is gone (they hung up, or it timed out): nobody is waiting, so a stale hook line must not nag every turn
    // listen here too: without a running Monitor nothing else transcribes the user while the agent works
    let (live, audio) = match app.call.try_lock() {
        Ok(mut slot) => match slot.as_mut().filter(|c| !c.is_ended()) {
            Some(call) => (true, call.watch()),
            None => (false, None),
        },
        Err(_) => (true, None), // a turn holds the line: it will hand over what they said itself
    };
    if !live {
        app.pending.lock().unwrap().clear();
        return Ok(String::new());
    }
    if let Some(audio) = audio {
        let sp = app.speech.clone();
        let said = tokio::task::spawn_blocking(move || sp.stt.lock().unwrap().transcribe(&audio)).await.unwrap_or_default();
        let said = said.trim().to_string();
        if said.split_whitespace().count() >= 2 && !is_filler_echo(&said) {
            tracing::info!("hook: the user said {said:?} while the agent worked");
            park(&app, &said);
        }
    }
    Ok(pending_text(&app))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// How long ago (ms) this session's watcher last polled.
fn poll_age(app: &App, sess: &str) -> u64 {
    now_ms().saturating_sub(app.polls.lock().unwrap().get(sess).map_or(0, |p| p.last))
}

/// A marker the MCP wrapper turns into "start the watcher": this session's watcher has not polled for a while.
fn watch_note(app: &App, sess: &str) -> &'static str {
    if poll_age(app, sess) > 40_000 && !app.perm_conv.load(SeqCst) { "\n[WATCH NOT RUNNING]" } else { "" }
}

/// Long-poll for a session's `watch` helper: returns what the user says (once they pause) while the agent works.
/// Empty after 25 s of nothing. It idles while there is no call (the watcher must be up before call_start),
/// reports `[CALL ENDED]` once per call, and stops only when replaced by a newer watcher of the same session.
async fn heard(State(app): State<Arc<App>>, h: HeaderMap) -> Res {
    authed(&app, &h)?;
    let sess = session(&h);
    let me = {
        let mut m = app.polls.lock().unwrap();
        let p = m.entry(sess.clone()).or_default();
        p.generation += 1;
        if h.contains_key("x-yapfc-first") {
            p.reported = app.cur_call.load(SeqCst); // a call that ended before this watcher started is not news
        }
        p.generation
    };
    let t0 = std::time::Instant::now();
    while t0.elapsed() < Duration::from_secs(25) {
        {
            let mut m = app.polls.lock().unwrap();
            let p = m.entry(sess.clone()).or_default();
            p.last = now_ms();
            if p.generation != me {
                return Ok("[WATCH REPLACED] another watcher is running, this one stops.".into());
            }
        }
        if *app.owner.lock().unwrap() == sess {
            // converse holds the lock for a whole turn: never wait on it, or the heartbeat above goes stale
            // and the agent is wrongly told the listener stopped
            let Ok(mut slot) = app.call.try_lock() else {
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            };
            match slot.as_mut().filter(|c| !c.is_ended()) {
                Some(call) => {
                    let audio = call.watch();
                    drop(slot); // transcribe without the call lock: a slow transcription must never delay a spoken line
                    if let Some(audio) = audio {
                        let sp = app.speech.clone();
                        let said = tokio::task::spawn_blocking(move || sp.stt.lock().unwrap().transcribe(&audio)).await.unwrap_or_default();
                        let said = said.trim().to_string();
                        if said.split_whitespace().count() >= 2 && !is_filler_echo(&said) {
                            tracing::info!("watch: the user said {said:?} while the agent worked");
                            park(&app, &said);
                            return Ok(said);
                        }
                    }
                }
                None => {
                    let cur = app.cur_call.load(SeqCst);
                    let mut m = app.polls.lock().unwrap();
                    let p = m.entry(sess.clone()).or_default();
                    if cur > p.reported {
                        p.reported = cur;
                        return Ok(ENDED_NOTE.into());
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(String::new())
}

/// Speaks the closing line and hangs up. If the user talks over the goodbye they are not done: the call stays
/// up and what they said goes back to the agent (second value true). `agent` is false for the app's own test call.
async fn run_end(app: &App, text: &str, agent: bool) -> (String, bool) {
    app.perm_conv.store(false, SeqCst);
    app.gen.fetch_add(1, SeqCst);
    app.pending.lock().unwrap().clear();
    let mut slot = app.call.lock().await;
    let Some(mut call) = slot.take() else { return ("[NO ACTIVE CALL]".into(), false) };
    // words from just before the hangup that the watcher has not transcribed yet
    let mut last = String::new();
    if agent {
        let _ = call.stash_gap();
        let said = call.gap_words().await.unwrap_or_default();
        if said.split_whitespace().count() >= 2 && !is_filler_echo(&said) {
            call.drop_gap();
            last = format!("[the user said while you worked: \"{}\"] ", said.replace('"', ""));
        }
    }
    if !text.is_empty() && !call.is_ended() {
        let _ = call.say(text).await;
        if agent && call.interrupted && !call.is_ended() {
            let heard = call.listen().await;
            call.mark_handled();
            let said = match heard {
                Ok(Some(u)) => format!("User replied: \"{}\"", u.replace('"', "")),
                Ok(None) => "No clear words were caught, maybe background noise: check in naturally on whether they need anything.".into(),
                Err(e) => format!("[ERROR] {e}"),
            };
            let kept = !call.is_ended();
            if kept {
                *slot = Some(call);
                return (format!("{last}[CALL NOT ENDED] the user talked over your goodbye, so the line is still open. {said} Reply to them with say or converse; call_end again only once they are done."), true);
            }
            record_loss(app, call.local_ip.clone(), call.hangup().await);
            return (format!("{last}{ENDED}"), false);
        }
    }
    let ip = call.local_ip.clone();
    record_loss(app, ip, call.hangup().await);
    (format!("{last}call ended"), false)
}

async fn call_end(State(app): State<Arc<App>>, h: HeaderMap, Json(r): Json<Req>) -> Res {
    authed(&app, &h)?;
    if let Some(busy) = foreign(&app, &h) {
        return Ok(busy);
    }
    let missed = take_pending(&app); // hanging up must not swallow words the agent has not seen
    let (mut out, kept) = run_end(&app, &r.text, true).await;
    if kept {
        out.push_str(watch_note(&app, &session(&h)));
        arm_filler(app.clone());
        arm_deadair(app.clone());
    }
    Ok(format!("{missed}{out}{}", update_note(&app)))
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Verdict {
    Yes,
    No,    // a short, plain refusal
    Other, // anything else: a question, a condition, mumbling, a long answer
}

/// Only a short, plain yes approves; a refusal word or a question word anywhere rules that out.
fn verdict(said: &str) -> Verdict {
    let Some(said) = said.strip_prefix("User replied:") else { return Verdict::Other };
    let n = norm(said);
    let w: Vec<&str> = n.split(' ').collect();
    const NO: [&str; 11] = ["no", "nope", "nah", "not", "deny", "denied", "dont", "reject", "stop", "cancel", "negative"];
    const ASK: [&str; 13] = ["what", "whats", "why", "which", "how", "explain", "describe", "repeat", "huh", "pardon", "sorry", "wait", "hold"];
    const YES: [&str; 11] = ["yes", "yeah", "yep", "yup", "yea", "approve", "approved", "allow", "sure", "okay", "ok"];
    if w.iter().any(|x| NO.contains(x)) {
        if w.len() <= 3 { Verdict::No } else { Verdict::Other }
    } else if w.iter().any(|x| ASK.contains(x)) || n.contains("tell me") || n.contains("say that again") {
        Verdict::Other
    } else if w.len() <= 6 && (w.iter().any(|x| YES.contains(x)) || n.contains("go ahead") || n.contains("do it")) {
        Verdict::Yes
    } else {
        Verdict::Other
    }
}

/// Is the live call this hook's own Claude Code session's? (it took it over with converse, or placed it with call_start)
fn owned_call(app: &App, anc: &[u32]) -> bool {
    let pid = app.owner_pid.load(SeqCst);
    pid != 0 && anc.contains(&pid)
}

/// The PermissionRequest hook's call: asks the user about a tool approval and returns `allow`, `deny`, `ask`
/// ("ask" = leave it to the normal terminal prompt: setting off, paused, quiet hours, mic in use, busy line, no answer) or
/// `deny\n<what they said>`: they answered with something other than a plain yes/no, so the line stays open and
/// the agent talks to them with converse (or hangs up with call_end).
async fn permission(State(app): State<Arc<App>>, h: HeaderMap, Json(r): Json<Req>) -> Res {
    authed(&app, &h)?;
    if !app.perm_call.load(SeqCst) || app.paused.load(SeqCst) || app.quiet.load(SeqCst) {
        return Ok("ask".into());
    }
    // the phone tools themselves (converse, say, call_end): approving them in the terminal would stall the call
    if r.kind == "phone_tool" {
        return Ok("allow".into());
    }
    let anc: Vec<u32> = h.get("x-yapfc-anc").and_then(|v| v.to_str().ok()).unwrap_or("").split(',').filter_map(|s| s.trim().parse().ok()).collect();
    let reuse = app.in_call(); // the agent already has the user on the line: ask over it instead of dialling
    if reuse && !owned_call(&app, &anc) {
        return Ok("ask".into());
    }
    if app.meeting_hold.load(SeqCst) && !reuse && crate::mic::in_use() {
        return Ok("ask".into());
    }
    let said = if reuse {
        // they already said a plain yes while talking this very request over: no second ask
        let asked = app.perm_ask.lock().unwrap().take();
        if app.perm_yes.swap(false, SeqCst) && asked.is_some_and(|(t, at)| t == r.text && at.elapsed() < Duration::from_secs(300)) {
            return Ok("allow".into());
        }
        app.gen.fetch_add(1, SeqCst);
        let mut slot = app.call.lock().await;
        let Some(call) = slot.as_mut().filter(|c| !c.is_ended()) else { return Ok("ask".into()) };
        turn(call, &r.text, false).await
    } else {
        *app.perm_ask.lock().unwrap() = None;
        run_start(&app, &r.text).await
    };
    tracing::info!("permission: heard {said:?}");
    // a question has no yes/no verdict: whatever they say is the answer, so it always keeps the line open
    let v = if r.kind == "ask_question" { Verdict::Other } else { verdict(&said) };
    let (out, bye) = match v {
        Verdict::Yes => ("allow", "Great, approved."),
        Verdict::No => ("deny", "Okay, I'll deny it."),
        Verdict::Other if !said.starts_with("User replied:") => ("ask", "No worries, it's waiting on your screen."),
        Verdict::Other => {
            *app.owner.lock().unwrap() = PERM_OWNER.into();
            *app.perm_anc.lock().unwrap() = anc;
            *app.perm_ask.lock().unwrap() = Some((r.text.clone(), std::time::Instant::now()));
            app.perm_yes.store(false, SeqCst);
            app.perm_conv.store(true, SeqCst);
            app.owner_pid.store(0, SeqCst);
            if reuse {
                arm_filler(app.clone());
                arm_deadair(app.clone());
            }
            return Ok(format!("deny\n{said}"));
        }
    };
    if reuse {
        if let Some(call) = app.call.lock().await.as_mut().filter(|c| !c.is_ended()) {
            let _ = call.say(bye).await;
        }
        arm_filler(app.clone());
        arm_deadair(app.clone());
    } else {
        run_end(&app, &format!("{bye} Bye!"), false).await;
    }
    Ok(out.into())
}

/// The MCP wrapper reads this at start-up to word its instructions.
async fn policy(State(app): State<Arc<App>>, h: HeaderMap) -> Res {
    authed(&app, &h)?;
    Ok(app.policy.read().unwrap().clone())
}

async fn status(State(app): State<Arc<App>>, h: HeaderMap) -> Res {
    authed(&app, &h)?;
    let slot = app.call.lock().await;
    Ok(if slot.is_some() { "call active".into() } else { "idle".into() })
}

pub async fn serve(app: Arc<App>, port: &str) -> Result<()> {
    let router = Router::new()
        .route("/call_start", post(call_start))
        .route("/converse", post(converse))
        .route("/say", post(say_only))
        .route("/heard", post(heard))
        .route("/pending", post(pending))
        .route("/policy", post(policy))
        .route("/permission", post(permission))
        .route("/call_end", post(call_end))
        .route("/update", post(update))
        .route("/status", get(status))
        .with_state(app);
    let l = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    tracing::info!("yap-fc daemon on 127.0.0.1:{port}");
    axum::serve(l, router).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{pending_msg, policy_allows, verdict, Verdict::*};

    #[test]
    fn verdict_fails_safe() {
        let say = |t: &str| verdict(&format!("User replied: \"{t}\""));
        assert_eq!(say("Yes."), Yes);
        assert_eq!(say("yeah go ahead"), Yes);
        assert_eq!(say("No, don't"), No);
        assert_eq!(say("what is this command"), Other);
        assert_eq!(say("okay what is it exactly"), Other);
        assert_eq!(say("yes what is it, no wait"), Other);
        assert_eq!(say("no run the other one instead"), Other);
        assert_eq!(say("hmm let me think about it for a bit sure"), Other);
        assert_eq!(say("mm"), Other);
        assert_eq!(say("I am not sure"), Other);
        assert_eq!(say("not sure"), No);
        assert_eq!(verdict("[SILENCE] user said nothing"), Other);
    }
    #[test]
    fn call_policy_filters_by_kind() {
        assert!(policy_allows("balanced", "question") && policy_allows("balanced", "long_task") && !policy_allows("balanced", "update"));
        assert!(policy_allows("all", "update"));
        assert!(policy_allows("questions", "question") && !policy_allows("questions", "update") && !policy_allows("questions", "long_task"));
        assert!(policy_allows("long", "long_task") && !policy_allows("long", "question"));
        assert!(policy_allows("updates", "update") && policy_allows("updates", "long_task") && !policy_allows("updates", "question"));
        assert!(policy_allows("long", "") && policy_allows("questions", "whatever")); // no kind: let it through
    }

    #[test]
    fn pending_words_show_until_answered() {
        assert_eq!(pending_msg(&[], 0), "");
        let m = pending_msg(&[(1_000, "hello there".into())], 13_000);
        assert!(m.contains("hello there") && m.contains("12s ago") && m.contains("say"));
    }

    #[test]
    fn ended_signal_stays_parseable_and_actionable() {
        // the watcher and agents match the prefix; the rest must say to call back
        assert!(super::ENDED.starts_with("[CALL ENDED]") && super::ENDED.contains("call_start"));
    }
}
