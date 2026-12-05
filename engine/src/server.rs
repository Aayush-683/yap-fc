//! Local HTTP API (127.0.0.1) that lets an agent phone you.
//!   POST /call_start {"text": "opening line"}   -> rings, speaks, returns the reply
//!   POST /converse   {"text": "..."}            -> speaks, returns the reply
//!   POST /say        {"text": "..."}            -> speaks, returns at once (a filler while the agent works)
//!   POST /call_end   {"text": "closing line"}   -> speaks (optional) and hangs up
//!   GET  /status
//! Every request needs header `x-yapfc-token`. Replies are plain text:
//! `User replied: "..."`, `[SILENCE]`, `[NO ANSWER]`, `[CALL ENDED]`.
use crate::call::{Call, SipConfig, Speech};
use anyhow::Result;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

pub struct App {
    pub cfg: std::sync::RwLock<SipConfig>, // the tray app edits it live
    pub speech: Arc<Speech>,
    token: String,
    call: Mutex<Option<Call>>, // one phone line: one call at a time
    gen: AtomicU64,            // bumped by every request, so a pending filler knows it was overtaken
    pub paused: AtomicBool,    // the tray's Pause: no new calls while set
    pub wire: std::sync::RwLock<Option<crate::codec::Wire>>, // codec of the latest call
    pub update: std::sync::RwLock<Option<String>>, // version waiting to install, set by the tray app
    pub installer: std::sync::RwLock<Option<Arc<dyn Fn() + Send + Sync>>>, // starts that install
}

impl App {
    /// True while a call is up (or being set up); the updater waits for it to end.
    pub fn in_call(&self) -> bool {
        self.call.try_lock().map_or(true, |c| c.is_some())
    }

    pub fn new(cfg: SipConfig, speech: Arc<Speech>, token: String) -> Arc<Self> {
        Arc::new(Self { cfg: std::sync::RwLock::new(cfg), speech, token, call: Mutex::new(None), gen: AtomicU64::new(0), paused: AtomicBool::new(false), wire: Default::default(), update: Default::default(), installer: Default::default() })
    }

    /// The app's "test call": speak, hear one reply, say goodbye and hang up.
    pub async fn test_call(self: &Arc<Self>, text: &str) -> String {
        let heard = run_start(self, text).await;
        run_end(self, "Great, the test worked. Talk to you later!").await;
        heard
    }
}

#[derive(Deserialize, Default)]
struct Req {
    #[serde(default)]
    text: String,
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
        (None, true) => "[CALL ENDED]".into(),
        (None, false) => "[SILENCE] user said nothing. Do not hang up on one silence: check in once, in your own words, then wait.".into(),
    }
}

async fn turn(call: &mut Call, text: &str) -> String {
    if call.is_ended() {
        return "[CALL ENDED]".into();
    }
    if let Err(e) = call.say(text).await {
        return format!("[ERROR] {e}");
    }
    if call.is_ended() {
        return "[CALL ENDED]".into();
    }
    let cut = call.interrupted;
    let gap = std::mem::take(&mut call.spoke_in_gap);
    match call.listen().await {
        Ok(u) => {
            // something cut in but no words came out: background noise or someone else, not a hang-up
            let noise = cut && u.is_none() && !call.is_ended();
            let r = if noise {
                "[INTERRUPTED] something cut in but no clear words were caught, maybe background noise or someone else in the room. Do not hang up or give up: check in naturally, in your own words, on whether now works for them, and wait for the answer.".to_string()
            } else {
                reply(u, call.is_ended())
            };
            let mut pre = String::new();
            if gap {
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

/// While the agent thinks, say a short filler so the line is never silent: after 2 s, again after 7 s.
/// Skipped when another request arrives first (the real answer). `YAPFC_FILLER=0` turns it off.
fn arm_filler(app: Arc<App>) {
    if std::env::var("YAPFC_FILLER").as_deref() == Ok("0") {
        return;
    }
    let g = app.gen.load(SeqCst);
    tokio::spawn(async move {
        const FIRST: [&str; 3] = ["Hmm, one sec.", "Okay, let me think.", "Right, give me a moment."];
        const LATER: [&str; 3] = ["Still on it.", "Bear with me, almost there.", "Just a little longer."];
        for (wait, lines) in [(2u64, FIRST), (5u64, LATER)] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            if app.gen.load(SeqCst) != g {
                return;
            }
            let mut slot = app.call.lock().await;
            if app.gen.load(SeqCst) != g {
                return;
            }
            let Some(call) = slot.as_mut() else { return };
            if call.is_ended() {
                return;
            }
            let _ = call.say(lines[rand::random::<u8>() as usize % 3]).await;
        }
    });
}

async fn run_start(app: &Arc<App>, text: &str) -> String {
    app.gen.fetch_add(1, SeqCst);
    let mut slot = app.call.lock().await;
    if let Some(old) = slot.take() {
        old.hangup().await;
    }
    let cfg = app.cfg.read().unwrap().clone();
    let mut call = match Call::dial(&cfg, app.speech.clone()).await {
        Ok(c) => c,
        Err(e) => return format!("[NO ANSWER] {e}. Do not retry immediately."),
    };
    *app.wire.write().unwrap() = Some(call.wire);
    let out = turn(&mut call, text).await;
    if call.is_ended() {
        call.hangup().await;
    } else {
        *slot = Some(call);
        arm_filler(app.clone());
    }
    out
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
    let out = run_start(&app, &r.text).await;
    Ok(format!("{out}{}", update_note(&app)))
}

async fn converse(State(app): State<Arc<App>>, h: HeaderMap, Json(r): Json<Req>) -> Res {
    authed(&app, &h)?;
    app.gen.fetch_add(1, SeqCst);
    let mut slot = app.call.lock().await;
    let Some(call) = slot.as_mut() else { return Ok("[NO ACTIVE CALL] call call_start first".into()) };
    let out = turn(call, &r.text).await;
    if call.is_ended() {
        slot.take().unwrap().hangup().await;
    } else {
        arm_filler(app.clone());
    }
    Ok(out)
}

/// Speak without listening: returns as soon as the line is played, so the agent can keep working.
async fn say_only(State(app): State<Arc<App>>, h: HeaderMap, Json(r): Json<Req>) -> Res {
    authed(&app, &h)?;
    app.gen.fetch_add(1, SeqCst);
    let mut slot = app.call.lock().await;
    let Some(call) = slot.as_mut() else { return Ok("[NO ACTIVE CALL]".into()) };
    if call.is_ended() {
        slot.take().unwrap().hangup().await;
        return Ok("[CALL ENDED]".into());
    }
    Ok(match call.say(&r.text).await {
        Ok(()) => "[SPOKEN] keep working, then use converse with the answer.".into(),
        Err(e) => format!("[ERROR] {e}"),
    })
}

async fn run_end(app: &App, text: &str) -> String {
    app.gen.fetch_add(1, SeqCst);
    let mut slot = app.call.lock().await;
    let Some(mut call) = slot.take() else { return "[NO ACTIVE CALL]".into() };
    if !text.is_empty() && !call.is_ended() {
        let _ = call.say(text).await;
    }
    call.hangup().await;
    "call ended".into()
}

async fn call_end(State(app): State<Arc<App>>, h: HeaderMap, Json(r): Json<Req>) -> Res {
    authed(&app, &h)?;
    let out = run_end(&app, &r.text).await;
    Ok(format!("{out}{}", update_note(&app)))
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
        .route("/call_end", post(call_end))
        .route("/update", post(update))
        .route("/status", get(status))
        .with_state(app);
    let l = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    tracing::info!("yap-fc daemon on 127.0.0.1:{port}");
    axum::serve(l, router).await?;
    Ok(())
}
