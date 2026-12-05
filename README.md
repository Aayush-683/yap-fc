# yap-fc

**Yet Another Phone-bridge For Claude.** Claude Code phones you, holds a real two-way voice conversation about the decision it needs, and goes back to work.

Speech recognition (Whisper) and the voice (Kokoro) run on your machine. The call goes over a free SIP account, so there is no per-minute bill and no audio goes to a speech API.

## How it works

```
Claude Code ──MCP──▶ yap-fc-mcp ──HTTP (127.0.0.1)──▶ yap-fc tray app ──SIP/SRTP──▶ your phone
                                                       Whisper + Kokoro, local
```

- The tray app starts at login, holds the SIP registration and the speech models.
- `yap-fc-mcp` gives Claude four tools: `call_start`, `converse`, `say`, `call_end`.
- If you talk while Claude is thinking, your words are kept. If you talk over it, it stops.
- Claude says a short filler ("one sec") while it digs, so the line is never silent.

## Install

1. Download the installer for your OS from Releases and run it.
2. Create a free SIP account at [linphone.org](https://subscribe.linphone.org/) and install the Linphone app on your phone.
3. Open yap-fc, sign in with the SIP username and password, then press **Try calling me**.
4. Press **Connect to Claude Code** (needs the `claude` CLI), then start a new Claude Code session.

First start downloads about 500 MB of speech models into your app data folder and then takes about a minute to load the voice.

## Build from source

Needs Rust stable. On Linux also: `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev libsecret-1-dev`.

```
cargo build --release --manifest-path engine/Cargo.toml --bin mcp
cd app && cargo build --release
```

Installers: `cargo install tauri-cli --version "^2"`, copy `engine/target/release/mcp[.exe]` to `app/mcp/yap-fc-mcp[.exe]`, then `cd app && cargo tauri build --config tauri.ci.conf.json`. The release workflow does exactly this.

## Settings

Voice, barge-in, soft (phone-band) audio, start on login and the models folder are in the app. Environment knobs: `YAPFC_MODELS` (models folder), `YAPFC_FILLER=0` (turn off auto fillers).

## Status

Windows is tested end to end. macOS and Linux compile in CI but have had no live call test yet.

## License

MIT. See `LICENSE`.
