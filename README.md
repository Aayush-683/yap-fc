<p align="center">
  <img src="assets/readme/hero.svg" width="100%" alt="yap-fc: Claude Code phones you. A real two-way voice call when it needs a decision.">
</p>

<p align="center">
  <a href="https://github.com/Aayush-683/yap-fc/releases/latest"><img src="https://img.shields.io/github/v/release/Aayush-683/yap-fc?color=e8894a&label=release" alt="Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-e8894a" alt="MIT license"></a>
  <a href="#how-it-works"><img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri-e8894a" alt="Rust and Tauri"></a>
  <a href="#install"><img src="https://img.shields.io/badge/Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-e8894a" alt="Platforms"></a>
  <a href="https://glama.ai/mcp/servers/Aayush-683/yap-fc"><img src="https://glama.ai/mcp/servers/Aayush-683/yap-fc/badges/score.svg" alt="Glama MCP score"></a>
</p>

<p align="center">
  <a href="https://github.com/Aayush-683/yap-fc/releases/latest"><b>Download</b></a> &nbsp;·&nbsp;
  <a href="#install">Set up in 5 minutes</a> &nbsp;·&nbsp;
  <a href="https://aayushgoel.dev/yap-fc">Website</a> &nbsp;·&nbsp;
  <a href="#how-it-works">How it works</a>
</p>

https://github.com/user-attachments/assets/460968dd-018b-4c70-84ae-5eba30eaa9d7

<p align="center">
  <img src="docs/app.png" width="300" align="top" alt="yap-fc main screen">
  &nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/settings.png" width="300" align="top" alt="yap-fc settings">
</p>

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
- **Talk over it and it stops.** Barge-in works like a person being interrupted, and the call stays open. A 1-second mic mute at the start of each line stops a cough or an echo cutting it off.
- **Quick to answer.** The opening line is rendered while your phone rings, so the voice starts the moment you pick up.
- **Only your voice counts.** Enroll once (Claude rings you and you talk for ten seconds) and yap-fc ignores colleagues and passers-by, so a noisy office doesn't derail the call. The app asks the first time it starts; turn it off any time in Settings.
- **Claude hears you while it works.** Say "call me back when it's done" during a long job and Claude gets it right away, through a small background watcher. Nothing you say is lost.
- **You choose how often Claude calls.** Balanced (default), everything, only questions, only long tasks, or status updates only. A call of a kind you turned off is refused.
- **Approve permissions by phone.** In Claude Code's ask-first mode, a stuck approval prompt rings you with a plain-spoken line. A clear yes approves, a clear no denies, and anything else ("what is this command?") keeps the line open so Claude can explain. Claude's own questions are read out the same way. On by default; switch it off in Settings.
- **Desktop notifications.** A toast when you miss a call, the line drops, or an update is waiting. `YAPFC_NOTIFY=0` turns them off.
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

<p align="center">
  <img src="assets/readme/workflow.svg" width="100%" alt="Claude Code talks MCP to yap-fc-mcp, which talks to the tray app on 127.0.0.1, which rings your phone over SIP.">
</p>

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

## Contributing

Bug reports, fixes and ideas are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT, see [LICENSE](LICENSE). Made by [Aayush Goel](https://aayushgoel.dev).
