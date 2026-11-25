# Local build notes (fork additions)

This fork adds, on top of Pluely:

- **Local STT** (fully offline): Whisper (`whisper-rs`) and NVIDIA Parakeet multitalker streaming (`parakeet-rs`).
  Models download on first use into the app data dir (`models/`). Parakeet is ~1.1 GB.
- **Live streaming transcript** while recording (Parakeet only; shown as "Live:" in the system-audio window).
- **Claude Code CLI as the LLM** ("Claude Code CLI" AI provider): runs your own logged-in `claude` CLI
  (`brew install --cask claude-code`, then run `claude` once to log in). Set `MODEL` (e.g. `sonnet`).

## Building on macOS without full Xcode

`cidre` runs `xcodebuild` to compile a few Objective-C helpers. With only the Command Line Tools, put the
stand-in script on PATH for the build:

```bash
PATH="$PWD/scripts/xcodebuild-shim:$PATH" npm run tauri build -- --debug --bundles app \
  --config '{"identifier":"com.pluely.localdev","bundle":{"createUpdaterArtifacts":false}}'
```

Use a different `identifier` than a released Pluely so the app does not open its (newer) database.
Grant "System Audio Recording" to the built app when macOS asks.

## Status

Verified on real audio (synthetic sentence): Whisper base.en and Parakeet transcribe correctly.
Not verified: live capture end to end, Claude CLI inside the GUI app, Windows/Linux builds.
Licence: GPL-3.0 (inherited from Pluely).
