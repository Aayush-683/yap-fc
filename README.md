<p align="center">
  <img src="assets/readme/hero.svg" width="100%" alt="yap-fc: Claude Code phones you.">
</p>

<p align="center">
  <a href="https://github.com/Aayush-683/yap-fc/releases/latest"><b>Download</b></a> &nbsp;·&nbsp;
  <a href="#install">Set up</a> &nbsp;·&nbsp;
  <a href="https://aayushgoel.dev/yap-fc">Website</a> &nbsp;·&nbsp;
  <a href="#how-it-works">How it works</a>
</p>

https://github.com/user-attachments/assets/460968dd-018b-4c70-84ae-5eba30eaa9d7

<p align="center">
  <sub>No video? <a href="https://aayushgoel.dev/assets/yap-fc-demo.mp4">Watch the 54 second demo</a></sub>
</p>

Claude rings your phone over a **free SIP account**, talks it through with you, and goes back to work. **No API key, no cloud voice, no per-minute bill.**

<details>
<summary><b>Screenshots</b></summary>

<p align="center">
  <img src="docs/features.png" width="820" alt="Hears only you, quiet hours, how often it calls, and voices">
</p>

<p align="center">
  <img src="docs/app.png" width="300" align="top" alt="yap-fc main screen">
  &nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/settings.png" width="300" align="top" alt="yap-fc settings">
</p>

</details>

<details>
<summary><b>Features</b></summary>

**yap-fc** (Yet Another Phone-bridge For Claude) makes Claude Code phone you. Agents that run for an hour stop to ask a question and you're not at the screen. A notification is easy to miss. A phone call isn't.

It's a small Rust tray app plus an MCP server. Speech runs on your machine, so no audio leaves it.

- **Waits for you to finish.** A pause to think doesn't cut you off.
- **Talk over it and it stops.** The call stays open.
- **Answers fast.** The opening line is ready before you pick up.
- **Only your voice counts.** Enroll once and a noisy office won't derail it.
- **Approve permissions by phone.** A stuck approval prompt rings you. Say yes or no, or ask a question and Claude explains.
- **You pick how often it calls.** Balanced, everything, only questions, only long tasks, or status updates.
- **Claude hears you while it works.** Say "call me back when it's done" mid-job and it gets it at once, through a small background watcher.
- **Claude's own questions are read out** with their options, and you answer by voice.
- **No dead air.** A short "one sec" keeps the line alive while Claude digs.
- **HD voice.** 16 kHz over G.722 when your SIP app supports it.
- **12 voices** with live preview, plus a pronunciation list for tricky words (`kubectl = cube control`).
- **Desktop notifications** for missed calls, dropped calls and updates. `YAPFC_NOTIFY=0` turns them off.
- **Office-safe.** Claude is told to keep calls short and never say project, client or repo names aloud.

</details>

<details>
<summary><b>yap-fc vs cloud voice agents</b></summary>

| | yap-fc | Typical cloud voice agent |
| --- | --- | --- |
| API keys | **None** | STT + TTS + LLM keys |
| Audio | **Stays on your machine** | Streamed to third parties |
| Cost | **Free, no minute cap** | Per-minute billing |
| Infra | **One installer** | Relay server, app or LiveKit |
| Who talks | **Claude, with the full session** | A second model relaying for it |

</details>

<a id="install"></a>

<details>
<summary><b>Install</b></summary>

<p align="center">
  <img src="docs/setup.svg" width="820" alt="Set up in 4 steps: install yap-fc, get a free account, sign in, connect Claude">
</p>

1. **Download** the installer from [Releases](https://github.com/Aayush-683/yap-fc/releases/latest): Windows `.exe` or `.msi`, macOS (Apple Silicon) `.dmg`, Linux `.AppImage` or `.deb`.
2. **Make a free phone account** at [subscribe.linphone.org](https://subscribe.linphone.org/). Install the **Linphone** app on your phone and sign in. Allow its notifications and exempt it from battery saving.
3. **Sign in to yap-fc** with the same SIP username and password. Leave the other fields at their defaults.
4. **Press Try calling me.** Your phone rings. The first launch downloads about 550 MB of speech models, so give it a minute.
5. **Press Teach it** (recommended): from a quiet room, repeat a few short phrases after Claude so other voices nearby are ignored.
6. **Press Connect** under the status (needs the `claude` CLI) and start a **new** Claude Code session.

yap-fc then lives in your tray and starts on login.

<details>
<summary><b>Troubleshooting and tips</b></summary>

- **Nothing rings?** Check that Linphone is signed in with the same account, that its notifications are allowed, and that yap-fc says "Ready. Claude can call you."
- **Want Claude to call more often?** Add this to `~/.claude/CLAUDE.md`: "If the yap-fc tools are available, phone me when a task finishes or when you need a decision, and start the watch monitor the call result tells you about."
- **HD voice:** turn on G.722 in your SIP app (Linphone: Settings > Calls > Audio codecs). yap-fc falls back to normal quality if it isn't on.
- **macOS asks for your password?** Enter it and click **Always Allow**. Expect it once after each update too, since the app isn't signed with a Developer ID yet.

</details>

<details>
<summary><b>Connect Claude Code manually</b></summary>

The **Connect to Claude Code** button runs this for you. To do it by hand, register the MCP server, pointing at the `yap-fc-mcp` file that ships with the app:

```bash
claude mcp add yap-fc --scope user -- "<path to yap-fc-mcp>"
```

Default paths:

- **Windows:** `%LOCALAPPDATA%\yap-fc\mcp\yap-fc-mcp.exe`
- **macOS:** `/Applications/yap-fc.app/Contents/Resources/mcp/yap-fc-mcp`
- **Linux:** `/usr/lib/yap-fc/mcp/yap-fc-mcp` for the `.deb`. An `.AppImage` unpacks to a temporary folder, so use the **Connect** button there, or copy `yap-fc-mcp` somewhere permanent first.

If the path doesn't exist on your machine, press **Connect** once and run `claude mcp get yap-fc` to see the real one.

Start a **new** Claude Code session afterwards. Check it with `claude mcp list`.

Or add it to `~/.claude.json` yourself:

```json
{
  "mcpServers": {
    "yap-fc": { "command": "<path to yap-fc-mcp>", "args": [] }
  }
}
```

**Hooks (optional).** These make phone approvals, the "you said something" watcher and the stop guard work. Add them to `~/.claude/settings.json`, with the same path (forward slashes on Windows):

```json
{
  "hooks": {
    "PostToolUse": [{ "hooks": [{ "type": "command", "command": "\"<path to yap-fc-mcp>\" hook post" }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "\"<path to yap-fc-mcp>\" hook stop" }] }],
    "PermissionRequest": [{ "hooks": [{ "type": "command", "command": "\"<path to yap-fc-mcp>\" hook permission", "timeout": 150 }] }]
  }
}
```

Without the hooks, Claude can still call you. To remove it, run `claude mcp remove yap-fc --scope user` and delete the three hook entries.

</details>

</details>

<a id="how-it-works"></a>

<details>
<summary><b>How it works</b></summary>

<p align="center">
  <img src="assets/readme/workflow.svg" width="100%" alt="Claude Code talks MCP to yap-fc-mcp, which talks to the tray app on 127.0.0.1, which rings your phone over SIP.">
</p>

- **`yap-fc-mcp`** gives Claude five tools: `call_start`, `converse`, `say`, `update`, `call_end`.
- **The tray app** holds the SIP registration and the speech models. It only listens on `127.0.0.1`, behind a per-install token.
- **Speech** runs through [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx): Whisper to listen, Kokoro to talk, Silero for voice detection, wespeaker to keep only your voice.

Pause calls from the window or the tray icon. While paused, Claude leaves a text update instead of ringing. You can also set quiet hours, which do the same on a daily schedule.

</details>

<details>
<summary><b>Build from source</b></summary>

Needs Rust stable. On Linux also: `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev libsecret-1-dev`.

```bash
cargo build --release --manifest-path engine/Cargo.toml --bin mcp
cd app && cargo build --release
```

To build installers: `cargo install tauri-cli --version "^2"`, copy `engine/target/release/mcp[.exe]` to `app/mcp/yap-fc-mcp[.exe]`, then `cd app && cargo tauri build --config tauri.ci.conf.json`. The [release workflow](.github/workflows/release.yml) does this on every `v*` tag.

Environment knobs: `YAPFC_MODELS` (models folder), `YAPFC_NOTIFY=0` (no desktop notifications), `YAPFC_FILLER=0` (no automatic "one sec" fillers), `YAPFC_PAUSE` (pause at commas and full stops, default `0.7`).

</details>

<a id="roadmap"></a>

<details>
<summary><b>Roadmap</b></summary>

- [ ] **More languages, coming soon:** pick a language in Settings and its speech model downloads on demand. English stays the default.
- [ ] **Incoming calls:** ring Claude from your phone to hand it a task. Needs a second SIP account, an allow-list so only you can ring it, and a headless Claude session started on answer.

**Already shipped**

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
- [X] Approve Claude Code permission prompts by phone, and Claude's own questions are read out

</details>

<p align="center">
  <a href="https://github.com/Aayush-683/yap-fc/releases/latest"><img src="https://img.shields.io/github/v/release/Aayush-683/yap-fc?color=e8894a&label=release" alt="Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-e8894a" alt="MIT license"></a>
  <a href="#how-it-works"><img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri-e8894a" alt="Rust and Tauri"></a>
  <a href="#install"><img src="https://img.shields.io/badge/Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-e8894a" alt="Platforms"></a>
  <a href="https://glama.ai/mcp/servers/Aayush-683/yap-fc"><img src="https://glama.ai/mcp/servers/Aayush-683/yap-fc/badges/score.svg" alt="Glama MCP score"></a>
</p>

<p align="center">
  <a href="CONTRIBUTING.md">Contributing</a> &nbsp;·&nbsp; <a href="https://aayushgoel.dev/support">Sponsor</a> (UPI or PayPal) &nbsp;·&nbsp; <a href="LICENSE">MIT</a> &nbsp;·&nbsp; <a href="https://glama.ai/mcp/servers/Aayush-683/yap-fc">Glama</a> &nbsp;·&nbsp; <a href="https://registry.modelcontextprotocol.io/v0/servers?search=yap-fc">MCP registry</a> &nbsp;·&nbsp; Made by <a href="https://aayushgoel.dev">Aayush Goel</a>
</p>
