<div align="center">

<img src="docs/logo.png" width="128" alt="yap-fc logo">

# yap-fc

**Claude Code phones you.**<br>
A real two-way voice call when it needs a decision, or when a long task is done and you're away from the keyboard.<br>
**No API key. No cloud voice. No per-minute bill.** Speech runs on your machine.

[![Release](https://img.shields.io/github/v/release/Aayush-683/yap-fc?color=e8894a&label=release)](https://github.com/Aayush-683/yap-fc/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-e8894a)](LICENSE)
[![Rust](https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri-e8894a)](#how-it-works)
[![Platforms](https://img.shields.io/badge/Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-e8894a)](#install)
[![No API key](https://img.shields.io/badge/API%20key-none%20needed-e8894a)](#why-yap-fc)
[![Local speech](https://img.shields.io/badge/speech-100%25%20local-e8894a)](#why-yap-fc)
[![yap-fc MCP server](https://glama.ai/mcp/servers/Aayush-683/yap-fc/badges/score.svg)](https://glama.ai/mcp/servers/Aayush-683/yap-fc)

[Download](https://github.com/Aayush-683/yap-fc/releases/latest) &nbsp;·&nbsp; [Website](https://aayushgoel.dev/yap-fc) &nbsp;·&nbsp; [How it works](#how-it-works)

<br>

[Watch Intro Video](https://github.com/user-attachments/assets/460968dd-018b-4c70-84ae-5eba30eaa9d7)

<br>

<details>
<summary><b>Screenshots</b></summary>
<br>
<div align="center">
  <img src="docs/app.png" width="300" align="top" alt="Main app">
  &nbsp;&nbsp; &nbsp;&nbsp;
  <img src="docs/settings.png" width="300" align="top" alt="Settings">
</div>
</details>

</div>

<br>

Yet Another Phone-bridge For Claude. Agents that run for ten minutes or an hour stop to ask a question, and you're not looking at the screen. A notification is easy to miss. A phone call isn't.

yap-fc is a small tray app plus an MCP server, written in Rust. Claude rings your phone over a **free SIP account**, talks it through with you in a natural voice, and goes back to work.

**There is no API key to get, paste or pay for.** Speech-to-text (Whisper), text-to-speech (Kokoro), voice activity (Silero) and speaker ID (wespeaker) all run locally through [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx), so no audio ever leaves your machine and the only thing you sign up for is a free phone account.

| | yap-fc | Typical cloud voice agent |
| --- | --- | --- |
| API keys | **None** | STT + TTS + LLM keys |
| Audio | **Stays on your machine** | Streamed to third parties |
| Cost | **Free, no minute cap** | Per-minute billing |
| Infra | **One installer** | Relay server, app or LiveKit |
| Who talks | **Claude, with the full session** | A second model relaying for it |

## Why it feels like a call, not a bot

- **It waits for you to finish.** Patience grows the longer you've been talking, so a pause to think doesn't cut you off.
- **Talk over it and it stops.** Barge-in works like a person being interrupted, and the call stays open, even if you cut in on Claude's goodbye. Every line Claude speaks has a 1-second mic mute at the start, so a cough or an echo can't cut it off by accident.
- **Quick to answer.** The opening line is rendered while your phone rings, so the voice starts the moment you pick up.
- **Only your voice counts.** Enroll once (Claude rings you and you talk for ten seconds) and yap-fc ignores colleagues and passers-by, so a noisy office doesn't derail the call. The app asks the first time it starts; turn it off any time in Settings.
- **Claude hears you while it works.** Say "call me back when it's done" during a long job and Claude gets it right away, through a small background watcher it must start before the call rings (the call is refused until it runs). Only one session can hold the line; others are told to text instead. If Claude goes quiet on a live call, the line gets a "still here" and after 90 seconds it hangs up with a call-back promise. Nothing you say is lost either way.
- **You choose how often Claude calls.** Balanced (default), everything, only questions, only long tasks, or status updates only. Claude labels each call (`kind`: question, long_task or update) and a call of a kind you turned off is refused, so the setting applies to open sessions too.
- **Approve permissions by phone.** In Claude Code's manual (ask-first) mode, when a session is stuck on an approval prompt yap-fc rings you with a plain-spoken line ("I'm stuck waiting on your permission to run the N P M run fraud check command. Do you approve?", no paths). A plain yes approves and a plain no denies. Anything else ("what is this command?", "yes, but...") denies for now and keeps the line open: Claude hears what you said, answers you on the call, and asks again if you want it to go ahead. Only a clear yes ever approves, and no answer or a busy line leaves the normal prompt on screen. On by default; switch it off in Settings (When Claude should call you).
- **Desktop notifications.** A toast on Windows, macOS and Linux when you miss a call (with what Claude wanted to say), when the line drops mid-call, and when an update is waiting. Add yap-fc to your Do Not Disturb priority list so a missed call still gets through. `YAPFC_NOTIFY=0` turns them off.
- **No dead air.** While Claude digs into something, a short "one sec" keeps the line alive.
- **HD voice.** Calls run at 16 kHz over G.722 when your SIP app supports it, so the voice sounds like a call from this decade.
- **12 voices**, with a live preview, plus your own pronunciation list for tricky words (`kubectl = cube control`).
- **Office-safe.** Claude is told to keep calls short and never say project, client or repo names aloud.

## Why yap-fc

Most ways of getting an agent to call you put a cloud voice AI, a relay server and a phone app in the middle. yap-fc cuts all three.

- **No API key, fully private.** Whisper and Kokoro run on your machine. No audio goes to a speech API, nothing to sign up for or rotate.
- **Claude does the talking.** No second model relays for it, so Claude answers with the whole session in its head.
- **Built for Claude Code only.** The MCP tools, the instructions Claude gets and the call behaviour are all tuned for it, instead of a lowest common denominator across agents.
- **Nothing to host.** No relay, no Firebase, no LiveKit. One installer and a free Linphone account.
- **Free and unmetered.** Free SIP and local speech mean no per-minute cost and no call-minute cap.
- **Rings like any call.** It rings the Linphone app, even on a locked phone.

## Install

**1. Install yap-fc.** Download the installer for your system from [**Releases**](https://github.com/Aayush-683/yap-fc/releases/latest) (see the table below) and run it.

**2. Make your free phone account.** yap-fc rings your phone over a free SIP account, and you only need one.
- Create it at [subscribe.linphone.org](https://subscribe.linphone.org/). Pick a username and a password, and keep both.
- Install the **Linphone** app on your phone and sign in with that same account. This is what rings when Claude calls.
- Allow Linphone notifications, and exempt it from battery saving, or a locked phone may not ring.

**3. Sign in to yap-fc.** Open it and enter the same **SIP username** and **SIP password**. Leave the SIP domain at its default (`sip.linphone.org`) and "Number or address to call" empty, so it rings your own account. It checks the details without ringing you.

**4. Test it.** Press **Try calling me**. Your phone should ring; answer and you'll hear the voice. The first launch downloads about 550 MB of speech models, so give it a minute before the first call.

**5. Teach it your voice (recommended).** Press **Enroll**, answer the call and keep talking for ten seconds. From then on other voices nearby are ignored. Skip it and everyone in earshot is heard.

**6. Connect Claude Code.** Press **Connect to Claude Code** (needs the `claude` CLI), then start a **new** Claude Code session. Claude will now call you when a long task finishes or it needs a decision.

**Want Claude to call more often?** Add this to `~/.claude/CLAUDE.md`: "If the yap-fc tools are available, phone me when a task finishes or when you need a decision, and start the watch monitor the call result tells you about."

**Nothing rings?** Check that Linphone is signed in with the same account, that its notifications are allowed, and that yap-fc's status says "Ready. Claude can call you."
**HD voice (optional):** for clearer 16 kHz sound, turn on G.722 in your SIP app (Linphone: Settings > Calls > Audio codecs). yap-fc offers it first and falls back to normal phone quality if it isn't on. Switch it off in yap-fc's Settings.

After the first launch yap-fc lives in your tray and starts on login.

| Platform              | File                                 |
| --------------------- | ------------------------------------ |
| Windows               | `yap-fc_x64-setup.exe` or `.msi` |
| macOS (Apple Silicon) | `.dmg`                             |
| Linux                 | `.AppImage` or `.deb`            |

**macOS asks for your password?** Enter it and click **Always Allow**, otherwise it asks again on every launch. Expect the prompt once after each update too, since the app isn't signed with a Developer ID yet.

Also listed on [Glama](https://glama.ai/mcp/servers/Aayush-683/yap-fc) (browse the tools, quality score, try it in MCP Inspector) and the [official MCP registry](https://registry.modelcontextprotocol.io/v0/servers?search=yap-fc).

## How it works

```
Claude Code ──MCP──▶ yap-fc-mcp ──127.0.0.1──▶ yap-fc tray app ──SIP/SRTP──▶ your phone
                                               Whisper in · Kokoro out
```

- **`yap-fc-mcp`** gives Claude five tools: `call_start`, `converse`, `say`, `update`, `call_end`, and instructions for when to use them (a finished long task, a blocker, a decision. Never for quick answers).
- **`yap-fc-mcp watch`** is a tiny helper Claude runs in the background during a call (as a Claude Code Monitor). It prints one line each time you say something while Claude is busy, so Claude reacts at once, and it lives for the session (up to 30 minutes per Monitor), across calls. While you're silent it prints nothing, so it costs no tokens.
- **The tray app** holds the SIP registration and the speech models, and only listens on `127.0.0.1` behind a per-install token.
- **Speech:** [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) running Whisper (base.en) for listening, Kokoro for the voice, Silero for voice-activity detection, and a small speaker-ID model (wespeaker) that keeps only your voice.

Pause calls from the main window or the tray icon (right-click for **Open**, **Pause calls**, **Quit**). While paused, Claude leaves a text update instead of ringing.

## Build from source

Needs Rust stable. On Linux also: `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev libsecret-1-dev`.

```bash
cargo build --release --manifest-path engine/Cargo.toml --bin mcp
cd app && cargo build --release
```

To build installers: `cargo install tauri-cli --version "^2"`, copy `engine/target/release/mcp[.exe]` to `app/mcp/yap-fc-mcp[.exe]`, then `cd app && cargo tauri build --config tauri.ci.conf.json`. The [release workflow](.github/workflows/release.yml) does exactly this on every `v*` tag.

Environment knobs: `YAPFC_MODELS` (models folder), `YAPFC_NOTIFY=0` (turn off desktop notifications), `YAPFC_FILLER=0` (turn off the automatic "one sec" fillers), `YAPFC_PAUSE` (length of the pause at commas and full stops, default `0.7`).

## Roadmap

**Shipped**

- [X] Claude calls you over a free SIP account, with Claude Code MCP tools
- [X] Speech recognition and voice run locally (Whisper, Kokoro)
- [X] Barge-in, patient turn-taking, and "one sec" fillers
- [X] 12 voices with live preview and a pronunciation list
- [X] HD voice: G.722 at 16 kHz with automatic fallback to normal quality
- [X] Pause and resume calls from the window or tray
- [X] In-app updates and a listing in the official MCP registry
- [X] Claude hears you while it works (background watcher), and call-back requests are honoured
- [X] Only-my-voice: enroll once and background voices are ignored
- [X] macOS build is ad-hoc signed, and Connect finds `claude` on macOS and Linux
- [X] Barge-in keeps the call alive, with a 1s mic mute on every line Claude speaks
- [X] Opening line pre-rendered while the phone rings
- [X] Desktop notifications for missed calls, dropped calls and updates
- [X] The window stays open after an in-app update

**Next**

- [ ] **More languages, coming soon:** pick a language in Settings and its speech model downloads on demand, then choose a voice for it. English stays the default and the only auto-download.
- [ ] **Incoming calls:** ring Claude from your phone to hand it a task or ask a question.
  > Needs a second SIP account, an allow-list so only you can ring it, and a headless Claude session started on answer
  >

## License

MIT, see [LICENSE](LICENSE). Made by [Aayush Goel](https://aayushgoel.dev).
