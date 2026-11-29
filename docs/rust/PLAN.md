# TATA in Rust — rewrite plan

> Living document. Status of each phase lives in [PROGRESS.md](PROGRESS.md).

## Context

TATA is ~19k lines of Python (`src/shared` pipeline + `src/tui` Textual UI). It pulls Canvas submissions, converts them to Markdown, grades them with an LLM against a TOML rubric, scores them, checks for plagiarism, and publishes grades back to Canvas. The user wants a Rust rewrite for two reasons: **speed**, and a **real desktop GUI** in place of the terminal UI. Backward compatibility is not required. The priority is a smooth, low-effort UX. Use established crates instead of writing our own.

Problems with the current version that the rewrite fixes:
- Install needs `uv sync` and a multi-GB Python environment (torch through sentence-transformers, jupyter, markitdown[all]). Rust ships as one installer per OS.
- Every action is a key in a TUI (`p`/`g`/`s`, `,`, `F`…), and setup means editing `.env` and TOML by hand.
- The state is spread over many per-stage JSON cache files (`src/shared/caching.py`, `cache_migration.py`).

## Crate choices (verified on crates.io / GitHub, 2026-11-28)

| Concern | Python today | Rust choice | Notes |
|---|---|---|---|
| GUI framework | textual | `gpui` = `gpui-pre =0.3.14` + `gpui-pre-platform` (wayland, x11, font-kit) | Zed's GPU UI |
| Components (primary) | — | **Ely GPUI Components**, git dep pinned to a commit | crates.io `ely-core 0.2.0` pins old gpui 0.3.10, but git main targets 0.3.14 and documents running beside GPUI Kit. Use ely-core, ely-charts, ely-documents (Markdown + math render), ely-editor, ely-settings, ely-onboarding, ely-files. The project calls itself "early" with no stable API yet, so pin the rev. |
| Components (fallback) | — | `gpui-component 0.11` (GPUI Kit) | Only for widgets Ely lacks (e.g. virtualized big table, dock). Same gpui snapshot, so they can share one window. |
| Structured LLM, static types | instructor + pydantic | **rstructor 0.6** | Rubric generation, exam answer keys, and anything else with a compile-time schema. Has `OpenAIClient::ollama()` plus OpenAI-compatible base URLs (DeepSeek). |
| Structured LLM, dynamic schema | `rubric.generate_grading_model` (pydantic `create_model`) | **struct-llm 0.2** + reqwest | The grading schema is built from each rubric at runtime. struct-llm's `ToolDefinition.parameters` is a runtime `serde_json::Value`, so `build_enforced_tool_request` works without a derive. Messages are plain JSON, so image parts for visual evaluation can be added. |
| Schema validation | pydantic | `jsonschema 0.63` | Validates the model's reply against the per-rubric schema and re-asks on failure. |
| Canvas API | canvasapi | own thin client: `reqwest 0.13` + serde + Link-header pagination | The `canvasapi` crate was last updated in 2022 and is too stale. |
| Async / parallelism | threads | `tokio` (I/O, LLM with a semaphore), `rayon` (CPU: plagiarism, conversion) | |
| Config (human-edited) | tomlkit, pydantic-settings | `serde` + `toml_edit 0.25` | toml_edit keeps comments when the GUI writes config. |
| State / caches | per-stage JSON | **SQLite** via `rusqlite` (bundled) + `rusqlite_migration` | One `.tata/tata.db` per workspace holds caches, grades, overrides, job history and plagiarism pairs. Content hashes use `blake3`. |
| Secrets | `.env` | `keyring 4` with an env-var fallback | No token in a plain file. |
| ipynb → md | nbconvert/nbformat | serde notebook model (own code, ~200 lines) | Ports `convert.py` rules: base64 stripping, Colab widgets, cell images. |
| html → md | markitdown | `htmd 0.6` | |
| docx/pptx/pdf → md | markitdown[all] | `anytomd` / `undoc`, `pdf_oxide` | A spike in phase 3 picks the winner, using real student files. |
| Screenshots | pdftoppm (external) | `pdf_oxide` rendering, falling back to `pdftoppm` | |
| Code plagiarism | copydetect | own winnowing (k-grams + robust winnowing) over `tree-sitter` tokens, run in parallel with rayon | copydetect's algorithm is small and well documented. |
| Text embeddings | sentence-transformers + torch | `fastembed 7` (ONNX) | Downloads the model on first use and shows progress. |
| Aggregate stats | numpy/scikit-learn | `statrs` | Normal sf, Gumbel fit, Stouffer (`plagiarism_aggregate.py`). |
| Charts | seaborn | `ely-charts` | |
| Templates | jinja2 (`templates/mdoutput`) | `minijinja` | |
| Diff view | — | `similar` | Side-by-side plagiarism compare. |
| File watching | polling at 0.1s | `notify 9` | |
| CLI | argparse/pydantic | `clap` (derive) | Headless parity for scripting. |
| Errors / logs | — | `thiserror` (libraries), `anyhow` (bins), `tracing` | |
| Packaging | uv | `cargo-dist` | Installers for Windows, macOS and Linux. |

## Architecture: cargo workspace

```
Cargo.toml (workspace, edition 2024, shared deps + lints)
crates/
  tata-core/        domain types: Workspace, Course, Assignment, Rubric, Criterion, Rating scales,
                    Provider, Alias; TOML load/save (toml_edit); scoring math; SQLite store
  tata-canvas/      Canvas REST client: courses, assignments, submissions, attachments,
                    rubric + grade publish (canvas_fetch.py, canvas_publish.py)
  tata-convert/     submission → Markdown + screenshots (convert.py, screenshots.py, processing.py)
  tata-llm/         provider registry, dynamic grading schema, struct-llm/rstructor calls, retries,
                    concurrency limits, rubric_gen
  tata-plagiarism/  winnowing, embeddings, blending, cross-assignment aggregate
  tata-pipeline/    stage DAG (fetch→convert→grade→score→analyze), hooks (subprocess JSON, same
                    contract as docs/hooks.md), cancellation (CancellationToken), typed event stream,
                    exam mode
  tata-cli/         `tata` binary: clap subcommands mirroring the pipeline
  tata-app/         `tata-gui` binary: gpui + Ely views
```

Rules:
- Only `tata-app` depends on gpui. Everything else is a plain library and can be tested headless.
- The pipeline emits `PipelineEvent` values (StageStarted, ItemProgress{student, stage, status}, ItemFailed, Log, StageDone) on a channel. The GUI holds a tokio runtime in a gpui `Global`, forwards events to the foreground executor, and updates entities. The CLI renders the same events with `indicatif`.
- Every stage is incremental: an item reruns only when the blake3 hash of its inputs (file, rubric, prompt, provider, hook scripts) changes. This is the same idea as the Python caches, kept in SQLite.
- TOML stays the source of truth for anything a person writes (rubrics, prompts, providers, assignment settings), so it can still be versioned. SQLite holds everything machine-made.

## UX redesign (gpui + Ely)

Guiding idea: **one window, one main button per screen, nothing that needs a terminal or a text editor.**

1. **First-run onboarding** (ely-onboarding), in 3 steps:
   - Canvas URL + token, with a live "Test connection" check and a link that explains where to get the token. The token goes into the OS keyring.
   - LLM setup: auto-detect a running Ollama and list its models, or pick a cloud preset (DeepSeek or OpenAI-compatible) and paste a key. Test with one round-trip.
   - Pick a workspace folder (default `~/TATA`) and import courses from Canvas.
2. **Shell**: a left sidebar tree of Courses → Assignments, each with a status pill (not fetched, needs grading, graded, published). It replaces the Dashboard/Library tabs and their number-key filters. A command palette opens on `Ctrl+K`, and every action is also a visible button.
3. **Assignment page**:
   - A pipeline strip with Fetch · Convert · Grade · Score, each showing a progress ring.
   - One primary **"Run all"** button that runs only what changed, and per-stage buttons as secondary actions.
   - A live student table (virtualized), showing per-row status, score, and any error with a one-click retry.
   - Cancel with a stop button (replaces `x`).
4. **Review view** (replaces `score_review.py`):
   - Left pane: the submission rendered (Markdown, notebook cells, screenshots) through ely-documents.
   - Right pane: rubric criteria with the LLM's rating and rationale. The TA can override a rating in one click and add a comment, and overrides are saved instantly.
   - Navigation with `J`/`K` or arrows, plus a "by question" toggle (exam mode).
   - A score distribution chart (ely-charts) in the header.
5. **Plagiarism view**: a heatmap/pair table sorted by blended score, a side-by-side diff with matched spans highlighted, and the cross-course aggregate as a ranked list with z-scores.
6. **Library**: a rubric editor as a form (criteria rows, points, rating-scale dropdown, live total) with "Generate with AI" (rubric_gen). Also a prompt editor (ely-editor with a Markdown preview) and provider cards with a test button.
7. **Publish to Canvas**: a preview dialog shows each grade change and the missing (未交) students before anything is sent, then a confirm step, then a verify step (ports `canvas_publish.py` `_verify`).
8. **Settings** use ely-settings with validation inline at each field (ports `config_edit.validate_config_edits`). Light/dark follows the system.
9. Notifications show as toasts. Long jobs keep running while the TA browses elsewhere, with a global jobs indicator in the title bar.

## Repo strategy

- Work happens on branch `rust`; `main` keeps the Python version untouched.
- The Python code stays in place at the repo root (it resolves `data/`, `.env`, `.venv` from there) and serves as the **oracle** until parity; the Cargo workspace lives alongside it (`Cargo.toml`, `crates/`). Python is deleted in phase 8. (Plan originally said `git mv` to `legacy/python/`; changed 2026-11-28 because the real course data under `data/` would no longer be reachable.)
- Port the valuable Python tests (`tests/test_*.py` for scoring, aliases, caching, convert, canvas_publish, exam) as Rust tests with the same fixtures. Textual e2e scripts (`tata_*_check.py`) are dropped in favour of gpui `TestAppContext` view tests.
- Golden outputs (converted Markdown, scores, plagiarism pairs) are produced with the Python version and committed as `insta` snapshots.
- Every logical change is its own commit; progress is logged in `docs/rust/PROGRESS.md`.

### Phase 5.5 — programmatic access (agreed 2026-11-28)

Humans and agents use the same pipeline. One typed operations layer serves three front ends:

- **`crates/tata-service`**: every operation is one function with `serde` + `schemars` request/response types (workspace/course/assignment status, import, settings, run/cancel/job status, submission, grade, scores, overrides, rubrics, and later publish/plagiarism/exam). GUI, CLI, and MCP call only this layer.
- **CLI**: `tata --json …` prints the response type as JSON; stable exit codes.
- **MCP**: `tata mcp` serves the operations as tools over **stdio, local only** (`rmcp`). Tools carry read-only/destructive annotations.
- **Change source**: every write records its channel — `gui`, `cli`, or `mcp` — never a guessed identity. Shown in the review UI (e.g. "edited via MCP").
- **Publishing**: agents may publish to Canvas. Outward actions are dry-run by default and need `confirm: true` / `--yes`.
- **Concurrency**: SQLite WAL across processes; a per-assignment run lock in the store so two front ends never run the same assignment at once; the GUI watches the store and refreshes on outside changes.
- **Long jobs**: `run_stages` returns a job id; `job_status` polls; stages resume where they stopped, so no daemon is needed.

## Phases (each ends green: `cargo fmt --check`, `clippy -D warnings`, `cargo test`, `cargo deny check`)

0. **Scaffold + GUI spike.** Set up the workspace, CI (GitHub Actions on Linux/Windows/macOS), `deny.toml`, and justfile. Pin the Ely git rev together with gpui-component 0.11 and open a themed window with a sidebar. This phase settles early whether Ely and GPUI Kit build together on Arch/Wayland, which is the main risk.
1. **tata-core.** Port the config models (`assignment_config.py`), rubric and rating scales (`rubric.py`), aliases (`aliases.py`), scoring math (`scoring.py`, including half-up rounding and feedback rendering), and the SQLite store, then port their tests.
2. **tata-canvas.** Build the client and fetch (`canvas_fetch.py`, `fetch_pipeline.py`), tested with wiremock.
3. **tata-convert.** Port ipynb/html/docx/pptx/pdf conversion and screenshots. Run the docx/pptx/pdf crate spike, and snapshot outputs against the Python goldens.
4. **tata-llm + tata-pipeline.** Build dynamic grading (`grading.py`), hooks (`hooks_runtime.py`), events, cancellation, and the CLI. Test with wiremock'd OpenAI-compatible responses, then run once against a local Ollama.
5. **tata-app core UX.** Build onboarding, the shell, the assignment page with "Run all", the review view, and settings.
6. **tata-plagiarism + its view.** Port `plagiarism.py`, `plagiarism_aggregate.py` and `plagiarism_display.py`.
7. **Remaining features.** Exam mode (`exam.py`), publish (`canvas_publish.py`), analyze (`analysis.py`), rubric generation, and the library editors.
8. **Packaging + docs.** Set up cargo-dist installers and rewrite the README/onboarding for the GUI. Optionally add a one-shot importer for an existing `data/` folder, if wanted.

Phases 0–4 are mostly headless and can be checked by tests. Phase 5 onward needs the user's eyes on the UI, so screenshots get shared at each view.

## Verification

- Per crate: `cargo test -p <crate>`, with ported Python test cases plus insta snapshots against goldens from the legacy version.
- End-to-end headless: `tata run <assignment>` with a mock LLM server (pipeline tests); the Python comparison was done before removal (see PROGRESS), and `tata migrate` carries v1 results over.
- Real run: a local Ollama model grades a real assignment, and the scores are compared with the Python version (within LLM nondeterminism).
- GUI: gpui `TestAppContext` tests for view state, plus manual runs of `cargo run -p tata-app`, with screenshots of each screen in light and dark.
- Speed: time `hyperfine` for convert and plagiarism on a real assignment against the Python version.
