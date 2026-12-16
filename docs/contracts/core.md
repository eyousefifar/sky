# Contract: core (`sky-core`)

Normative domain rules. Source of truth for action/schema/validator is
`crates/sky-core/src/action.rs`; parser `parser.rs`; session `session.rs`; settings/
manifests `config.rs`. IDs `R-CORE-*` are referenced by `ROADMAP.md` and tests.

## R-CORE-1 Action schema (14 actions)

Coordinates are finite numbers `0..=1000` on each axis, origin top-left, relative to the
primary display. All model/action text is UTF-8, non-empty where required, ≤ 5000 chars
(`MAX_TEXT_CHARS`). Unknown actions/fields/missing fields/wrong types are rejected by
`Action::from_value`; `validate_action` re-checks invariants.

| action | fields | validation |
|---|---|---|
| `open` | `text` | known app allowlist via `canonical_app` (aliases: safari/web browser/default browser→browser, google chrome→chrome, finder/file explorer/file manager→files, system settings/system preferences→settings, photo booth→camera, apple music→music, text edit→textedit; allowlist: desktop, downloads, documents, pictures, videos, calendar, mail, calculator, notes, files, browser, settings, music, camera, spotify, chrome, slack, textedit, notepad) |
| `move` | `x`,`y` | both finite 0..1000 |
| `click`, `double_click`, `right_click` | `x?`,`y?` | both present or both absent; if present 0..1000; absent = pointer position |
| `scroll` | `dy` integer | `-3000..=3000` |
| `press` | `text` | chord grammar: optional modifiers (`primary|ctrl|alt|shift|meta`, ≤4) + `+` + key (`a-z`,`0-9`,`,./=[]-`, named keys `space enter tab escape backspace delete home end left right up down pageup pagedown`, or `f1..f12`) |
| `type` | `text` | non-empty, ≤5000 chars |
| `label` | `text`,`x?`,`y?` | text non-empty ≤5000; default anchor `(500,400)`; coords 0..1000 |
| `box`, `line` | `x,y,w,h`,`text?` | x,y 0..1000; w,h > 0; x+w ≤1000, y+h ≤1000; optional text non-empty ≤5000 |
| `copy_region` | `x,y,w,h` | same region bounds; captures screen (clipboard/host hook) |
| `record` | `seconds` integer | `1..=15`; requires `record_enabled` |
| `wait` | `seconds` number | finite `0..=10` |

`mutates(action)` = click/double/right/type/press/scroll/open/record. Labels/box/line are
overlay-only; wait/copy_region do not mutate app state.

`MAX_STEPS = 8`: batches must contain `1..=8` validated actions. Canonical model reply
shape: JSON object with `answer` (≤ `MAX_ANSWER_CHARS=2000`) and/or `steps`, a steps-only
object, or a bare action array; at least one of `answer`/`steps` is required; unknown
top-level or steps-object fields are rejected. Empty/missing steps mean answer-only.
Point reply: JSON array `[x, y]` numbers 0..1000. Tool-call IDs are **not** part of the
v1 schema (do not require/reject IDs); duplicate-ID rules from older docs are removed.

JSON schemas exposed to models live in `action_json_schema()` / `point_json_schema()`:
closed per-action branches (required fields, paired click coords, coordinate/region
bounds, `open` app enum, record integer 1..15, wait 0..10, non-empty/max text, batch
1..8) and must stay compatible with `Action::from_value`/`validate_steps`. Region-sum
and chord-grammar validation remain Rust-validator checks not fully expressible in JSON
schema. Known exception: `ChatModelAdapter` omits generic `json_schema` only for an
`lfm*` model with the point-array schema because the LFM native template returned invalid
coords with it; LFM object action schemas still use constrained decoding (see
`docs/contracts/model.md`).

## R-CORE-2 Deterministic parser (`LocalCommandParser`)

- Pure Rust, multilingual EN+FA phrase tables; prefix stripping (`hey sky`, `can you`,
  `please`, etc.); literal `type <text>` / `label <text>` preserve content after the first
  separator; stop/cancel phrases map to `LocalCommand::Stop`.
- Commands cover at least the v1 set: scroll up/down (integer or phrase amounts), `a little
  more`, page up/down, arrows, click/double/right-click at pointer, open allowlisted
  app/folder, type/label literal, press chords, tabs (new/next/prev/last/numbered/reopen),
  zoom, address bar, find, copy/paste/select all, screenshot (`CopyRegion` full screen),
  record (opt-in), stop. Platform default modifier is `primary`; shortcuts map per platform
  (`mac` selects Cmd chords where defined).
- `match_command(input, language)` returns `Option<LocalCommand>`; `completed(action)` records
  the last successful scroll direction/time. `"a little more"`/equivalent is a one-shot
  follow-up consumed on that call: allowed only within 15 s after a successful non-zero
  scroll, produces `Scroll { dy: direction * 200 }`. Any other completed command clears it.
- Parser never performs I/O, model calls, or screenshots. Unmatched input returns `None`
  and falls through to routing.

## R-CORE-3 Routing

`sky_agent::route(parser, input, language)` order: deterministic `Fast(LocalCommand)` →
`Point(PointTarget)` (`point to …`, `highlight …`, Persian equivalents) → `AskAct` when
`looks_like_screen_task` (UI/desktop keywords EN/FA) → `Chat`. Fast always wins. Route
labels: `fast`, `point`, `ask_act`, `chat`.

## R-CORE-4 Session epoch

`Session` wraps atomic `u64` starting at 1. `bump()` returns new epoch; `guard()` captures
current epoch; `EpochGuard::check()` returns `Err(SkyError::Cancelled)` if epoch changed.
Every turn/async step re-checks before side effects; late results are dropped. Bump on:
Stop/Esc, barge-in, new submission, user takeover, app hide, model/profile switch. No
idle-timeout bump is defined in v1 (do not invent one without an open-question decision).

## R-CORE-5 Fast-path trust & approval policy

Model-proposed actions requiring local approval (`needs_review`): click/double/right,
`type`, `press` unless `is_safe_key` (tab, shift+tab, escape, arrows, home/end/pageup/
pagedown, ctrl+tab, ctrl+shift+tab, `primary+l|f|t|a|=|-|1..9`), `copy_region`, `record`,
`open`. Safe/non-mutating actions (`move`, `scroll`, `label`, `box`, `line`, `wait`,
safe chords) execute without review after validation.

Explicit local fast-path commands (only from the user's own typed/transcribed input, never
model output) trusted without approval (`is_fast_path_trusted`): valid `scroll`, `move`,
`click`/`double_click`/`right_click`, `press`, `type`, `label`, `wait`, allowlisted `open`,
full-screen `copy_region` (0,0,1000,1000). `box`/`line`/partial `copy_region`/`record` are
not trusted by that predicate; explicit `record` runs only when `record_enabled` (and is
otherwise rejected). Model-proposed risky actions (including `record`) always require
review. Model route can never use the fast-path trust path.

Approval guard (in `sky-agent`, contract `R-AGENT-*`): one pending action at a time,
monotonic `id`, default timeout 45,000 ms (`DEFAULT_APPROVAL_TIMEOUT_MS`), window change
cancels, `Allow once` consumes exactly once, Cancel/Timeout deny, model output has no
approval fields.

## R-CORE-6 Settings & manifest schema

Settings JSON path: `$SKY_CONFIG_DIR/settings.json` if set, else
`${XDG_CONFIG_HOME:-$HOME/.config}/sky/settings.json`; unknown fields rejected:
`model_profile` default `"linux_fast"`, `language` (`auto|en|fa`, default auto),
`appearance` (`system|light|dark`, default `system`), `reduced_motion` false, `pointer_mode`
(`sensitive|standard|controller`, default `sensitive` 5 px action / 6 px wait consistently
across `PointerMode`/`Settings`/`AgentSettings`), `share_control_names`
false, `tts_enabled` true, `record_enabled` false, `onboarding_done` false, `window_x/y`
optional, `logs_enabled` true. Atomic save via temp+rename.

`models.toml` (schema 1, embedded in binary, parsed with `deny_unknown_fields`; extra
strictness for active manifest enforced by `scripts/check-docs.sh` + `manifest_for`):
- top-level `schema = 1`, optional `updated` date string, `[serving]` (`runtime`,
  `default_flags`, `notes`).
- `[models.<id>]` required `title`, `role` (`vision|text|omni|speech`), `license`;
  `hf_repo`; `files` list (`name`, `size_mib`, exact `size_bytes` u64 > 0,
  `role` model/mmproj/draft/mtp, optional `repo`, optional `sha256` 64 hex).
  Optional metadata: `alt_files`, `params`, `context`, `languages`, `vendor_claims`,
  `notes`, `mlx_alt`, `gguf_alt`, `vision_caveat`, `role_in_stack`. Vision/omni models
  must include an mmproj file. Active profile files in the repository manifest require
  exact `sha256` (checked by check-docs and `manifest_for`).
- `[speech.asr.<id>]` / `[speech.tts.<id>]` catalog metadata (`title` required; runtime/
  params/license/languages/measured/notes optional).
- `[profiles.<id>]` v1 uses single concrete `model` id (multi-model `models` legacy field
  is not used and rejected by check-docs), `speech_asr`, `speech_tts_en`, `speech_tts_fa`,
  `machine`/`intent`/`notes`/`estimated_vram_gib`/`estimated_memory_gib`; must resolve to
  a known model id. Parser validates sha/size format when present; check-docs validates
  single model/speech IDs and hash presence for active files. Changes require measured
  evidence/checksum update in the same change.

## R-CORE-7 Pure-core boundary

`sky-core` owns pure domain logic and typed config parsing. File/env persistence lives in
`config.rs` (`Settings::load/save`, `ModelsConfig::load`, config/cache paths) as a
documented exception; no network, GUI, audio, process, or OS input side effects belong in
`sky-core`.
