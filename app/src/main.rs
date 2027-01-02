// no console window in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod models;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};
use tauri_plugin_notification::NotificationExt;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, State, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_autostart::ManagerExt;
use yapfc_engine::call::{load_speech, SipConfig};
use yapfc_engine::config::{load_or_create_token, token_path};
use yapfc_engine::server::{serve, App};

/// Kokoro v1.0 speaker ids (name, id).
const VOICES: &[(&str, i32)] = &[
    ("am_puck (default, playful)", 18),
    ("am_adam", 11),
    ("am_echo", 12),
    ("am_eric", 13),
    ("am_fenrir", 14),
    ("am_liam", 15),
    ("am_michael", 16),
    ("am_onyx", 17),
    ("af_heart", 3),
    ("af_bella", 2),
    ("bm_daniel", 24),
    ("bm_george", 26),
];

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Settings {
    user: String,
    domain: String,
    callee: String,
    display_name: String,
    voice: i32,
    wide: bool,
    barge_in: bool,
    soft: bool,
    autostart: bool,
    models_dir: String,
    pronunciations: String,
    call_policy: String, // balanced | all | questions | long | updates
    perm_call: bool,     // phone me when Claude Code is stuck on a permission prompt
    meeting_hold: bool,  // no calls while another app is using the mic (a meeting or a call)
    only_my_voice: bool, // ignore other people's voices once the user has enrolled theirs
    count_me: bool,      // anonymous install + call counter on the author's site
    quiet_hours: bool,   // no calls between quiet_from and quiet_to (local time, may cross midnight)
    quiet_from: String,  // "HH:MM"
    quiet_to: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            user: String::new(),
            domain: "sip.linphone.org".into(),
            callee: String::new(),
            display_name: "Claude".into(),
            voice: 18,
            wide: true,
            barge_in: true,
            soft: true,
            autostart: true,
            models_dir: String::new(),
            pronunciations: String::new(),
            call_policy: "balanced".into(),
            perm_call: true,
            meeting_hold: true,
            only_my_voice: true,
            count_me: true,
            quiet_hours: false,
            quiet_from: "22:00".into(),
            quiet_to: "08:00".into(),
        }
    }
}

struct Shared {
    settings: Mutex<Settings>,
    app: Mutex<Option<Arc<App>>>,
    status: Mutex<String>,
    busy: std::sync::atomic::AtomicBool, // engine loading or running
    paused: std::sync::atomic::AtomicBool, // the tray's Pause
    quiet: std::sync::atomic::AtomicBool,  // quiet hours are on right now
    updating: std::sync::atomic::AtomicBool, // an update is installing
    update: Mutex<Option<String>>, // version found by the last check, waiting for the user
    tray: Mutex<Option<TrayUi>>,
}

/// Tray bits that show the state: grey icon + tooltip + disabled menu line until Ready.
struct TrayUi {
    icon: tauri::tray::TrayIcon,
    pause: MenuItem<tauri::Wry>,
    color: tauri::image::Image<'static>,
    grey: tauri::image::Image<'static>,
}

fn greyed(i: &tauri::image::Image<'_>) -> tauri::image::Image<'static> {
    let mut px = i.rgba().to_vec();
    for p in px.chunks_exact_mut(4) {
        let l = (0.3 * p[0] as f32 + 0.59 * p[1] as f32 + 0.11 * p[2] as f32) as u8;
        (p[0], p[1], p[2], p[3]) = (l, l, l, (p[3] as f32 * 0.7) as u8);
    }
    tauri::image::Image::new_owned(px, i.width(), i.height())
}

fn data_dir() -> PathBuf {
    token_path().parent().unwrap().to_path_buf()
}

fn settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

fn models_dir(s: &Settings) -> PathBuf {
    if !s.models_dir.is_empty() {
        return s.models_dir.clone().into();
    }
    std::env::var("YAPFC_MODELS").map(PathBuf::from).unwrap_or_else(|_| data_dir().join("models"))
}

fn voiceprint_file() -> PathBuf {
    data_dir().join("voiceprint.json")
}

fn load_voiceprint() -> Option<yapfc_engine::speech::Voice> {
    std::fs::read_to_string(voiceprint_file()).ok().and_then(|t| yapfc_engine::speech::parse_voice(&t))
}

fn load_settings() -> Settings {
    std::fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Random per-install id: tied to no account, number or name.
fn install_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let f = data_dir().join("install_id");
    if let Ok(t) = std::fs::read_to_string(&f) {
        return t.trim().to_string();
    }
    let r = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    let id = format!("{:016x}{:016x}", r(), r());
    let _ = std::fs::write(&f, &id);
    id
}

/// Tells the author's counter this install is alive, plus how many new calls it made. Fire and forget.
fn ping(s: &Settings, version: String, calls: u32) {
    // the key is baked in by the release build; a build from source has none and stays uncounted
    let Some(key) = option_env!("YAPFC_PING_KEY") else { return };
    if !s.count_me || std::env::var("YAPFC_COUNT").as_deref() == Ok("0") {
        return;
    }
    let body = serde_json::json!({ "id": install_id(), "v": version, "os": std::env::consts::OS, "calls": calls }).to_string();
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::Mac>::new_from_slice(key.as_bytes()).unwrap();
    hmac::Mac::update(&mut mac, format!("{ts}.{body}").as_bytes());
    let sig: String = hmac::Mac::finalize(mac).into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    std::thread::spawn(move || {
        let _ = ureq::post("https://api.aayushgoel.dev/yapfc/ping")
            .set("content-type", "application/json")
            .set("x-yapfc-ts", &ts.to_string())
            .set("x-yapfc-sig", &sig)
            .timeout(std::time::Duration::from_secs(10))
            .send_string(&body);
    });
}

static PASSWORD: Mutex<Option<String>> = Mutex::new(None);

// read the keychain once per launch: macOS asks for approval on every read
fn password() -> Option<String> {
    let mut cached = PASSWORD.lock().unwrap();
    if cached.is_none() {
        *cached = keyring::Entry::new("yap-fc", "sip-password")
            .and_then(|e| e.get_password())
            .map_err(|e| tracing::warn!("keyring: {e}"))
            .ok();
    }
    cached.clone()
}

fn sip_cfg(s: &Settings) -> Option<SipConfig> {
    let pass = password()?;
    if s.user.is_empty() {
        return None;
    }
    Some(SipConfig {
        user: s.user.clone(),
        pass,
        domain: s.domain.clone(),
        callee: (!s.callee.is_empty()).then(|| s.callee.clone()),
        display_name: s.display_name.clone(),
        wide: s.wide,
    })
}

/// Pushes settings into the running engine; the voice/toggles apply to the next sentence.
fn apply(sh: &Shared, s: &Settings) {
    std::env::set_var("YAPFC_BARGE_IN", if s.barge_in { "1" } else { "0" });
    std::env::set_var("YAPFC_SOFT", if s.soft { "1" } else { "0" });
    yapfc_engine::speech::set_pronunciations(&s.pronunciations);
    if let Some(app) = sh.app.lock().unwrap().as_ref() {
        app.speech.tts.lock().unwrap().sid = s.voice;
        app.speech.stt.lock().unwrap().set_primary(if s.only_my_voice { load_voiceprint() } else { None });
        *app.policy.write().unwrap() = s.call_policy.clone();
        app.perm_call.store(s.perm_call, SeqCst);
        app.meeting_hold.store(s.meeting_hold, SeqCst);
        if let Some(c) = sip_cfg(s) {
            *app.cfg.write().unwrap() = c;
        }
    }
    sync_quiet(sh);
}

/// `now` is inside [from, to), in minutes of the day; a window with from > to crosses midnight.
fn in_quiet(now: u32, from: &str, to: &str) -> bool {
    let mins = |t: &str| t.split_once(':').and_then(|(h, m)| Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?));
    let (Some(a), Some(b)) = (mins(from), mins(to)) else { return false };
    if a <= b {
        a <= now && now < b
    } else {
        now >= a || now < b
    }
}

/// Re-checks the clock against the quiet hours and tells the engine and tray.
fn sync_quiet(sh: &Shared) {
    use chrono::Timelike;
    let t = chrono::Local::now();
    let on = {
        let s = sh.settings.lock().unwrap();
        s.quiet_hours && in_quiet(t.hour() * 60 + t.minute(), &s.quiet_from, &s.quiet_to)
    };
    if let Some(a) = sh.app.lock().unwrap().as_ref() {
        a.quiet.store(on, SeqCst);
    }
    if sh.quiet.swap(on, SeqCst) != on {
        refresh_tray(sh);
    }
}

/// Tray icon, tooltip and menu from the engine status plus whether Claude Code is connected.
fn refresh_tray(sh: &Shared) {
    let msg = sh.status.lock().unwrap().clone();
    let paused = sh.paused.load(SeqCst);
    let voice_ready = msg.starts_with("Ready");
    let connected = claude_connected();
    let (text, all_good) = if paused {
        ("Paused, Claude can't call you".to_string(), false)
    } else if sh.quiet.load(SeqCst) {
        ("Quiet hours, Claude can't call you".to_string(), false)
    } else if voice_ready && !connected {
        ("Ready, but Claude Code isn't connected yet".to_string(), false)
    } else {
        (msg, voice_ready)
    };
    let text = match sh.update.lock().unwrap().as_deref() {
        Some(v) => format!("{text} (update {v} available)"),
        None => text,
    };
    if let Some(t) = sh.tray.lock().unwrap().as_ref() {
        let _ = t.icon.set_icon(Some(if all_good { t.color.clone() } else { t.grey.clone() }));
        let _ = t.icon.set_tooltip(Some(format!("yap-fc: {text}")));
        let _ = t.pause.set_text(if paused { "Resume calls" } else { "Pause calls" });
    }
}

/// Flips Pause/Resume (tray menu and the window share it); returns the new state.
fn toggle_pause(sh: &Shared) -> bool {
    let now = !sh.paused.load(SeqCst);
    sh.paused.store(now, SeqCst);
    if let Some(a) = sh.app.lock().unwrap().as_ref() {
        a.paused.store(now, SeqCst);
    }
    refresh_tray(sh);
    now
}

#[tauri::command]
fn toggle_calls(sh: State<Shared>) -> bool {
    toggle_pause(&sh)
}

fn set_status(sh: &Shared, msg: &str) {
    *sh.status.lock().unwrap() = msg.into();
    tracing::info!("status: {msg}");
    refresh_tray(sh);
}

/// Loads the speech models (about a minute) and serves the local API, until the app quits.
fn start_engine(handle: AppHandle) {
    use std::sync::atomic::Ordering::SeqCst;
    if handle.state::<Shared>().busy.swap(true, SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let sh = handle.state::<Shared>();
        let fail = |m: &str| {
            set_status(&sh, m);
            sh.busy.store(false, SeqCst);
        };
        let s = sh.settings.lock().unwrap().clone();
        let Some(cfg) = sip_cfg(&s) else {
            return fail("Add your SIP account below, then save.");
        };
        let dir = models_dir(&s);
        if !models::missing(&dir).is_empty() {
            set_status(&sh, "Downloading speech models, 0%...");
            let (h2, d2) = (handle.clone(), dir.clone());
            let got = tokio::task::spawn_blocking(move || {
                let sh = h2.state::<Shared>();
                models::download(&d2, &|done, total| {
                    let msg = format!("Downloading speech models, {}% ({} of {} MB)", done * 100 / total.max(1), done >> 20, total >> 20);
                    set_status(&sh, &msg);
                })
            })
            .await;
            match got {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return fail(&format!("Download failed: {e}. Press Save to retry, it resumes.")),
                Err(e) => return fail(&format!("Download failed: {e}")),
            }
        }
        set_status(&sh, "Loading the voice, about a minute...");
        let d = dir.to_string_lossy().to_string();
        let speech = match tokio::task::spawn_blocking(move || load_speech(&d)).await {
            Ok(Ok(sp)) => sp,
            Ok(Err(e)) => return fail(&format!("Voice failed to load: {e}")),
            Err(e) => return fail(&format!("Voice failed to load: {e}")),
        };
        let token = match load_or_create_token() {
            Ok(t) => t,
            Err(e) => return fail(&format!("Token error: {e}")),
        };
        let app = App::new(cfg, speech, token);
        *sh.app.lock().unwrap() = Some(app.clone());
        app.paused.store(sh.paused.load(SeqCst), SeqCst);
        *app.update.write().unwrap() = sh.update.lock().unwrap().clone();
        let h = handle.clone();
        *app.installer.write().unwrap() = Some(Arc::new(move || {
            let h = h.clone();
            tauri::async_runtime::spawn(async move {
                let r = do_install(h).await;
                tracing::info!("install from MCP: {r:?}");
            });
        }));
        let h = handle.clone();
        *app.notifier.write().unwrap() = Some(Arc::new(move |title: &str, body: &str| {
            if std::env::var("YAPFC_NOTIFY").as_deref() != Ok("0") {
                let _ = h.notification().builder().title(title).body(body).show();
            }
        }));
        let h = handle.clone();
        *app.on_call.write().unwrap() = Some(Arc::new(move || {
            let s = h.state::<Shared>().settings.lock().unwrap().clone();
            ping(&s, h.package_info().version.to_string(), 1);
        }));
        ping(&s, handle.package_info().version.to_string(), 0);
        let h = handle.clone();
        // a tray app can run for weeks: a daily heartbeat keeps it in the active count
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(86_400)).await;
                let s = h.state::<Shared>().settings.lock().unwrap().clone();
                ping(&s, h.package_info().version.to_string(), 0);
            }
        });
        apply(&sh, &s);
        set_status(&sh, "Ready. Claude can call you.");
        let h = handle.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(20)).await;
                sync_quiet(&h.state::<Shared>());
            }
        });
        // once: a hidden tray app has no other way to ask the user for their voice
        let asked = data_dir().join("enroll_asked");
        if !voiceprint_file().exists() && !asked.exists() {
            let _ = std::fs::write(&asked, "");
            show_main(&handle);
        }
        if let Err(e) = serve(app, "7788").await {
            fail(&format!("API stopped: {e}"));
        }
    });
}

#[derive(Serialize)]
struct View {
    settings: Settings,
    has_password: bool,
    status: String,
    paused: bool,
    quiet: bool,
    connected: bool,
    version: String,
    update: Option<String>,
    enrolled: bool,
    voices: Vec<(&'static str, i32)>,
}

/// Is yap-fc registered with Claude Code (user scope)? Reads ~/.claude.json, no slow CLI call.
fn claude_connected() -> bool {
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) else { return false };
    std::fs::read_to_string(PathBuf::from(home).join(".claude.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .is_some_and(|v| v["mcpServers"]["yap-fc"].is_object())
}

/// Puts yap-fc's two Claude Code hooks in ~/.claude/settings.json (or repoints them after an update moved the exe).
/// Only runs while yap-fc is connected; a settings file it cannot parse is left alone and logged.
fn sync_hooks(mcp: &std::path::Path) {
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) else { return };
    let path = PathBuf::from(home).join(".claude").join("settings.json");
    let exe = mcp.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    match yapfc_engine::hooks::install(&path, &exe) {
        Ok(()) => tracing::info!("claude hooks in place: {}", path.display()),
        Err(e) => tracing::warn!("claude hooks not installed: {e}"),
    }
}

/// Remembers a found update for the window, the tray and the MCP.
fn set_update(sh: &Shared, v: Option<String>) {
    *sh.update.lock().unwrap() = v.clone();
    if let Some(a) = sh.app.lock().unwrap().as_ref() {
        *a.update.write().unwrap() = v;
    }
    refresh_tray(sh);
}

/// Looks for a signed update. It never installs by itself.
async fn check_for_update(handle: &AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_updater::UpdaterExt;
    let found = handle.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
    let v = found.map(|u| u.version);
    set_update(&handle.state::<Shared>(), v.clone());
    // one toast per version per launch: a hidden tray app has no other way to say an update is waiting
    if let Some(ver) = &v {
        static TOASTED: Mutex<String> = Mutex::new(String::new());
        if std::mem::replace(&mut *TOASTED.lock().unwrap(), ver.clone()) != *ver && std::env::var("YAPFC_NOTIFY").as_deref() != Ok("0") {
            let _ = handle.notification().builder().title("yap-fc update available").body(format!("Version {ver} is ready. Open yap-fc to install it.")).show();
        }
    }
    Ok(v)
}

/// Downloads, verifies and installs the update, then restarts. Runs only on the user's say-so
/// (the Update button) or when Claude calls the MCP `update` tool at their request.
async fn do_install(handle: AppHandle) -> Result<String, String> {
    use tauri_plugin_updater::UpdaterExt;
    let sh = handle.state::<Shared>();
    if sh.updating.swap(true, SeqCst) {
        return Ok("An update is already installing.".into());
    }
    // the relaunch reuses this process's args (--hidden when it started with the login), so remember an open
    // window in a flag file the next start reads. Written first: on Windows the installer ends this process.
    let was_open = handle.get_webview_window("main").and_then(|w| w.is_visible().ok()).unwrap_or(false);
    let reopen = data_dir().join("reopen");
    let res: Result<String, String> = async {
        let found = handle.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
        let Some(update) = found else { return Ok("You're on the latest version.".to_string()) };
        if was_open {
            let _ = std::fs::write(&reopen, "");
        }
        update.download_and_install(|_, _| {}, || {}).await.map_err(|e| e.to_string())?;
        Ok(format!("Updated to {}. Restarting...", update.version))
    }
    .await;
    if !res.as_ref().is_ok_and(|m| m.starts_with("Updated")) {
        let _ = std::fs::remove_file(&reopen);
    }
    sh.updating.store(false, SeqCst);
    if res.as_ref().is_ok_and(|m| m.starts_with("Updated")) {
        handle.restart();
    }
    res
}

#[tauri::command]
async fn check_update(handle: AppHandle) -> Result<String, String> {
    Ok(match check_for_update(&handle).await? {
        Some(v) => format!("Version {v} is available."),
        None => "You're on the latest version.".to_string(),
    })
}

#[tauri::command]
async fn install_update(handle: AppHandle) -> Result<String, String> {
    do_install(handle).await
}

#[tauri::command]
fn get_settings(handle: AppHandle, sh: State<Shared>) -> View {
    View {
        settings: sh.settings.lock().unwrap().clone(),
        has_password: password().is_some(),
        status: sh.status.lock().unwrap().clone(),
        paused: sh.paused.load(SeqCst),
        quiet: sh.quiet.load(SeqCst),
        connected: claude_connected(),
        version: handle.package_info().version.to_string(),
        update: sh.update.lock().unwrap().clone(),
        enrolled: voiceprint_file().exists(),
        voices: VOICES.to_vec(),
    }
}

#[tauri::command]
fn save_settings(handle: AppHandle, sh: State<Shared>, settings: Settings, password_new: Option<String>) -> Result<(), String> {
    if let Some(p) = password_new.filter(|p| !p.is_empty()) {
        keyring::Entry::new("yap-fc", "sip-password")
            .and_then(|e| e.set_password(&p))
            .map_err(|e| format!("could not store the password: {e}"))?;
        *PASSWORD.lock().unwrap() = Some(p);
    }
    std::fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    std::fs::write(settings_file(), serde_json::to_string_pretty(&settings).unwrap()).map_err(|e| e.to_string())?;
    *sh.settings.lock().unwrap() = settings.clone();
    let al = handle.autolaunch();
    let _ = if settings.autostart { al.enable() } else { al.disable() };
    apply(&sh, &settings);
    start_engine(handle); // no-op when already running
    Ok(())
}

#[tauri::command]
async fn test_call(sh: State<'_, Shared>) -> Result<String, String> {
    let app = sh.app.lock().unwrap().clone().ok_or("The voice is not loaded yet.")?;
    let heard = app.test_call("Hey, it's Claude. This is a test call from yap-fc. Can you hear me okay?").await;
    let wide = app.cfg.read().unwrap().wide;
    let got = *app.wire.read().unwrap();
    // HD voice is on but the phone answered with plain G.711: tell them how to fix it
    Ok(if wide && got == Some(yapfc_engine::codec::Wire::Pcmu) {
        format!("{heard} (Normal quality: your phone used neither Opus nor G.722. In your SIP app, turn Opus on, e.g. Linphone: Settings > Calls > Audio codecs.)")
    } else {
        heard
    })
}

/// Rings the user, learns their voice from a few repeated phrases and saves it; other voices are then ignored.
#[tauri::command]
async fn enroll_voice(sh: State<'_, Shared>) -> Result<String, String> {
    let app = sh.app.lock().unwrap().clone().ok_or("The voice is not loaded yet.")?;
    let print = app.enroll().await?;
    std::fs::write(voiceprint_file(), serde_json::to_string(&print).unwrap()).map_err(|e| e.to_string())?;
    // enrolling means they want it: switch the filter on, whatever the toggle said before
    let s = {
        let mut s = sh.settings.lock().unwrap();
        s.only_my_voice = true;
        s.clone()
    };
    std::fs::write(settings_file(), serde_json::to_string_pretty(&s).unwrap()).map_err(|e| e.to_string())?;
    apply(&sh, &s);
    Ok("Got your voice. Other voices will be ignored on calls.".into())
}

/// Forgets the saved voice, so everyone is heard again.
#[tauri::command]
fn forget_voice(sh: State<Shared>) {
    let _ = std::fs::remove_file(voiceprint_file());
    let s = sh.settings.lock().unwrap().clone();
    apply(&sh, &s);
}

/// Sign-in check: REGISTER only, nothing rings. Empty password = the stored one.
#[tauri::command]
async fn verify_account(user: String, domain: String, password_new: Option<String>) -> Result<(), String> {
    let pass = password_new.filter(|p| !p.is_empty()).or_else(password).ok_or("Enter your password.")?;
    if user.is_empty() {
        return Err("Enter your username.".into());
    }
    let cfg = SipConfig { user, pass, domain, callee: None, display_name: String::new(), wide: false };
    yapfc_engine::call::verify_account(&cfg).await.map_err(|e| e.to_string())
}

/// A short sample of one voice, as WAV bytes, exactly as it sounds on the phone.
#[tauri::command]
async fn preview_voice(sh: State<'_, Shared>, id: i32, soft: bool, text: Option<String>, pronunciations: Option<String>) -> Result<Vec<u8>, String> {
    let app = sh.app.lock().unwrap().clone().ok_or("The voice is still loading, try again in a minute.")?;
    let (saved, hd) = { let s = sh.settings.lock().unwrap(); (s.pronunciations.clone(), s.wide) };
    tauri::async_runtime::spawn_blocking(move || {
        // try unsaved pronunciations too, then put the saved ones back
        if let Some(p) = &pronunciations {
            yapfc_engine::speech::set_pronunciations(p);
        }
        let say = text.unwrap_or_else(|| "Hi! It's Claude. I hope I sound fine on your end.".into());
        let out = yapfc_engine::call::preview_wav(&app.speech, &say, id, soft, hd);
        yapfc_engine::speech::set_pronunciations(&saved);
        out
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// The MCP wrapper ships beside the app (installer resources); a dev build finds the engine's own build.
fn mcp_path(handle: &AppHandle) -> Option<PathBuf> {
    let name = if cfg!(windows) { "yap-fc-mcp.exe" } else { "yap-fc-mcp" };
    let dev = if cfg!(windows) { "mcp.exe" } else { "mcp" };
    let exe = std::env::current_exe().ok()?;
    let here = exe.parent()?;
    let mut tries = vec![here.join(name), here.join("mcp").join(name)];
    if let Ok(r) = handle.path().resource_dir() {
        tries.push(r.join(name));
        tries.push(r.join("mcp").join(name));
    }
    tries.push(here.join("../../../engine/target/release").join(dev));
    tries.into_iter().find(|p| p.is_file()).and_then(|p| p.canonicalize().ok())
}

/// Registers the MCP server with Claude Code (user scope), the same as typing `claude mcp add` yourself.
#[tauri::command]
async fn connect_claude(handle: AppHandle) -> Result<String, String> {
    let app_handle = handle.clone();
    let mcp = mcp_path(&handle).ok_or("Could not find the yap-fc MCP file next to the app.")?;
    let mcp = mcp.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    tauri::async_runtime::spawn_blocking(move || register_mcp(&mcp))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
        .inspect(|_| refresh_tray(&app_handle.state::<Shared>()))
}

/// `claude mcp remove` + `claude mcp add` for `mcp`, then repoints the hooks at it.
fn register_mcp(mcp: &str) -> Result<String, String> {
    let run = |args: &[&str]| {
        if cfg!(windows) {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "claude"]);
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
            return c.args(args).output();
        }
        // a GUI app on macOS/Linux has no shell PATH, so ask the user's own shell to find claude
        let sh = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        std::process::Command::new(sh).args(["-ilc", "claude \"$@\"", "claude"]).args(args).output()
    };
    let _ = run(&["mcp", "remove", "yap-fc", "--scope", "user"]);
    match run(&["mcp", "add", "yap-fc", "--scope", "user", "--", mcp]) {
        Ok(o) if o.status.success() => {
            sync_hooks(std::path::Path::new(mcp));
            Ok("Connected. Start a new Claude Code session to use it.".to_string())
        }
        Ok(o) if o.status.code() == Some(127) => Err("Claude Code isn't installed or isn't on your PATH.".to_string()),
        Ok(o) => Err(format!("Claude Code said: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(_) => Err("Claude Code isn't installed or isn't on your PATH.".to_string()),
    }
}

/// The command Claude Code has registered for yap-fc (user scope), if any.
fn registered_mcp() -> Option<String> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(PathBuf::from(home).join(".claude.json")).ok()?).ok()?;
    v["mcpServers"]["yap-fc"]["command"].as_str().map(str::to_string)
}

/// Same file? Slashes and (on Windows) case do not matter.
fn same_path(a: &str, b: &str) -> bool {
    let n = |s: &str| s.replace('\\', "/").trim_start_matches("//?/").to_string();
    if cfg!(windows) { n(a).eq_ignore_ascii_case(&n(b)) } else { n(a) == n(b) }
}

/// After an update (or a dev build that got registered first) Claude Code may still run another yap-fc-mcp than
/// the one that ships with this app: re-register so the next session gets the current wrapper.
fn sync_mcp(mcp: &std::path::Path) {
    let want = mcp.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    match registered_mcp() {
        Some(have) if !same_path(&have, &want) => {
            tracing::info!("claude runs {have}, this app ships {want}: re-registering");
            match register_mcp(&want) {
                Ok(_) => tracing::info!("claude now runs {want}"),
                Err(e) => tracing::warn!("could not re-register the MCP: {e}"),
            }
        }
        _ => {}
    }
}

/// Native folder picker; None when cancelled.
#[tauri::command]
async fn pick_folder(handle: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let h = handle.clone();
    tauri::async_runtime::spawn_blocking(move || h.dialog().file().blocking_pick_folder())
        .await
        .ok()
        .flatten()
        .map(|p| p.to_string())
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn main() {
    yapfc_engine::perf::no_throttle();
    if let Ok(f) = std::fs::create_dir_all(data_dir()).and_then(|_| std::fs::File::create(data_dir().join("yap-fc.log"))) {
        let _ = tracing_subscriber::fmt()
            .with_writer(Arc::new(f))
            .with_ansi(false)
            .with_env_filter("info,hickory_net=warn,hickory_resolver=warn")
            .try_init();
    }
    // the login shortcut passes --hidden, so boot starts in the tray
    let hidden = std::env::args().any(|a| a == "--hidden");
    let first_run = !settings_file().exists();
    let reopen = data_dir().join("reopen"); // left by an update that restarted the app while its window was open
    let was_open = reopen.exists();
    let _ = std::fs::remove_file(&reopen);

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show_main(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .manage(Shared { settings: Mutex::new(load_settings()), app: Mutex::new(None), status: Mutex::new(String::new()), busy: Default::default(), paused: Default::default(), quiet: Default::default(), updating: Default::default(), update: Default::default(), tray: Default::default() })
        .invoke_handler(tauri::generate_handler![get_settings, save_settings, test_call, toggle_calls, pick_folder, connect_claude, check_update, install_update, preview_voice, verify_account, enroll_voice, forget_voice])
        .setup(move |app| {
            // first launch: show the window (there is nothing to run yet) and turn start-on-login on
            if claude_connected() {
                if let Some(mcp) = mcp_path(app.handle()) {
                    sync_hooks(&mcp); // every start: an update may have moved the exe
                    std::thread::spawn(move || sync_mcp(&mcp)); // the claude CLI can be slow
                }
            }
            let _ = app.notification().request_permission(); // macOS asks once; a no-op where it is not needed
            let show = !hidden || first_run || was_open;
            let w = WebviewWindowBuilder::from_config(app.handle(), &app.config().app.windows[0])?.visible(show).build()?;
            if first_run {
                let _ = app.autolaunch().enable();
            }
            let hide = w.clone();
            w.on_window_event(move |e| {
                if let WindowEvent::CloseRequested { api, .. } = e {
                    api.prevent_close();
                    let _ = hide.hide();
                }
            });

            let open = MenuItem::with_id(app, "open", "Open yap-fc", true, None::<&str>)?;
            let pause = MenuItem::with_id(app, "pause", "Pause calls", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let color = app.default_window_icon().unwrap().clone().to_owned();
            let grey = greyed(&color);
            let icon = TrayIconBuilder::new()
                .icon(grey.clone())
                .tooltip("yap-fc: Starting...")
                .menu(&Menu::with_items(app, &[&open, &pause, &quit])?)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "open" => show_main(app),
                    "pause" => {
                        toggle_pause(&app.state::<Shared>());
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;
            let sh = app.state::<Shared>();
            *sh.tray.lock().unwrap() = Some(TrayUi { icon, pause, color, grey });
            // the connection can change with no status change (claude mcp add/remove elsewhere)
            let h = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    refresh_tray(&h.state::<Shared>());
                }
            });
            // look for an update shortly after launch, then every 3 hours; installing stays manual
            let h = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(90)).await;
                loop {
                    match check_for_update(&h).await {
                        Ok(v) => tracing::info!("update check: {v:?}"),
                        Err(e) => tracing::warn!("update check failed: {e}"),
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(3 * 3600)).await;
                }
            });
            let s = sh.settings.lock().unwrap().clone(); // not inline: apply locks settings again
            apply(&sh, &s);
            set_status(&sh, "Starting...");
            start_engine(app.handle().clone());
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to run app");
}

#[cfg(test)]
mod tests {
    #[test]
    fn quiet_window() {
        let q = super::in_quiet;
        assert!(q(13 * 60, "12:00", "14:00") && !q(14 * 60, "12:00", "14:00"));
        assert!(q(22 * 60, "22:00", "08:00") && q(60, "22:00", "08:00"));
        assert!(!q(8 * 60, "22:00", "08:00") && !q(12 * 60, "22:00", "08:00"));
        assert!(!q(0, "09:00", "09:00") && !q(0, "", "08:00"));
    }

    use super::same_path;

    #[test]
    fn same_path_ignores_slashes_and_verbatim_prefix() {
        assert!(same_path(r"C:\a\b\yap-fc-mcp.exe", "C:/a/b/yap-fc-mcp.exe"));
        assert!(same_path(r"\\?\C:\a\yap-fc-mcp.exe", r"C:\a\yap-fc-mcp.exe"));
        assert!(!same_path(r"D:\Coding\yap-fc\engine\target\release\mcp.exe", r"C:\Users\a\yap-fc\mcp\yap-fc-mcp.exe"));
    }
}
