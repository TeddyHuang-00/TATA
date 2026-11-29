# Rust rewrite — progress log

Plan: [PLAN.md](PLAN.md). Branch: `rust`. Newest entries first within each phase.

| Phase | Scope | Status |
|---|---|---|
| 0 | Workspace scaffold, CI, GUI spike (Ely + GPUI Kit on gpui-pre 0.3.14) | ✅ done |
| 1 | tata-core: config, rubric, aliases, scoring, SQLite store | ✅ done |
| 2 | tata-canvas: client + fetch | ✅ done (publish moves to phase 7) |
| 3 | tata-convert: ipynb/html/office/pdf → md, screenshots | ✅ done |
| 4 | tata-llm + tata-pipeline + CLI | ✅ done |
| 5 | tata-app core UX: onboarding, shell, assignment page, review, settings | ✅ core done (polish items below) |
| 5.5 | tata-service + CLI `--json` + `tata mcp` (local stdio), change sources | ✅ done |
| 6 | tata-plagiarism + views | ✅ done (embedding blend deferred) |
| 7 | exam, publish, analyze, rubric gen, library editors | ✅ done except exam mode (deferred) |
| 8 | packaging (cargo-dist), docs, remove Python, v1 migration | ✅ done |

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

`crates/tata-canvas`, 13 tests (wiremock) + `examples/canvas_smoke.rs` (read-only, verified against a real Canvas site on 2026-11-28: profile, 16 courses / 5 teaching, assignment listing with pagination).

- `CanvasClient`: profile, courses (+ enrollment roles), assignments, submissions (+user), streaming atomic downloads. Link-header pagination; exponential-backoff retries on 429 / 5xx / 403 with `X-Rate-Limit-Remaining: 0`; errors worded for TAs (bad URL, rejected token, no access).
- `fetch::fetch_assignment`: replaces `canvas_fetch.fetch_assignment` + `.cache/fetch.json` + `alias.toml` seeding.

### Intentional behavior changes
- Raw layout is always `raw/<student id>/<original file name>` (Python: flat `<uid>{_LATE_i|_i}.<ext>` for single files, folders for multi-file — and ~60 lines of pruning between the two). Late/missing flags live in the store.
- Text entry → `submission.html`, URL entry → `submission-url.txt`, instructions → `description.html` (converted in the convert stage, not at fetch time).
- Course picker data distinguishes teaching vs. enrolled-as-student courses.

## Phase 3 — done

`crates/tata-convert`, 23 tests + examples `corpus` (bulk check), `convert_one`, `render_one`.
**Real corpus (one real course): all 2572 supported files convert, 0 failures, 5.8 s total** (notebooks/HTML/text ≈ 0.5 s; PDFs ≈ 11 ms each).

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

## Phase 4 — done

- `crates/tata-llm` (12 tests): runtime per-rubric JSON schema (reasoning → rating enum with level guidance → feedback), struct-llm forced tool call / `json_schema` / `json` modes, jsonschema validation + up to 2 re-asks, retries with backoff (Retry-After), image shedding on context overflow, friendly errors, token usage; `local::ollama_models` detection.
- `crates/tata-pipeline` (9 tests incl. end-to-end with a mocked model): fetch/convert/grade/score stages, input-hash caching in the store, typed events, cancellation, per-student failures, hooks (any executable), env/keyring secrets trait.
- `crates/tata-cli` → `tata` binary: `init`, `courses`, `assignments`, `import`, `run [-s stages]`, `scores`.
- Real run (2026-11-28, a real Canvas course, 56 submissions): init+import+fetch+convert **1.5 s**; rerun fully cached. Grading with local Ollama qwen3.8 (27B) is slow (~7 min/student, model-bound); first 8 graded: 6 identical to the Python run, 2 one "partial" stricter (mean |Δ| 4.7/100).
- `RUSTSEC-2026-0436` (calamine via anytomd) mitigated: Office files need a ZIP signature; panics caught per file; ignored in deny.toml until anytomd updates.

### Intentional behavior changes
- Level guidance (what "partial" means, cosmetic differences OK) is now sent to the model inside the schema; Python kept it in enum docstrings that never reached the model. Expect slightly stricter partial credit.
- Hooks run any executable (`.py` via python3); payload keys: `student_id`, `markdown` (after_preprocess_file), `student_text`/`reference_text`/`system_prompt` (before_grade_submission), `result` (after_grade_submission). `before_preprocess_file` is not wired (files are no longer converted one at a time).
- Grade results live in the store, not `graded/*.json`; reports in `scored/<student>.<ext>`.

## Phase 5 — core done

`crates/tata-app` → `tata-gui` (gpui + Ely). Screens, all checked on the real workspace:
- **Setup** (first run, or sidebar "Setup & import"): Canvas URL + token → keyring, live "Connected as …"; default provider, Ollama auto-detect with one-click model; teaching courses → assignments → Import.
- **Shell**: sidebar of courses (names shortened, e.g. "CS 1010 · Spring 2026") → assignments, running indicator.
- **Assignment page**: Run all / Stop, per-stage buttons, rubric & model chips (amber when missing), counts, live progress, student table (on time/late/missing, converted, graded, score, inline errors).
- **Review**: rendered submission | per-criterion cards with one-click rating override (saved to store, "edited" badge), feedback, model reasoning, Previous/Next.
- Launch args: `tata-gui setup`, `tata-gui <course>/<assignment>[/<student>]`; `TATA_WORKSPACE` honored.

Polish backlog: editing feedback text in review; keyboard shortcuts (J/K, ⌘K palette); dark-mode check; toasts on job completion; rubric/prompt editors (phase 7); app icon.

## Phase 5.5 — done

Usage guide: [AGENTS.md](AGENTS.md).

- `crates/tata-service` (3 integration tests): typed operations with serde + schemars types; background jobs with ids; overrides record source.
- Store migration 2: `grade_overrides.source` (gui/cli/mcp) + timestamp; `run_locks` with 20 s heartbeat / 90 s staleness; `data_version` for cross-process change detection.
- `tata` CLI rebuilt on the service: `--json` everywhere; new `status`, `setup`, `submission`, `grade`, `override`, `rubric show|validate|save`; exit codes 0/1/2/3.
- `tata mcp`: 17 tools (rmcp 3.12, stdio, no chrono), read-only/destructive/idempotent/open-world annotations, workflow instructions. Checked with a JSON-RPC client on the real workspace; `crates/tata-cli/tests/mcp.rs` covers it in CI.
- App: overrides and review data via the service, "edited via MCP/CLI/app" badges, live refresh from other processes (verified with a CLI override while the review was open), "Running in MCP/CLI" when another front end holds the lock.

## Real grading run results (2026-11-28, one essay assignment, local Ollama qwen3.8)

- First pass, `max_parallel = 8`: 46 graded, 10 timed out (requests queued behind Ollama's serial processing passed the 10-min client timeout). Fixed in `fix(llm)`: timeouts are reported as such and not retried.
- Retry with `max_parallel = 2`: the remaining 10 graded in 14 min 40 s (~1.5 min each), 0 failures; the 46 done were skipped. **All 56 graded.** Follow-up: default local providers to low parallelism.
- Parity vs. Python (55 students graded by both): 36 identical, 13 lower (1 × −37.5, 7 × −25, 5 × −12.5), 6 higher (5 × +12.5, 1 × +25); mean 91.8 vs 95.2. Likely cause: level guidance now reaches the model (stricter "partial"), plus run-to-run variance of a local model. Follow-up: review the −25/−37.5 cases before trusting the stricter prompt. One student (a newer submission) exists only in the Rust run.

## Phase 6 — core done

- `crates/tata-plagiarism` (9 tests, `examples/rank.rs`): copydetect's method in Rust — 25-char k-gram hashes, merged copied slices, similarity = copied share per side; code (identifiers→V, strings→S, comments/layout dropped) and prose channels; program output ignored; instructions + starter code as boilerplate; matched byte spans for highlighting; rayon (1,770 pairs in 2–6 ms).
- Store migration 3 (`similarity_pairs`, `similarity_runs`); `[plagiarism] template_file` for starter code.
- Service `check_similarity` / `similarity` / `compare_pair`; CLI `tata similarity [--check] [--min]`, `tata compare`; MCP `check_similarity`, `list_similar_pairs`, `compare_pair`.
- App: Students / Similarity tab, ranked pairs, side-by-side view with shared passages highlighted.
- Real data: on Python's processed files the same essay pairs surface as copydetect's; on one essay assignment (56 essays) nothing reaches 80 %, top pair 35 % = stock phrases (verified in the side-by-side view).

### Intentional behavior changes
- Channels with < 60 covered characters are not judged (copydetect rated a 33-char one-liner 97 % against longer essays containing it).
- Assignment instructions are always boilerplate (Python only removed starter code).

### Added after the core
- **Course-wide aggregate** (`aggregate.rs`): logit z-scores per assignment, Stouffer across assignments for pairs, Gumbel-fitted best matches for students. CLI `tata integrity <course>`, MCP `course_similarity`, app course page (click a course in the sidebar) with per-assignment chips that open the comparison.
- **Class-wide boilerplate** (`drop_common`): passages in ≥ 30 % of submissions (≥ 5) are ignored, as MOSS does, so unconfigured starter notebooks stop making every pair look copied. Similarity stays a share of the whole submission.
- Real course, 5 assignments: flagged pairs per assignment 0 / 4 / 0 / 1 / 0 (before class-wide boilerplate: one lab had 174); course aggregate flags 4 recurring pairs in 15 ms.

### Intentional behavior changes (aggregate)
- **False-discovery-rate control.** Flags use Benjamini–Hochberg at α instead of a plain p < α; with ~1,500 pairs the plain rule flagged ~15–19 pairs by chance (it did on the real course).
- All pairs are stored, not only those above the display threshold.

### Deferred
- Optional embedding blend (`fastembed`, off by default in Python too). Fingerprints + class-wide boilerplate cover the real data well; revisit if paraphrased copying shows up.

## Phase 7 — done (exam mode deferred)

### Publishing to Canvas — done
- `tata-canvas::publish`: `plan` (reads only) / `execute` (writes, then re-reads to verify). Rubric rescaled to `points_possible` on the half-point grid; generic rating labels (Correct/Partial/Incorrect for lab-prompt assignments, else Perfect/Flawed/Invalid); criterion descriptions never sent; effective grades (TA edits + their feedback) posted with per-criterion comments; non-submitters marked `missing` (excused untouched); existing late deductions reported; an attached Canvas rubric is checked during the dry run and every name/point mismatch listed.
- Service `publish_grades(key, confirm)`, CLI `tata publish [--yes]`, MCP `publish_grades {confirm}` (destructive/open-world), app Publish tab (dry run on open, two-step send).
- **Tested against wiremock only; the real course received dry runs (GETs) only** — per the user's instruction not to publish during development.
- A real dry run found its Canvas rubric (4/2/2/2 points, differently spelled names) does not match the local rubric (equal weights): publishing is refused with the full list of differences.

### Intentional behavior changes
- Grades include TA overrides and their feedback (Python published raw model ratings).
- POSTs are never retried (no duplicate rubric on a timeout).
- An attached rubric is validated during the dry run, not only at send time.

### Analysis — done
- Service `analysis` (mean, median, sample stdev, range, grade bands; per criterion average, full/zero-credit rates, rating counts; TA edits included), CLI `tata analyze`, MCP `analyze_assignment`, app insights card on the Students tab. Real essay assignment: mean 92.0, median 100, no zero-credit answers.

### Rubric drafting — done
- `tata-llm::rubric_gen` with **rstructor** (fixed output shape; grading keeps struct-llm's runtime schema). Same two calls as Python (audit of values the assignment leaves open, then the rubric). Service `draft_rubric` (never overwrites), CLI `tata rubric draft [--save-as]`, MCP `draft_rubric`. Library names are checked before the model call and may contain dots.
- Real run note: Ollama could not load its model (GPU full: a game + the local basalt server); drafting used the already-running basalt server instead.

### Library editors — done
- App Library page: Rubrics / Prompts / Models edited as text with live validation (rubric problems or criteria preview with total; provider problems); Save only when valid and changed.

### Deferred (user decision 2026-11-29)
- **Exam mode** — deferred; the Python version stays available for exams until it is ported generically (question mapping from the keys file). Exam mode (`exam.py`): real data exists (a midterm: per-student Markdown with per-question variant headings, variant keys TOML, Python's graded results and exported grade/comment CSVs) for a parity test. Python hardcodes this exam's question ranges; a port would take question mapping from the keys file instead.

## Phase 8 — done
- **Packaging** — cargo-dist 0.34: `tata` and `tata-gui` for macOS (arm64/x86_64), Linux x86_64, Windows x86_64, shell + PowerShell installers, on version tags (`.github/workflows/release.yml`). Linux builds install gpui's system libraries. Release sizes: tata 43 MB, tata-gui 92 MB.
- **README** rewritten for TATA 2 (install, first run, grading loop, CLI/MCP, workspace, coming from v1).
- **Migration** — `tata migrate <v1-data> [--dry-run]` (crate `tata-migrate`): library (a differing existing item is kept and v1's added as `<name>-v1`; a fresh workspace's seeds give way), Canvas address (not the token), courses/assignments with alias names, grading settings, instructions (Markdown → `description.html`), submissions in `raw/<student>/` (a text body becomes `submission.html`), roster names, submission records (file time as `submitted_at` until the next fetch). It converts locally, then `Pipeline::adopt_grades` records each v1 grade under the hash a grading run would compute now, so runs keep them. Exams and Python hooks are reported, not moved. Idempotent; never changes the v1 folder.
  - Real run (this term): 43 assignments in 3.6 min, **2383 / 2441 grades kept**. The 58 not kept are students v1 graded twice (late file graded separately); v2 merges their files into one submission, so they regrade.
- **Python removed** (user decision 2026-11-29). The last commit with it is tagged `prototype` (pushed). Exam mode still needs v1 until it is ported.
- Rubric drafting now uses grading's 10-minute timeout and one retry (a stalled local server took 22 minutes to fail).

## Release readiness (2026-11-29)
- **VCS** — jj; the Python version is tagged `prototype` (pushed); `main` is the Rust app.
- **Practices shared with the other projects** — nightly rustfmt config (std/external/crate groups, crate-level imports, wrapped comments); every dependency inherited from the workspace (`cargo autoinherit --prefer-simple-dotted`), manifests sorted (`cargo sort`, `sort-derives`); clippy all/pedantic/nursery with `unwrap_used`/`expect_used` denied outside tests; typos and machete; `just format/check/fix/test/release`; git-cliff release notes.
- **Toolchain** — no pin: CI and release builds use the newest stable (`rustup update` in dist's build setup), nightly for rustfmt only; MSRV declared in Cargo.toml/clippy.toml. Renovate groups Cargo and Actions updates (not dist's generated release.yml, not the pinned Ely revision).
- **CI** (`ci.yml`) — format, hygiene (typos, machete, cargo sort, cargo-deny), clippy, tests on Linux/macOS/Windows.
- **Updates** — `tata-update` (axoupdater): the app checks GitHub at launch and installs through the official installer (or links the download for source builds); `tata update [--check]`. Installers and updates only replace binaries in `~/.cargo/bin`; existing workspaces are never reseeded (deleted starter items stay deleted).
- **Layout** — three widths: the sidebar folds to a rail under 900 px; review, library, similarity, and the assignment header rearrange instead of clipping; 640×480 minimum.
- **Privacy** — docs and tests use neutral example ids; no course, student, or institution data in the tree.
- **Logo** — `assets/logo.svg`, original design.

## Distribution (2026-11-29)
- v2.1.0 released: dark theme, rubric cards, dropdowns, new logo, ARM Linux/Windows builds.
- `publish-packages.yml` runs after each tag's Release succeeds (`workflow_run`; dist 0.34's post-announce hook generates a broken `$/` path) or by hand (`gh workflow run publish-packages.yml -f tag=vX.Y.Z [-f aur=false]`):
  - **TATA.app**: universal bundle from the release binaries (`packaging/macos/build-app.sh`, `assets/macos/`), ad-hoc signed, not notarized; `just icons` regenerates the icon.
  - **.deb/.rpm** for amd64 and arm64 via nfpm (`packaging/nfpm-*.yaml`); verified on v2.1.0.
  - **AUR**: one split package base `tata-bin` with `tata-cli-bin`, `tata-gui-bin`, and the meta `tata-bin` (`packaging/aur/PKGBUILD`, key `AUR_PRIVATE_KEY`); the desktop entry and icon now ship in the app archive, so the first AUR publish is the next release.
  - **Homebrew** (tap `TeddyHuang-00/homebrew-app`): pull requests labeled `automerge` for the `tata-cli` formula (source build; bottles by `brew test-bot`, published by `brew pr-pull`) and the `tata-gui` cask (postflight clears quarantine; unsigned casks are allowed in third-party taps). The tap's `automerge.yml` (copy in `packaging/homebrew/`) adds `pr-pull` or merges once test-bot passes. Needs a `HOMEBREW_TAP_TOKEN` secret in TATA.
- **Release caching**: dist `cache-builds` plus `release-cache.yml`, which warms the same cache keys on main (tags cannot read other tags' caches). Builds took 20–31 min per target uncached.

### v2.1.1: first release through every channel
- Release builds with the cache: 6–16 min per target (20–31 uncached). The 10 GB repository cache limit fits six release caches plus the Linux CI cache; CI on other platforms runs uncached.
- Published: GitHub release, TATA.app, .deb/.rpm (+ meta `tata`), AUR (`tata-bin` split base), Homebrew cask `tata-gui`; formula `tata-cli` merged but without bottles (fixed in tap PR #15; bottles come with the next formula update).
- Lessons: GitHub expressions treat an empty input as equal to `false`; current Homebrew rejects Ruby cask flight blocks (`postflight_steps`) and minimum-version strings; `gh pr` commands use GraphQL (needs `read:org`), so tap automation uses REST; under `pull_request`, the tap's checkout and `brew pr-pull` (via `$GITHUB_SHA`) start from the PR merge commit, and a PR's merge ref is not recomputed after its base changes.

## Usability (v2.2.0, 2026-11-29)
- **Secrets** in `tata-secrets`, shared by app and CLI (keyring first, then environment); `tata secret set|clear|status`.
- **Settings page** (`,`): Appearance (theme, interface size 85–150 % via rem size, density), Canvas, Models, grading and similarity defaults, About (version, update check/install, links, workspace folder). The sidebar theme buttons moved here. Course and assignment pages have the same settings as forms (`settings_form.rs`: workspace < course < assignment, "Reset to …" per field).
- **Models**: `tata-llm::catalog` reads the models.dev catalog leniently (a trimmed 176 KB snapshot is bundled; `just presets` refreshes it; `tata model refresh` downloads one into `.tata/`). Presets give OpenAI-compatible base URLs (small override table for providers models.dev lists by SDK) with local servers first; model info gives vision, context, and the structured-output mode. `probe` lists `/models` and sends a one-word test. Settings → Models: preset picker, live model list, Test, keys in the keyring (moved on rename), Make default, Delete. models-dev-rs was rejected: one odd id in the live catalog fails its whole parse.
- **No configuration text in the app**: rubrics only as cards (unreadable files offer Start over), prompts stay Markdown, models are forms.
- **Sidebar tree**: courses fold like a file tree (saved in preferences).
- **Rename** courses/assignments locally (service, `tata rename`, MCP `rename`, pencil button / A / F2); re-import keeps the local name.
- **Shortcuts** (`keys.rs`, `?` overlay), close to the v1 TUI; letter keys bound with `Tata && !ElyInput` so typing never triggers them. `KeyBinding::new` cannot parse `secondary-`, so a macro picks cmd/ctrl.
- Driving the app with keys on niri: run it under XWayland (`env -u WAYLAND_DISPLAY`) and use `xdotool key --window`.

## UI round (2026-11-29, after v2.2.0)
- **Layout**: the sidebar's header and footer stay fixed (only the list scrolls); the sidebar and the grading panel resize by dragging their edges (remembered). Assignments and library items sort naturally (2.08 before 10.07).
- **Review**: figures appear in place (`tata_convert::figure_files` maps markers back to saved images from file names, so old conversions resolve without reconverting), captioned "sent to the model" or "not sent: visual grading is off"; rendered pages follow. Grades by component: rating (model's choice marked), feedback editable (Save / Discard / Use the model's), reasoning split by `tata_llm::schema::Reasoning` into Differences / Why this rating, open where points were lost. ←/→ and [/] step through students.
- **Service fix**: a rating or feedback equal to the model's is stored as no edit, so restoring one half keeps the other (clicking the model's rating used to wipe an edited feedback).
- **Similarity**: starter template per assignment (`set_similarity_template`; any convertible file, checked by converting, copied to `template/`, results rechecked); CLI `--template/--no-template`, MCP `set_similarity_template`. Course page: Check all assignments (`check_course_similarity`, CLI `integrity --check`, MCP), numbers instead of a long caption, assignments left out with reasons, pair rows with names on their own line and one chip per assignment (unusual ones first, "+N more"), 30 pairs per page, and the repeat-students list (computed before but never shown).
- **Library**: rename (updates every setting that names the item) and delete (refused while in use); Draft with AI next to the rubric picker (service `draft_rubric` was CLI/MCP only).
- **Feedback**: action errors and finished runs show as toasts instead of replacing the window with "Workspace unavailable".
- **Text and icons**: stage buttons, table cells, publish facts and lists, similarity channels, class results as tags/numbers; conversion warnings and long errors on hover; publish errors split into a list with the hint apart; Cancel after arming a send.
- Not verified by hand: dragging (synthetic pointer events do not reach the window under niri), the native file picker, and Draft with AI (needs a model; not run against the real workspace).

## Open risks / notes

- Local 27B grading is model-bound (~7 min/submission with thinking). Consider defaulting `max_parallel` to Ollama's `OLLAMA_NUM_PARALLEL`, or suggesting a smaller/faster model in setup.

- Screenshots on niri: `niri msg action screenshot-window --id <id> --path <abs>` (find id via `niri msg --json windows` + pid).

- Ely is "early" (no stable crate API); pinned to a git rev. crates.io `ely-core 0.2.0` targets gpui-pre 0.3.10, incompatible with GPUI Kit 0.11 (0.3.14) — must use git.
- Disk: `/home` is 97 % full (~124 GB free); gpui debug builds are large — watch `target/`.
