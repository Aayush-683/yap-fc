# Contributing to yap-fc

Thanks for helping. Bug reports, fixes, docs and ideas are all welcome.

## Quick start

1. Fork and clone the repo.
2. Install [Rust](https://rustup.rs). On Linux, also install the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).
3. Build the engine, then the app:

   ```
   cargo build --release --manifest-path engine/Cargo.toml --bin mcp
   cd app && cargo build --release
   ```

   Full details, including installers, are in [Build from source](README.md#build-from-source).
4. Run the engine tests: `cargo test --manifest-path engine/Cargo.toml`.

The first run downloads about 550 MB of speech models.

## Layout

- `engine/`: SIP, speech-to-text, text-to-speech, the MCP server.
- `app/`: the Tauri tray app. The UI is a single file, `app/ui/index.html`. Open it in a browser to preview it with a fake backend.
- `docs/`: README images and videos.

## Pull requests

- Keep each PR to one change. Small is easier to review.
- Say what you changed and why. For a bug, say how you reproduced it.
- Match the style of the code around your change. No unrelated cleanup.
- Add or update a test when you change engine logic.
- Run `cargo fmt` and `cargo clippy` before pushing.
- Changed the UI? Attach a screenshot.

## Reporting bugs

Open an issue with your OS, yap-fc version (bottom of the main screen), what you expected and what happened. Logs help. Remove your SIP username and password first.

## Ideas

Open an issue before starting anything big, so we can agree on the approach first. The [roadmap](README.md#roadmap) lists what is planned.

## License

By contributing you agree your work is released under the [MIT License](LICENSE).
