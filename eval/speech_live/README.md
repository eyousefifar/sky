# Live speech fixtures (TTS-generated, not human-mic)

`eval/speech_live/` holds 10 EN + 10 FA **real audio** command clips for live ASR/TTS
sanity checks. They are **TTS-generated** command utterances (not human microphone
recordings): use them to verify engine wiring, latency, and TTS→ASR roundtrip
intelligibility; use human-recorded clips before claiming real microphone accuracy.
The deterministic synthetic pipeline fixtures in `eval/speech/` are unchanged.

## Provenance

Generated 2026-12-16 on the Linux dev box from the 10 EN + 10 FA command sentences in
`eval/speech_manifest.jsonl` using the local speech assets:

- `en_00.wav` … `en_09.wav`: Kokoro-82M via Kokoros HTTP (`koko` `v1.0` ONNX + voices,
  voice `af_heart`, `--lan en-us`), saved as 24 kHz mono WAV.
- `fa_00.wav` … `fa_09.wav`: Cilla Lite JSON-lines sidecar (`speak_cilla.py`,
  `prompts/voice1.wav`, out-file protocol), saved as 24 kHz mono WAV.

All 20 clips are distinct, small PCM WAV files (~48–90 KB each, ~1.4 MB total including
manifest). No weights or secrets are included.

## Manifest

`manifest.jsonl` has one JSON object per line, same schema as `eval/speech_manifest.jsonl`:

```json
{"clip":"eval/speech_live/en_00.wav","command":"scroll down","expected_route":"fast","language":"en","transcript":"scroll down"}
```

`clip` is repository-relative; expect one of `en`/`fa` for `language`, and match the
recognized text against `transcript`/`command` after case/punctuation normalization.

## Running the live ASR benchmark

The ignored test `config::tests::live_asr_manifest_bakeoff` reads
`SKY_SPEECH_LIVE_MANIFEST` (default: `eval/speech_live/manifest.jsonl`; legacy
`SKY_SPEECH_ASR_MANIFEST` still accepted), runs the configured ASR engine on each clip
with its language lock, and prints per-clip CER/exact + per-language summary. It does not
fake success: engine errors fail the test.

`run_live_speech.sh` prints the exact machine-specific command blocks used for the
2026-12-16 bakeoff (Kokoros HTTP EN TTS, Cilla Lite JSONL FA TTS, faster-whisper JSONL
ASR, Parakeet HTTP EN candidate, cpal smoke) with loopback ports and cleanup traps. It
is a command reference only: it executes nothing unless you copy/run the printed blocks.
No servers/sidecars are left running.

## Prior measured baseline (2026-12-16, RTX 3080 Laptop 8 GB)

- Kokoros EN TTS: 10/10 clips, first 485 ms, warm mean 269 ms (median 271 ms).
- Cilla FA TTS: 10/10 clips, first 3317 ms (load), warm mean 309 ms (median 300 ms).
- faster-whisper large-v3-turbo JSONL ASR: EN 10/10 exact CER 0.0 (warm 168–172 ms,
  first ~4.2 s load); FA 0/10 exact, mean CER ~0.43 on this TTS roundtrip.
- Parakeet HTTP EN (English-only candidate): 10/10 exact CER 0.0, 64–118 ms.
- cpal capture/playback ignored smoke tests passed; all started processes cleanly stopped.

Optional Cilla prompt comparison (same day, separate `/tmp/opencode/speech-live-voice2/`
artifacts, not committed): changing Cilla to `--voice prompts/voice2.wav` improved FA
faster-whisper roundtrip to 2/10 exact / mean CER 0.284 (from 0/10 / ~0.43), with TTS warm
latency ~177–462 ms; voice2 remains preferred for listening/OQ-MODEL-4 follow-up.
