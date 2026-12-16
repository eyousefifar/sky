#!/usr/bin/env bash
# Exact command reference for the 2026-12-16 live speech bakeoff.
#
# This file is documentation/commands only: running it prints the commands and
# changes nothing (no servers or sidecars are started). Copy/paste the block you
# need from repository root; every server block includes a cleanup trap.
set -euo pipefail

cat <<'EOF'
# ---- Common (run from repository root) ----
cd /home/sixpath/Codes/opensky-local
mkdir -p /tmp/opencode/speech-live/clips /tmp/opencode/speech-live/logs

# ---- Kokoros HTTP EN TTS (loopback :3010) + generate live fixture corpus ----
source /home/sixpath/Apps/hinata-voice/koko-env.sh
PORT=3010
LOG=/tmp/opencode/speech-live/logs/koko.log
/home/sixpath/Apps/hinata-voice/Kokoros/target/release/koko \
  --model /home/sixpath/Apps/hinata-voice/Kokoros/checkpoints/kokoro-v1.0.onnx \
  --data /home/sixpath/Apps/hinata-voice/Kokoros/data/voices-v1.0.bin \
  --lan en-us openai --ip 127.0.0.1 --port $PORT >"$LOG" 2>&1 &
KOKO_PID=$!
cleanup() { kill "$KOKO_PID" 2>/dev/null || true; wait "$KOKO_PID" 2>/dev/null || true; }
trap cleanup EXIT
for i in $(seq 1 80); do
  curl -fsS "http://127.0.0.1:$PORT/v1/audio/voices" >/dev/null 2>&1 && break
  sleep 0.5
done

# Cilla Lite JSONL FA TTS uses out_dir + long timeout; ~/hf_access_token present.
SKY_LIVE=1 \
SKY_SPEECH_BAKEOFF_DIR=/tmp/opencode/speech-live/clips \
SKY_SPEECH_ASR_ENGINE=http \
SKY_SPEECH_ASR_URL=http://127.0.0.1:9/inference \
SKY_SPEECH_TTS_EN_ENGINE=http \
SKY_SPEECH_TTS_EN_URL="http://127.0.0.1:$PORT/v1/audio/speech" \
SKY_SPEECH_TTS_EN_MODEL=kokoro \
SKY_SPEECH_TTS_EN_VOICE=af_heart \
SKY_SPEECH_TTS_EN_TIMEOUT_MS=60000 \
SKY_SPEECH_TTS_FA_ENGINE=jsonl \
SKY_SPEECH_TTS_FA_PROGRAM=/home/sixpath/Codes/hinata/app/sidecars/tts-cilla/.venv/bin/python \
SKY_SPEECH_TTS_FA_ARGS="speak_cilla.py --serve --model-dir /home/sixpath/Codes/hinata/app/sidecars/tts-cilla/model --voice prompts/voice1.wav" \
SKY_SPEECH_TTS_FA_CWD=/home/sixpath/Codes/hinata/app/sidecars/tts-cilla \
SKY_SPEECH_TTS_FA_MODEL=/home/sixpath/Codes/hinata/app/sidecars/tts-cilla/model \
SKY_SPEECH_TTS_FA_OUT_DIR=/tmp/opencode/speech-live/cilla-out \
SKY_SPEECH_TTS_FA_TIMEOUT_MS=180000 \
cargo test -p sky-speech config::tests::live_tts_generate_bakeoff_corpus -- --ignored --nocapture

# TTS router + sidecar no-orphan smoke (same env block, drop corpus vars):
SKY_LIVE=1 \
SKY_SPEECH_ASR_ENGINE=http \
SKY_SPEECH_ASR_URL=http://127.0.0.1:9/inference \
SKY_SPEECH_TTS_EN_ENGINE=http \
SKY_SPEECH_TTS_EN_URL="http://127.0.0.1:$PORT/v1/audio/speech" \
SKY_SPEECH_TTS_EN_MODEL=kokoro \
SKY_SPEECH_TTS_EN_VOICE=af_heart \
SKY_SPEECH_TTS_FA_ENGINE=jsonl \
SKY_SPEECH_TTS_FA_PROGRAM=/home/sixpath/Codes/hinata/app/sidecars/tts-cilla/.venv/bin/python \
SKY_SPEECH_TTS_FA_ARGS="speak_cilla.py --serve --model-dir /home/sixpath/Codes/hinata/app/sidecars/tts-cilla/model --voice prompts/voice1.wav" \
SKY_SPEECH_TTS_FA_CWD=/home/sixpath/Codes/hinata/app/sidecars/tts-cilla \
SKY_SPEECH_TTS_FA_MODEL=/home/sixpath/Codes/hinata/app/sidecars/tts-cilla/model \
SKY_SPEECH_TTS_FA_OUT_DIR=/tmp/opencode/speech-live/cilla-out-smoke \
SKY_SPEECH_TTS_FA_TIMEOUT_MS=180000 \
cargo test -p sky-speech config::tests::live_tts_router_smoke_and_sidecar_cleanup -- --ignored --nocapture
cleanup
trap - EXIT

# ---- faster-whisper large-v3-turbo JSONL ASR on repo live fixtures ----
# (sidecar is spawned/reaped by the adapter; no server to start)
SKY_LIVE=1 \
SKY_SPEECH_ASR_ENGINE=jsonl \
SKY_SPEECH_ASR_PROGRAM=/home/sixpath/Codes/hinata/app/sidecars/stt-whisper/.venv/bin/python \
SKY_SPEECH_ASR_ARGS="transcribe_whisper.py --serve --model large-v3-turbo" \
SKY_SPEECH_ASR_CWD=/home/sixpath/Codes/hinata/app/sidecars/stt-whisper \
SKY_SPEECH_ASR_TIMEOUT_MS=180000 \
SKY_SPEECH_LIVE_MANIFEST=eval/speech_live/manifest.jsonl \
SKY_SPEECH_TTS_EN_ENGINE=http \
SKY_SPEECH_TTS_EN_URL=http://127.0.0.1:9/v1/audio/speech \
SKY_SPEECH_TTS_FA_ENGINE=http \
SKY_SPEECH_TTS_FA_URL=http://127.0.0.1:9/v1/audio/speech \
cargo test -p sky-speech config::tests::live_asr_manifest_bakeoff -- --ignored --nocapture

# ---- Parakeet HTTP EN candidate (English-only; loopback :8097) ----
python3 - <<'PY'
import json
src='eval/speech_live/manifest.jsonl'
dst='/tmp/opencode/speech-live/manifest_en.jsonl'
out=[]
for line in open(src, encoding='utf-8'):
    r=json.loads(line)
    if r['language']=='en':
        out.append(line.strip())
open(dst,'w',encoding='utf-8').write('\n'.join(out)+'\n')
PY
PORT=8097
LOG=/tmp/opencode/speech-live/logs/parakeet_server.log
/home/sixpath/Apps/hinata-voice/parakeet.cpp/build/examples/server/parakeet-server \
  --model /home/sixpath/Apps/hinata-voice/tdt-0.6b-v2-q8_0.gguf \
  --host 127.0.0.1 --port $PORT >"$LOG" 2>&1 &
PARA_PID=$!
cleanup() { kill "$PARA_PID" 2>/dev/null || true; wait "$PARA_PID" 2>/dev/null || true; }
trap cleanup EXIT
for i in $(seq 1 80); do
  code=$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/" 2>/dev/null || true)
  [ -n "$code" ] && [ "$code" != "000" ] && break
  sleep 0.25
done
SKY_LIVE=1 \
SKY_SPEECH_ASR_ENGINE=http \
SKY_SPEECH_ASR_URL="http://127.0.0.1:$PORT/v1/audio/transcriptions" \
SKY_SPEECH_ASR_MODEL=parakeet \
SKY_SPEECH_ASR_TIMEOUT_MS=60000 \
SKY_SPEECH_LIVE_MANIFEST=/tmp/opencode/speech-live/manifest_en.jsonl \
SKY_SPEECH_TTS_EN_ENGINE=http \
SKY_SPEECH_TTS_EN_URL=http://127.0.0.1:9/v1/audio/speech \
SKY_SPEECH_TTS_FA_ENGINE=http \
SKY_SPEECH_TTS_FA_URL=http://127.0.0.1:9/v1/audio/speech \
cargo test -p sky-speech config::tests::live_asr_manifest_bakeoff -- --ignored --nocapture
cleanup
trap - EXIT

# ---- cpal device smoke (ignored live tests) ----
cargo test -p sky-speech audio::tests::live_cpal_capture_smoke -- --ignored --nocapture
cargo test -p sky-speech audio::tests::live_cpal_playback_smoke -- --ignored --nocapture

# ---- Verify no leftover processes from the blocks above ----
sleep 0.3
pgrep -af 'speak_cilla.py|transcribe_whisper.py|parakeet-server' | grep -v pgrep || echo "no speech sidecars left"
EOF
