# Reference archive (non-normative)

This directory contains supporting evidence: research notes, vendor claims, alternatives
evaluated, prior-art teardown, and upstream Opensky analysis.

**It is not a specification.** Nothing here is a requirement. Do not copy model choices,
thresholds, interfaces, or "must" statements from these files into implementation or
normative docs. The normative sources are:

- `GOAL.md` — product intent/hard constraints
- `docs/contracts/*` — engineering contracts
- `docs/acceptance.md` — gates, clocks, fixtures
- `docs/decisions.md` — locked decisions
- `models.toml` — active pinned model/speech profiles
- `ROADMAP.md` — work order; `STATE.md` — observed truth

Research files were written before/while the implementation evolved on 2026-12-16; some
numbers and recommendations are stale or vendor claims. When evidence is needed for a new
decision, re-measure on the target machine and update `STATE.md`/`docs/acceptance.md`.

Contents:
- `research/01-hardware.md` — machine facts/probe notes
- `research/02-models.md` — model landscape (alternatives/claims)
- `research/03-speech.md` — speech/ASR/TTS candidates and endpointing notes
- `research/04-gpui.md` — GPUI 0.3 notes/ecosystem/gaps
- `research/05-desktop-control.md` — portal/X11/AT-SPI/macOS research
- `research/06-optimizations.md` — optimization candidates/evidence
- `prior-art.md` — hinata retrospective and related projects
- `upstream-opensky.md` — Opensky teardown/attribution notes
