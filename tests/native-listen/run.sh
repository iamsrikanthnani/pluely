#!/usr/bin/env bash
# End-to-end test of the live speech workers (src-tauri/src/stt_catalog.rs and stt_parakeet.rs) against REAL
# models: one utterance, back-to-back utterances (no bleed), forced overload (bounded queue + refused-tail refill),
# discarded noise, and "not live". macOS only (uses `say`). Downloads one 50 MB model on first run.
# The Parakeet part runs only if its models are installed (AI & Speech > Speech > Parakeet).
set -euo pipefail
# Find a Rust toolchain even when cargo is not on PATH (rustup keeps toolchains under ~/.rustup)
command -v cargo >/dev/null 2>&1 || for d in "$HOME"/.cargo/bin "$HOME"/.rustup/toolchains/*/bin; do [ -x "$d/cargo" ] && PATH="$d:$PATH" && break; done
command -v cargo >/dev/null 2>&1 || { echo "cargo not found: install Rust (https://rustup.rs)"; exit 1; }
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SRC="$ROOT/src-tauri/src"
W="${PLUELY_TEST_DIR:-/tmp/pluely-native-listen}"
mkdir -p "$W/src"
cp "$ROOT/tests/native-listen/Cargo.toml.txt" "$W/Cargo.toml"
cp "$ROOT/tests/native-listen/main.rs" "$W/src/main.rs"
cp "$SRC/queue_gate.rs" "$SRC/stt_catalog.json" "$W/src/"
# the real sources, with the app handle type swapped for Tauri's mock runtime
sed 's/^use tauri::{AppHandle, Emitter};/use tauri::Emitter;\ntype AppHandle = tauri::AppHandle<tauri::test::MockRuntime>;/' "$SRC/stt_local.rs" > "$W/src/stt_local.rs"
for f in stt_catalog stt_parakeet; do
  sed 's/^use tauri::{AppHandle, Emitter, Manager};/use tauri::{Emitter, Manager};\ntype AppHandle = tauri::AppHandle<tauri::test::MockRuntime>;/' "$SRC/$f.rs" > "$W/src/$f.rs"
done
# test assets: the Moonshine streaming model (SHA-256 checked) and two spoken sentences at 44.1 kHz
read -r URL FN SHA < <(python3 -I - "$SRC/stt_catalog.json" <<'PY'
import json, sys
m = [x for x in json.load(open(sys.argv[1])) if x['id'] == 'moonshine-streaming-tiny'][0]; f = m['files']['Q8_0']
print(f"https://huggingface.co/{m['repository']}/resolve/{m['revision']}/{f['filename']}", f['filename'], f['sha256'])
PY
)
[ -f "$W/$FN" ] || curl -sfL -o "$W/$FN" "$URL"
[ "$(shasum -a 256 "$W/$FN" | cut -d' ' -f1)" = "$SHA" ] || { echo "model checksum mismatch"; exit 1; }
[ -f "$W/a44.wav" ] || { say -v Samantha -o "$W/a.aiff" "Hello, this is a test of the local transcription system. The quick brown fox jumps over the lazy dog." && afconvert -f WAVE -d LEI16@44100 -c 1 "$W/a.aiff" "$W/a44.wav"; }
[ -f "$W/b44.wav" ] || { say -v Samantha -o "$W/b.aiff" "Please schedule the meeting for Tuesday at three in the afternoon." && afconvert -f WAVE -d LEI16@44100 -c 1 "$W/b.aiff" "$W/b44.wav"; }
(cd "$W" && cargo build --release)
"$W/target/release/probe4" catalog "$W"
PK="$HOME/Library/Application Support/com.pluely.localdev/models/parakeet-multitalker/sortformer.onnx"
if [ -f "$PK" ]; then "$W/target/release/probe4" parakeet "$W"; else echo "(skipping Parakeet: models not installed)"; fi
