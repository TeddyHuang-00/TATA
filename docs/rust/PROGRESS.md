# Rust rewrite — progress log

Plan: [PLAN.md](PLAN.md). Branch: `rust`. Newest entries first within each phase.

| Phase | Scope | Status |
|---|---|---|
| 0 | Workspace scaffold, CI, GUI spike (Ely + GPUI Kit on gpui-pre 0.3.14) | ✅ done |
| 1 | tata-core: config, rubric, aliases, scoring, SQLite store | ✅ done |
| 2 | tata-canvas: client + fetch | ✅ done (publish moves to phase 7) |
| 3 | tata-convert: ipynb/html/office/pdf → md, screenshots | ✅ done |
| 4 | tata-llm + tata-pipeline + CLI | next |
| 5 | tata-app core UX: onboarding, shell, assignment page, review, settings | not started |
| 6 | tata-plagiarism + view | not started |
| 7 | exam, publish, analyze, rubric gen, library editors | not started |
| 8 | packaging (cargo-dist), docs, remove Python | not started |

## Phase 0 — done

- 2026-11-28 — CI (`.github/workflows/rust.yml`: fmt, clippy `-D warnings`, test on Linux/macOS/Windows + cargo-deny), `deny.toml`, `rust-toolchain.toml` (1.100.1), `just rs-check` / `just gui`.
  - deny: `unmaintained = "workspace"` because gpui drags in unmaintained transitive crates (zbus bits, rustybuzz, ttf-parser, paste, instant) we cannot replace.
- 2026-11-28 — Workspace + `tata-app` spike (`tata-gui` binary). **Ely (git rev `0f9d1c7`) + GPUI Kit 0.11 build together on gpui-pre 0.3.14** and render on Linux/niri/Vulkan. Depend on individual Ely crates (`ely-core` now), not the `ely-gpui-component` umbrella, which drags in ~30 crates. Debug profile builds deps at `opt-level = 2` (gpui is too slow unoptimized). Clean debug build ≈ 1.5 min.
- 2026-11-28 — Plan approved; docs/rust/ created.

## Phase 1 — done

`crates/tata-core`, 47 tests, no GUI deps.

| Module | Replaces (Python) | Notes |
|---|---|---|
| `rubric` | `rubric.py`, criterion math in `scoring.py` | Rating levels are typed indices (lowest first) with per-level guidance text for the grading schema. Validation lists every problem, incl. duplicate slugs. |
| `score` | `scoring.py` `score_submission` | Structured `ScoreRow`s for the review UI + Markdown/plain/HTML rendering, slim detail, exam blank-question collapse. |
| `provider` | `provider.py` | Modes `tool_call` / `json_schema` / `json` (instructor names accepted as aliases). Optional api_key; `${VAR}` placeholders. |
| `settings` | section models of `assignment_config.py` | Layered workspace < course < assignment; per-field `Issue`s for inline display; missing rubric/provider = "not ready", not an error. |
| `workspace` | path discovery in `assignment_config.py`, `fetch_pipeline.py` | Explicit layout (`tata.toml`, `library/`, `courses/<id>/<id>/`); `init` seeds bundled prompts/rubric/Ollama provider (`crates/tata-core/assets/`). |
| `hash` | `caching.py` digests | blake3, length-prefixed parts, memoized file digests. |
| `store` | `.cache/*.json`, student half of `aliases.py` | SQLite `.tata/state.db`: roster (+aliases), submissions, stage results keyed by input hash, TA grade overrides. |
| `edit` | `config_edit.py` | toml_edit, comments preserved, atomic save. |

### Intentional behavior changes
- `grading = "strict"` awards the top level of *any* scale (Python compared to `"correct"`, so likert top marks scored 0 under strict).
- Unknown rating labels are scoring errors (Python silently scored 0 for non-custom schemes).
- Twelve `strip_html_*`/`convert_html_tables` toggles collapse into `processing.clean_html`; nbconvert template and copydetect path knobs are gone.
- Course/assignment display names come from Canvas (stored in `course.toml`/`assignment.toml`); student aliases live in the store.
- `grading.max_parallel` range widened to 1–64 (Python capped at 10).

## Phase 2 — done

`crates/tata-canvas`, 13 tests (wiremock) + `examples/canvas_smoke.rs` (read-only, verified against the real UNCC Canvas on 2026-11-28: profile, 16 courses / 5 teaching, assignment listing with pagination).

- `CanvasClient`: profile, courses (+ enrollment roles), assignments, submissions (+user), streaming atomic downloads. Link-header pagination; exponential-backoff retries on 429 / 5xx / 403 with `X-Rate-Limit-Remaining: 0`; errors worded for TAs (bad URL, rejected token, no access).
- `fetch::fetch_assignment`: replaces `canvas_fetch.fetch_assignment` + `.cache/fetch.json` + `alias.toml` seeding.

### Intentional behavior changes
- Raw layout is always `raw/<student id>/<original file name>` (Python: flat `<uid>{_LATE_i|_i}.<ext>` for single files, folders for multi-file — and ~60 lines of pruning between the two). Late/missing flags live in the store.
- Text entry → `submission.html`, URL entry → `submission-url.txt`, instructions → `description.html` (converted in the convert stage, not at fetch time).
- Course picker data distinguishes teaching vs. enrolled-as-student courses.

## Phase 3 — done

`crates/tata-convert`, 23 tests + examples `corpus` (bulk check), `convert_one`, `render_one`.
**Real corpus (data/271218): all 2572 supported files convert, 0 failures, 5.8 s total** (notebooks/HTML/text ≈ 0.5 s; PDFs ≈ 11 ms each).

| Format | Library | Python equivalent |
|---|---|---|
| ipynb | own (`notebook.rs`, serde) | nbconvert + 12 regex cleanups |
| HTML | htmd + own table converter (scraper) | markitdown |
| docx/pptx/xlsx | anytomd | firecrawl-anydoc → markitdown |
| pdf | pdf_oxide (+ paragraph reflow) | firecrawl-anydoc (+ hosted OCR) |
| page images | pdf_oxide rendering; LibreOffice for docx/pptx | soffice → pdftoppm |

Findings while checking against real data:
- htmd drops `<th>` row headers inside `<tbody>` (pandas index), shifting values under the wrong column → tables use our own converter.
- One student uploaded a `.py` script named `.ipynb` → non-JSON notebooks fall back to code with a warning.
- Notebook Markdown size within 1 % of the Python output; docx/pdf spot checks match or read better (lists preserved).

### Intentional behavior changes
- **No hosted OCR.** Scanned PDF pages get a warning and are graded from page images (visual evaluation) — student work no longer leaves the machine. 19/490 real PDFs have such pages.
- Notebook outputs over 6000 chars are truncated with a note.
- A student's files become **one** Markdown document with a `## <file>` heading per file; figures are numbered across files and replaced by `*[figure N — …]*` markers.
- pdftoppm is no longer required; LibreOffice is optional (only for docx/pptx page images).

## Open risks / notes

- Screenshots on niri: `niri msg action screenshot-window --id <id> --path <abs>` (find id via `niri msg --json windows` + pid).

- Ely is "early" (no stable crate API); pinned to a git rev. crates.io `ely-core 0.2.0` targets gpui-pre 0.3.10, incompatible with GPUI Kit 0.11 (0.3.14) — must use git.
- Disk: `/home` is 97 % full (~124 GB free); gpui debug builds are large — watch `target/`.
