<p align="center">
  <img src="assets/readme/hero.webp" width="100%" alt="yap-fc: Claude Code phones you.">
</p>

<p align="center">
  <a href="https://github.com/Aayush-683/yap-fc/releases/latest"><b>Download</b></a> &nbsp;·&nbsp;
  <a href="#install">Set up</a> &nbsp;·&nbsp;
  <a href="https://aayushgoel.dev/yap-fc">Website</a> &nbsp;·&nbsp;
  <a href="#how-it-works">How it works</a>
</p>

https://github.com/user-attachments/assets/7dd5d210-977a-4940-b7f7-c92dd3b63896

<p align="center">
  No video? <a href="https://aayushgoel.dev/assets/yap-fc-demo.mp4">Watch the one minute demo</a>
</p>

You start a long job and walk away. Twenty minutes later Claude has a question, and it sits in your terminal until you come back.

With yap-fc, Claude Code rings your real phone, talks it through with you, and goes back to work.

```text
● Bash(cargo build --release)
  ⎿ Finished `release` in 24m 08s

● yap-fc - call_start (text: "The next release is ready. Should I publish it?")
  ⎿ User replied: "Hold it. The tests are not done yet."

● yap-fc - say (text: "You're right. Running them now.")
● Bash(cargo test)
```

It's free and open source, with no API key and no per-minute bill. It works on Windows, macOS and Linux.

<details open>
<summary><h2>Features</h2></summary>

### It calls when it needs you

Claude phones you with a question, a permission prompt or a finished job. Talk over it and it stops. Say "call me when it's done" and it will.

<img src="assets/readme/talk.webp" width="100%" alt="Claude Code calls with a question in the terminal while the phone shows the conversation. Title: Talk over it. It stops.">

### It only hears you

Teach it your voice once, in about a minute, and a noisy office won't derail the call.

<img src="assets/readme/only-you.webp" width="100%" alt="The Only my voice switch in Settings turns a tangle of voices into one clean wave.">

### The AI runs on your machine

Parakeet listens and Kokoro talks, both locally. The only thing you sign up for is a free SIP account, which carries the call to your phone.

<img src="assets/readme/local.webp" width="100%" alt="Four local models: Parakeet, Kokoro, WeSpeaker and Silero.">

### It won't ring mid-meeting

When another app is using your mic, a Google Meet or a Zoom call for example, Claude leaves a text instead of calling. Muted still counts. Switch it off any time.

### You decide how often

Get a call for everything, only for questions, or only when a long job ends. Quiet hours turn calls into texts. Pick from 12 voices.

<img src="assets/readme/app.webp" width="100%" alt="The yap-fc window: ready to call, voice picker, and call settings.">

<details>
<summary>More features</summary>

Yet Another Phone-bridge For Claude is a small Rust tray app plus an MCP server. All speech recognition and voice generation runs on your machine.

- Claude hears you even mid-job, through a small background watcher.

- A short "one sec" keeps the line alive while Claude digs.

- HD voice (Opus, or G.722) when your SIP app supports it.

- 12 voices with live preview, and a pronunciation list (`kubectl = cube control`).

- Desktop notifications for missed calls, dropped calls and updates. `YAPFC_NOTIFY=0` turns them off.

- Claude keeps calls short and never says project, client or repo names aloud.

</details>

</details>

<a id="install"></a>

<details open>
<summary><h2>Install</h2></summary>

1. Install yap-fc from [Releases](https://github.com/Aayush-683/yap-fc/releases/latest): Windows `.exe` or `.msi`, macOS (Apple Silicon) `.dmg`, Linux `.AppImage` or `.deb`.

2. Get a free account from a SIP provider like Linphone, at [subscribe.linphone.org](https://subscribe.linphone.org/). Sign in to the Linphone app on your phone, allow its notifications and exempt it from battery saving.

3. Sign in to yap-fc with the same SIP username and password, leaving the other fields as they are (for another provider, set its domain under **Advanced**). Press **Try calling me**. The first launch downloads about 550 MB of speech models.

4. Press **Connect** (needs the `claude` CLI) and start a new Claude Code session.

Then press **Teach it** in a quiet room, so other voices are ignored. yap-fc lives in your tray and starts on login.

If it saves you a walk back to your desk, [a star](https://github.com/Aayush-683/yap-fc) helps other Claude Code users find it.

<details>
<summary>Troubleshooting and tips</summary>

- Nothing rings? Check that Linphone is signed in with the same account, that its notifications are allowed, and that yap-fc says "Ready. Claude can call you."
- Want Claude to call more often? Add this to `~/.claude/CLAUDE.md`: "If the yap-fc tools are available, phone me when a task finishes or when you need a decision, and start the watch monitor the call result tells you about."
- HD voice: turn on Opus (best) or G.722 in your SIP app (Linphone: Settings > Calls > Audio codecs). yap-fc falls back to normal quality if neither is on.
- macOS asks for your password? Enter it and click **Always Allow**. Expect it once after each update too, since the app isn't signed with a Developer ID yet.

</details>

<details>
<summary>Connect Claude Code manually</summary>

The **Connect to Claude Code** button runs this for you. To do it by hand, register the MCP server, pointing at the `yap-fc-mcp` file that ships with the app:

```bash
claude mcp add yap-fc --scope user -- "<path to yap-fc-mcp>"
```

Default paths:

- Windows: `%LOCALAPPDATA%\yap-fc\mcp\yap-fc-mcp.exe`
- macOS: `/Applications/yap-fc.app/Contents/Resources/mcp/yap-fc-mcp`
- Linux: `/usr/lib/yap-fc/mcp/yap-fc-mcp` for the `.deb`. An `.AppImage` unpacks to a temporary folder, so use the **Connect** button there, or copy `yap-fc-mcp` somewhere permanent first.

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

---

<details>
<summary>yap-fc vs cloud voice agents</summary>

| | yap-fc | Typical cloud voice agent |
| --- | --- | --- |
| API keys | **None** | STT + TTS + LLM keys |
| Speech AI | **Runs on your machine** | Runs on third-party servers |
| Cost | **Free, no minute cap** | Per-minute billing |
| Infra | **One installer** | Relay server, app or LiveKit |
| Who talks | **Claude, with the full session** | A second model relaying for it |

</details>

<a id="how-it-works"></a>

<details>
<summary>How it works</summary>

<p align="center">
  <img src="assets/readme/workflow.svg" width="100%" alt="Claude Code talks MCP to yap-fc-mcp, which talks to the tray app on 127.0.0.1, which rings your phone over SIP.">
</p>

- **`yap-fc-mcp`** gives Claude five tools: `call_start`, `converse`, `say`, `update`, `call_end`.
- **The tray app** holds the SIP registration and the speech models. It only listens on `127.0.0.1`, behind a per-install token.
- **Speech** runs through [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx): Parakeet to listen, Kokoro to talk, Silero for voice detection, wespeaker to keep only your voice.

Pause calls from the window or the tray icon. While paused, Claude leaves a text update instead of ringing. You can also set quiet hours, which do the same on a daily schedule.

</details>

<details>
<summary>Build from source</summary>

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
<summary>Roadmap</summary>

- [ ] **More languages, coming soon:** pick a language in Settings and its speech model downloads on demand. English stays the default.
- [ ] **Incoming calls:** ring Claude from your phone to hand it a task. Needs a second SIP account, an allow-list so only you can ring it, and a headless Claude session started on answer.

**Already shipped**

- [X] Claude calls you over a free SIP account, with Claude Code MCP tools
- [X] Speech recognition and voice run locally (Parakeet, Kokoro)
- [X] Barge-in, patient turn-taking, and "one sec" fillers
- [X] 12 voices with live preview and a pronunciation list
- [X] HD voice: Opus at 24 kHz or G.722 at 16 kHz, with automatic fallback to normal quality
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

<details>
<summary>Credits and legal</summary>

Calls in the default setup go through the free SIP service and apps from [Linphone](https://www.linphone.org/), made by [Belledonne Communications](https://www.belledonne-communications.com/). Thank you.

Linphone is © Belledonne Communications, and its apps are dual licensed under [GNU GPLv3](https://www.gnu.org/licenses/gpl-3.0.html) or a proprietary license. yap-fc does not include or redistribute any Linphone code; it talks to it over the standard SIP protocol.

yap-fc is an independent project, not affiliated with, sponsored or endorsed by Belledonne Communications. "Linphone" and any related marks belong to their owner. Your use of the Linphone service is subject to Belledonne Communications' own terms and privacy policy, and they may change or charge for it.

Speech recognition uses [Parakeet TDT-CTC 110M](https://huggingface.co/nvidia/parakeet-tdt_ctc-110m) by NVIDIA, licensed [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), downloaded in the int8 conversion published by [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx).

</details>

<p align="center">
  <a href="https://github.com/Aayush-683/yap-fc/releases/latest"><img src="https://img.shields.io/github/v/release/Aayush-683/yap-fc?color=e8894a&label=release" alt="Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-e8894a" alt="MIT license"></a>
  <a href="#how-it-works"><img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri-e8894a" alt="Rust and Tauri"></a>
  <a href="#install"><img src="https://img.shields.io/badge/Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-e8894a" alt="Platforms"></a>
  <a href="https://glama.ai/mcp/servers/Aayush-683/yap-fc"><img src="https://glama.ai/mcp/servers/Aayush-683/yap-fc/badges/score.svg" alt="Glama MCP score"></a>
</p>

<p align="center">
  <a href="CONTRIBUTING.md">Contributing</a> &nbsp;·&nbsp; <a href="LICENSE">MIT</a> &nbsp;·&nbsp; <a href="https://glama.ai/mcp/servers/Aayush-683/yap-fc">Glama</a> &nbsp;·&nbsp; <a href="https://registry.modelcontextprotocol.io/v0/servers?search=yap-fc">MCP registry</a>
</p>
