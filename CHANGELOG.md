# Changelog

All notable changes to this project will be documented in this file.

## [2.2.0] - 2026-11-29

TATA 2.2.0 is about everyday use. A Settings page gathers appearance (theme, interface size, density), Canvas, models, grading defaults, and About (version and updates). Models are added from provider presets (from the models.dev catalog) with the provider's live model list and a Test button; keys stay in the system keyring, which the CLI now reads too. Nothing in the app is edited as a configuration file any more. Courses fold in the sidebar, courses and assignments can be renamed, and keyboard shortcuts are back (press ?).

### 🚀 Features

- *(cli)* Read secrets from the system keyring; tata secret
- *(app)* Settings page with display settings, defaults, and About
- *(app)* Fold courses in the sidebar, like a file tree
- *(llm)* Provider presets from models.dev; list and test models
- *(service)* Model presets, available models, tests; tata model
- *(app)* Manage models in Settings: presets, live models, test
- *(app)* No configuration text editing in the Library
- *(service)* Rename courses and assignments; tata rename, MCP rename
- *(app)* Rename dialog and keyboard shortcuts with a ? overlay

### 🐛 Bug Fixes

- *(packaging)* Current Homebrew cask DSL; AUR on release runs; safe re-runs
- *(aur)* No debug package for prebuilt binaries
- *(homebrew)* The cask needs only macOS, not a minimum version
- *(packaging)* Unstage skipped tap files; REST-only tap automerge

### 📚 Documentation

- *(rust)* Log the first release through every channel
- Settings, model presets, renaming, and shortcuts

## [2.1.1] - 2026-11-29

TATA 2.1.1 is about getting it: Homebrew (formula `tata-cli`, cask `tata-gui` with a proper TATA.app), the AUR (`tata-bin`, `tata-cli-bin`, `tata-gui-bin`), and `.deb`/`.rpm` packages, each with a meta package that installs both the app and the CLI. Release builds are now cached.

### 🐛 Bug Fixes

- *(ci)* Stage binaries for nfpm, which does not expand paths

### 💼 Other

- Publish a macOS app, .deb/.rpm, the AUR, and the Homebrew tap
- Meta packages that install both the app and the CLI

### 📚 Documentation

- Install with Homebrew, the AUR, .deb/.rpm; open the unsigned macOS app
- *(rust)* Log distribution channels and release caching

### ⚙️ Miscellaneous Tasks

- Cache release builds, warmed from main
- Leave cache room for release builds

## [2.1.0] - 2026-11-29

TATA 2.1 adds a dark theme, a rubric editor with one card per criterion, dropdowns for choosing rubrics and models, a new logo, and builds for ARM Linux and ARM Windows.

### 🚀 Features

- *(app)* Dark theme, following the system by default
- *(app)* Dropdowns for rubric and model choices
- *(app)* Edit rubrics as one card per criterion
- *(app)* Logo redrawn after TATA from Arknights: Endfield
- *(app)* Minimal logo: diamond body, yellow rear, cyan eyes
- *(app)* Logo legs as outward-tilting triangles; larger mark
- *(migrate)* Demo workspace example with made-up students

### 💼 Other

- Release and test on ARM Linux and ARM Windows

### 📚 Documentation

- README with banner, screenshots, and a social preview image

## [2.0.0] - 2026-11-29

TATA 2 is a rewrite of TATA in Rust: one desktop app and one command-line tool, with nothing else to install.

- A desktop app to fetch Canvas submissions, grade them with any OpenAI-compatible or local model, review and correct every grade, check similarity, and publish to Canvas after a dry run.
- `tata` CLI and MCP server sharing the same workspace, so people and agents can work side by side (every change records its source).
- `tata migrate` moves a TATA v1 data folder into a TATA 2 workspace, keeping its grades.
- Built-in updates from GitHub releases; installing or updating never touches your workspace.
- Exam mode is not in TATA 2 yet; use the `prototype` tag for exams.

### 🚀 Features

- *(app)* Scaffold Cargo workspace with gpui + Ely + GPUI Kit shell
- *(core)* Add rubric model with rating scales and grading schemes
- *(core)* Score grading responses and render student reports
- *(core)* Add provider config with structured-output modes
- *(core)* Add layered settings with per-field issues
- *(core)* Add workspace layout with seeded library
- *(core)* Add blake3 input hashes with memoized file digests
- *(core)* Add SQLite state store for roster, stage results, overrides
- *(core)* Add comment-preserving TOML editor for settings forms
- *(canvas)* Add Canvas REST client with pagination and retries
- *(canvas)* Fetch submissions into raw/<student id>/ with change detection
- *(canvas)* Expose enrollment roles and add a live smoke example
- *(convert)* Convert notebooks, HTML, text, code, and images to Markdown
- *(convert)* Convert Word, PowerPoint, and Excel files via anytomd
- *(convert)* Convert PDFs locally via pdf_oxide with paragraph reflow
- *(convert)* Render page images for visual evaluation
- *(llm)* Grade submissions with per-rubric schemas over OpenAI-compatible APIs
- *(pipeline)* Run fetch, convert, grade, and score incrementally
- *(cli)* Add tata command for init, import, run, and scores
- *(app)* Add app state, keyring secrets, course sidebar, and assignment page
- *(app)* Review a student's grade with one-click rating overrides
- *(llm)* Detect a running Ollama and list its models
- *(core)* Edit top-level keys of flat TOML files
- *(app)* Guided setup for Canvas, grading model, and imports
- *(app)* Pick an assignment's rubric and model from its page
- *(core)* Record change source and add per-assignment run locks
- *(pipeline)* Hold the run lock while stages run
- *(core)* Replace whole TOML documents and expose arrays
- *(service)* One typed operations layer for app, CLI, and MCP
- *(cli)* Rebuild tata on the service layer with --json
- *(cli)* Serve TATA over MCP with tata mcp (local stdio)
- *(app)* Share the service layer and follow CLI/MCP changes live
- *(plagiarism)* Fingerprint submissions and rank similar pairs
- *(core)* Store similarity results and a starter-code setting
- *(service)* Check, list, and compare similar submissions
- *(cli)* Similarity and compare commands, plus MCP tools
- *(app)* Similarity tab with side-by-side comparison
- *(plagiarism)* Course-wide repeat overlap, class-wide boilerplate
- *(app)* Course page with repeat overlap across assignments
- *(canvas)* Read rubrics and assessments, write rubrics and grades
- *(canvas)* Plan, execute, and verify grade publishing
- *(service)* Publish grades to Canvas, dry-run unless confirmed
- *(cli)* Tata publish (dry run unless --yes) and MCP publish_grades
- *(app)* Publish tab with dry run and two-step send
- *(service)* Class analysis via tata analyze and MCP
- *(app)* Class insights card on the Students tab
- *(llm)* Draft rubrics from assignment instructions with rstructor
- *(service)* Draft_rubric via CLI and MCP; check names first
- *(app)* Library editor for rubrics, prompts, and models
- *(pipeline)* Adopt grades made elsewhere as current
- *(migrate)* Tata migrate moves a v1 data folder into a v2 workspace
- *(update)* In-app updates from GitHub releases
- *(app)* Responsive layout for narrow and wide windows
- *(app)* TATA logo in the app and README

### 🐛 Bug Fixes

- *(convert)* Keep OLE2 input away from calamine (RUSTSEC-2026-0436)
- *(canvas)* Make fetch futures Send so the pipeline can be spawned
- *(llm)* Report model timeouts as timeouts and stop retrying them
- *(llm)* Bound rubric drafting to grading's time budget
- *(core)* Starter files only for new workspaces
- *(deny)* Use cargo-deny's unused-allowed-license key

### 💼 Other

- Release tata (CLI + MCP) and tata-gui with cargo-dist
- Inherit every dependency from the workspace; sort manifests
- Just recipes and git-cliff release notes, as in the other projects

### 🚜 Refactor

- Clippy nursery, and no unwrap/expect outside tests

### 📚 Documentation

- *(rust)* Add rewrite plan and progress log
- *(rust)* Log phase 0 completion
- *(rust)* Log phase 1 completion and behavior changes
- *(rust)* Log phase 2 completion
- *(rust)* Log phase 3 completion and corpus results
- *(rust)* Log phases 4 and 5
- *(rust)* Plan phase 5.5 — service layer, JSON CLI, local MCP
- *(rust)* Agent/CLI usage guide and phase 5.5 log
- *(rust)* Record real grading run results and follow-ups
- *(rust)* Record completed real grading run and full parity numbers
- *(rust)* Log phase 6 core
- *(rust)* Log phase 6 completion
- *(rust)* Log publishing (phase 7 part 1)
- *(rust)* Log analysis, rubric drafting, and library editors
- *(rust)* Defer exam mode; Python stays for exams until ported
- README for the Rust app; Python README kept for exams
- *(rust)* Log phase 8: packaging, migration, Python removal
- The Python version lives at the prototype tag
- *(rust)* Log release readiness work

### 🎨 Styling

- Rustfmt config shared with the other projects; format with nightly

### 🧪 Testing

- *(pipeline)* Assert stage futures stay Send

### ⚙️ Miscellaneous Tasks

- *(rust)* Add fmt/clippy/test matrix, cargo-deny, and just recipes
- [**breaking**] Remove the Python version; v1 users migrate with tata migrate
- Latest stable Rust everywhere; checks like the other projects; Renovate
- Replace real course, assignment, and student ids with examples

<!-- generated by git-cliff -->
