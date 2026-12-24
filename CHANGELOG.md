# Changelog

All notable changes to this project will be documented in this file.

## [2.9.0] - 2026-12-24

### 🚀 Features

- *(canvas)* Read discussion topics, threads, and quiz kinds
- Say whether an assignment collects files, discussion posts, or a quiz
- *(rubric)* Group criteria by question
- *(canvas)* Fetch each student's part of a discussion
- *(convert)* Render a student's discussion entries for grading
- Grade an assignment from a discussion topic
- A bundled prompt and rubric for grading discussions
- See how each student took part in a discussion
- *(rubric)* Rate items one by one and combine their ratings
- Read the whole discussion while reviewing
- Import a discussion topic that no assignment grades
- *(quiz)* Read questions and answers from a quiz export
- *(convert)* Render quiz answers one section per question
- *(quiz)* Import a quiz's answers from its Student Analysis report
- *(quiz)* Grade a quiz one question at a time
- *(quiz)* Review one question across the class
- *(quiz)* Export each question's points and comment
- *(publish)* Post a quiz's total only when asked to
- *(quiz)* Send per-question scores and comments to a classic quiz
- *(migrate)* Bring v1 exams over as quizzes
- *(app)* A disabled run control says why
- *(app)* Undo a rating change, and say what comes next after a run
- *(app)* Find any command with Ctrl+K
- *(app)* Ask before costly grading and before writing quiz scores
- *(quiz)* Read a classic quiz's answers from Canvas on fetch
- *(publish)* Hold, hide, and release grades without leaving TATA
- *(quiz)* Write reference answers on the Questions tab
- *(quiz)* A rubric with one criterion per question, and a question field
- *(app)* One Run all button with a menu, and a labelled Export

### 🐛 Bug Fixes

- *(app)* Keep the student name readable in the review header
- *(similarity)* Leave quoted discussion posts out of comparisons
- *(publish)* Count posts in a linked discussion as submissions
- *(canvas)* Include the Test Student in a topic's roster
- *(cli)* Name a topic's grading assignment once
- *(app)* The command palette offers only what can run, with its real keys
- *(app)* Assignment settings show only what applies to it
- *(app)* The review page says each thing once, in labels that fit
- *(app)* The students table and answer cards fit their width
- *(app)* Class results say what their numbers are

### 📚 Documentation

- Grading discussions
- Grading quizzes

### ⚙️ Miscellaneous Tasks

- Avoid splitting major release of GPUI from the group

## [2.8.0] - 2026-12-12

### 🚀 Features

- *(app)* Find, filter, and sort students
- *(app)* Import every assignment of a course at once
- *(app)* Keep the student table near the top
- *(export)* Write grades.csv
- Mark grades as reviewed
- Show how far a course's assignments have come
- Remove a course or assignment from TATA
- *(app)* Switch to another workspace
- *(llm)* Grade with a Claude or ChatGPT plan through Claude Code or Codex

### 🐛 Bug Fixes

- *(publish)* Refuse a class send while a submitter has no local grade
- *(publish)* Tell placeholder scores from grades entered by hand
- *(submissions)* Say when a submission was never fetched
- *(app)* Keep one assignment's Canvas data off another
- *(app)* Show the publish plan that belongs to the page
- *(app)* Read Canvas once per review, not once per student
- *(app)* Keep typed feedback when leaving a student
- *(app)* Say how a run ended, and refresh what it changed
- *(app)* Come back to the page Settings, Library, or Setup was opened from
- *(app)* Recover from a workspace error without restarting
- *(app)* Say Canvas statuses in plain words
- *(app)* Keep the student's name readable in the review header
- *(app)* Reach every list with the keyboard and a screen reader
- *(app)* Ask before dropping unsaved library edits
- *(app)* Scroll to the find field when / is pressed
- *(canvas)* Say where to set the Canvas address
- *(llm)* Leave Anthropic-only endpoints out of the provider presets
- *(cli)* Run on a thread with room for the command parser

### 📚 Documentation

- *(guide)* Describe finding students and saved feedback

## [2.7.0] - 2026-12-06

### 🚀 Features

- *(cli)* Tata skill prints or installs the agent skill
- *(mcp)* State the TA's ground rules in the server instructions

### 🐛 Bug Fixes

- *(cli)* Send the publish plan reviewed with the same options
- *(cli)* Exit non-zero when publish --yes sends nothing
- *(cli)* Keep a model's key when model add replaces it
- *(cli)* Take the config target as a positional like other commands
- *(cli)* Confirm config reset in one line
- *(cli)* Say where the Canvas token comes from
- *(cli)* Sort scores and show each student's id
- *(cli)* Grade only ungraded students, or a list of them
- *(cli)* Import and list assignments by module or title
- *(publish)* Never post grades students can see before review
- *(secrets)* Say the keyring is locked instead of the token missing
- *(service)* A module name picks that module even when longer names contain it
- *(cli)* Confirm config set in one line, like reset
- *(publish)* Judge visibility by the grade posting policy, not muted
- *(skill)* Keep the embedded skill LF on Windows checkouts

### 📚 Documentation

- List discussion topics as a known gap
- Add the tata agent skill, installable as a Claude Code plugin

### ⚙️ Miscellaneous Tasks

- *(homebrew)* Avoid grep -q pipe race in tap automerge (SC2337)
- Keep the Rust caches within the 10 GB budget

## [2.6.1] - 2026-12-05

### 🐛 Bug Fixes

- *(app)* Open at 100 % zoom instead of 50 %
- *(macos)* App icon drawn black
- *(convert)* Refuse .xlsb/.ods disguised as .xlsx before calamine

### ⚙️ Miscellaneous Tasks

- *(renovate)* Group gpui-kit and Ely into one "GPUI stack" PR

## [2.6.0] - 2026-12-03

### 🚀 Features

- *(publish)* Keep grades entered on Canvas by hand unless --overwrite
- *(publish)* Show what would stop a send in the dry run
- *(publish)* Send exactly the plan that was reviewed
- *(publish)* Replace a mismatched Canvas rubric on request
- *(cli,mcp)* Name the ungraded-only filter plainly and give MCP every publish option
- *(mcp)* List and set late, missing, extended, and excused statuses
- *(app)* Publish with every option, clear blockers, and an honest summary
- Change any setting at the workspace, a course, or an assignment from every front end
- *(cli,mcp)* Manage the library and prompts outside the app
- *(cli,mcp)* Add, test, and choose models without the app
- *(app)* Grade one student, or everyone, again
- *(app,mcp)* Export grades and the class report everywhere
- *(app)* Set late, missing, and excused statuses from a CSV
- *(app)* Move a TATA v1 folder in from Setup
- *(rubric)* Let a criterion define its own levels and points
- *(service)* Import the rubric attached on Canvas, with notes written by the model
- Offer the Canvas rubric and import it from every front end
- *(publish)* Post to the linked Canvas rubric by id, with rating ids, and reuse it
- *(service)* Compare, pull, and push a linked rubric; keep descriptions private by default
- Sync a linked rubric with Canvas from every front end

### 🐛 Bug Fixes

- Make late-status and publish flows report the truth
- *(canvas)* Keep each criterion's grading rule on Canvas and label rating scales explicitly
- *(publish)* Mark students missing only after their due date
- *(publish)* List students without a current grade instead of dropping them
- *(publish)* Clear a Canvas comment when its feedback was emptied
- *(app)* Import assignments through the service like the CLI and MCP
- *(publish)* Count feedback-only changes in the dry run
- *(publish)* Scale a criterion's own levels with its snapped points
- Keep rubric links right when several assignments share a rubric, and keep the header readable
- *(rubric)* Keep Canvas ids on rename, confirm and verify a push, and recover a deleted rubric

### 📚 Documentation

- Document every Canvas interaction with diagrams
- Describe the new publish rules, options, and every front end's entry points
- Rubrics on Canvas: import, link, sync, and what Canvas was seen to do

### 🧪 Testing

- *(service)* A pull carries renamed criteria to other assignments' links

### ⚙️ Miscellaneous Tasks

- *(service)* Sort the derive list on PublishOptions

## [2.5.0] - 2026-12-01

### 🚀 Features

- *(canvas)* Add submission status fields and update_submission
- *(service)* List submissions, set their status, log every change
- *(cli)* Add submissions, late and log commands
- *(app)* Merge Canvas submission facts into the students table
- *(app)* Pick which student columns show and scroll the table inside its own card
- *(app)* Read student status at a glance instead of reading words
- *(app)* Edit Canvas lateness in the student view, and tidy the table and panel edges
- *(app)* Open a student who has not submitted, and set their status there
- *(service)* Cache Canvas submissions, paint them before the sync

### 🐛 Bug Fixes

- *(app)* Wrap page titles so long names stop pushing header actions off screen
- *(cli,service)* Reject non-finite late days instead of panicking

### ⚙️ Miscellaneous Tasks

- Only group patches together, exclude minor versions
- Use jj whenever possible in justfile recipes

## [2.4.0] - 2026-11-30

### 🚀 Features

- *(cli)* Grade scope, analysis artifacts, settings warnings, grade export

### 🐛 Bug Fixes

- *(convert,publish)* Refuse ungradable submissions, render docx pages, verify and resume publishing

### ⚙️ Miscellaneous Tasks

- *(renovate)* Add release.yml to maintenance; group ely components to the same pin
- *(renovate)* Ignore release.yml which is operated by dist
- Reduce duplicative runs; properly group ely gpui components updates

## [2.3.1] - 2026-11-29

### 📚 Documentation

- Quote the fixed subject in the changelog

### ⚙️ Miscellaneous Tasks

- Check the changelog before releasing
- Set up renovate for dependency maintenance
- One renovate config, in .github
- Let CI own the cache budget

## [2.3.0] - 2026-11-29

### 🚀 Features

- *(app)* Sidebar header and footer stay fixed; only the course list scrolls
- *(app)* Drag the sidebar's and the grading panel's edges to resize them
- *(llm)* Split a model's reasoning into differences, rating, and feedback
- *(app)* Grades by component, with editable feedback
- *(convert)* Map figure markers back to their saved images
- *(app)* Figures appear in place in the submission view
- *(service)* Starter templates for similarity; tata similarity --template, MCP set_similarity_template
- *(app)* Starter template on the Similarity tab; toasts for failed actions and finished runs
- *(service)* Check similarity on a whole course; tata integrity --check, MCP check_course_similarity
- *(app)* Course page checks every assignment at once; readable overlap rows
- *(app)* Icons and structured text instead of long plain lines
- *(app)* ←/→ and [/] step through students while reviewing
- *(service)* Rename and delete library rubrics and prompts
- *(app)* Draft with AI next to the rubric picker
- *(app)* Rename and delete library items; library list sorts naturally
- *(app)* Course page in tabs; similarity checks run in the background with progress
- *(app,llm)* Itemized reasoning; color where it carries meaning

### 🐛 Bug Fixes

- *(service)* Restoring the model's rating keeps an edited feedback (and vice versa)
- *(app)* Assignments sort naturally in the sidebar (2.08 before 10.07)

### 📚 Documentation

- Review, similarity templates, course-wide checks, resizing
- A guide for the app, a reference for the CLI and MCP, and a development guide

### ⚙️ Miscellaneous Tasks

- Pin typos to a release tag

## [2.2.0] - 2026-11-29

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

### 🚀 Features

- *(update)* In-app updates from GitHub releases
- *(app)* Responsive layout for narrow and wide windows
- *(app)* TATA logo in the app and README

### 🐛 Bug Fixes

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

- *(rust)* Log phase 8: packaging, migration, Python removal
- The Python version lives at the prototype tag
- *(rust)* Log release readiness work

### 🎨 Styling

- Rustfmt config shared with the other projects; format with nightly

### ⚙️ Miscellaneous Tasks

- [**breaking**] Remove the Python version; v1 users migrate with tata migrate
- Latest stable Rust everywhere; checks like the other projects; Renovate
- Replace real course, assignment, and student ids with examples

## [1.0.0] - 2026-11-29

### 🚀 Features

- Make reference_file optional for rubric-only grading
- Add grading consistency via structured comparison and temperature control
- Add support for docx and image; allow no template in plagiarism check; use qwen3.8 for local model
- Add fetch and view to main entry point
- Layered config (root fetch/plagiarism state) + merge plagiarism scripts into main
- *(config)* Multi-course config layering (global<course<assignment), container detection, fetch dedup
- *(tui)* T4a platform shell — TataApp + 3-way Dashboard drill-down, scan, English UI
- *(tui)* T4b assignment workspace — 6-stage buttons + JobHandle protocol
- *(ui)* T5 review reuse — ScoreReviewScreen extract, esc guard, markup hardening
- *(tui)* T6 platform completion — S4 Plagiarism, S5 Settings, Dashboard keys, tab wiring
- *(alias)* Unified alias.toml display layer
- *(tui)* Fetch-all runs per assignment with live progress panel
- *(tui)* Footer-only shortcuts, native ? keys panel, centered modals, alias display
- Extract config editing to core config_edit.py, add config set CLI subcommand (TUI parity)
- *(tui)* Assignment workspace drops plagiarism stage, adds score view entry
- *(tui)* Plagiarism interactive tabs — aggregate/assignments/students/pairs
- *(fetch)* Auto-collect all submission types; no mode; per-student folders; preprocess concat
- *(import)* Quick-setup modal writes grading config + aliases on assignment import
- *(settings)* Dynamic rubric/prompt selection, inherited badges, rubric builder
- *(tui)* Feedback v3 — library tab, settings v3, alias editing, help toggle, web mode, src restructure
- *(tui)* Rename prompts/rubrics updates grading references across courses
- *(tui)* Drop tata_ prefix from TUI modules; consolidate TCSS into src/tui/styles/
- *(processing)* Pdf support via anydoc
- *(settings)* Context labels show alias (id)
- *(library)* Providers pane — add/edit/delete + test connection
- *(settings)* Canvas url/token editor writes .env with masked preview
- Feedback batch — provider rename, settings cleanup, plagiarism embed, image/scanned OCR, lint cleanup
- *(core)* Student-based counts + hash caches for preprocess/grade
- *(config)* Providers to data/providers/ per-file configs; cli validate replaces schema generation
- *(tui)* Plagiarism drill-down details, dashboard search/sort; drop flagged status (feedback 3-5)
- *(fetch)* Save assignment description as assignment.md
- *(cli)* Automatic rubric generation from assignment description
- *(tui)* Add auto-generate rubrics from assignment descriptions
- Rubric auto-generate defaults to ternary rating and standard grading
- Visual evaluation toggle for multimodal grading
- *(caching)* Add cache migration tool (legacy layout -> .cache envelopes, snapshot-gated carry, dry-run)
- *(tui)* Rubric auto-generate alias (feedback v9)
- *(tui)* V9 dashboard rework (level-scoped settings, fullscreen plagiarism view, assignment status row)
- *(tui)* Command palette dispatching the current view's actions (feedback v10 item 3)
- *(tui)* Move the dashboard search bar into the breadcrumb row
- *(tui,plagiarism)* Embedding toggle (default off) + settings tooltips
- *(tui)* Score review criterion numbering + rating colours (robust filter ids)
- *(grading)* Lenient rubric generation + concise guiding feedback
- *(processing)* Pptx screenshot rendering, notebook image extraction, silent-skip visibility (format-coverage batch)
- Normalize notebooks before preprocessing
- *(exam)* Grade midterms per question from Canvas quiz CSV
- *(exam)* Anchored feedback, per-question comments, score-review points
- *(exam)* Prose feedback and by-question review copy
- *(exam)* State each deduction amount in the question comment
- *(exam)* Half-up partial credit and body-only question comments
- *(publish)* Post scores and rubric assessments to Canvas
- *(publish)* Add --missing-only and map truncated rubric names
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

### 🐛 Bug Fixes

- *(tui)* Verifier findings — modal width, _LATE_N aliases, escaped names
- Verifier findings — retry root resolution, bool checkbox save, config-set bootstrap, weight rule scope, tomlkit migrate; doc alignment
- *(fetch)* Save Canvas text-entry bodies as .html; preprocess accepts .txt
- Remove blank option from student Select (allow_blank=False) and guard on_select_changed against Select.NULL/placeholder values
- *(settings)* Layout — DEFAULT_CSS, visible context select, scrollable tabs, fixed row heights
- Unify repo-root resolution — AppState/_repo_root/PROJECT_ROOT/templates now anchor via REPO_ROOT
- *(settings)* Prompt list height adapts to content
- *(settings)* Canvas env buttons keep full height in overflow
- *(tui)* Suspend app while external editor runs
- Grade pending count must follow grading hash cache, not checkpoint
- Workspace state follows hash caches end-to-end; fix startup focus race
- *(tui)* Re-read config on tab activation and remove provider registry snapshot
- *(grading)* Friendly error for unknown provider; self-contain workspace check
- *(caching)* Raise file_digest memo maxsize to 4096 for screenshot-scale working sets
- *(grading)* Include screenshots and grade-stage hooks in the cache hash; digest-based inputs
- *(caching)* Migration rerun falls back to existing fetch cache for preprocess hashes; guard embedding stage
- *(tui)* Merge dashboard action row into breadcrumb line, dim stage subtitles, level-scoped footer keys (feedback v10 items 1/2/6)
- *(tui)* Cooperative cancel propagation + progress row under log with elapsed/ETA (feedback v10 items 4/5)
- *(tui)* Palette Settings/Rescan rows at assignment level; esc-mid-job note
- *(shared)* Stop cancelled plagiarism runs from writing truncated reports; encode-time cancel check in grade; cancelled flag in after_* payloads
- *(tui)* Hide dead go_up at global level; keep the busy-row stopwatch ticking for foreign jobs
- *(plagiarism)* Treat empty config strings as unset
- *(pipeline)* Process pptx submissions and count students, not files
- *(scoring)* Map custom ratings by criterion scale, ceil round-up, clamp custom_scale
- *(pipeline)* Cache only complete conversions, disambiguate stem collisions, escape globs
- *(canvas_fetch)* Keep local tree on empty listing, no dotless ext fabrication
- *(hooks_runtime)* Confine hook scripts to hooks dir, add subprocess timeout
- *(plagiarism)* Cover mixed assignments, drop self-pairs, cosine blend, unique names, atomic writes
- *(plagiarism_aggregate)* Per-assignment names, dup merge, unified student identity
- *(aliases)* Name-based dir rename, corrupt alias.toml safety, keep malformed roster
- *(rubric)* Safe guard the auto generation to avoid including what was not asked in the assignment
- *(grading)* Retry truncated grading with downsampled screenshots
- *(grading)* Snapshot done futures before cancel shutdown; repair cancel/hook tests
- *(processing)* Strip HTML-form base64 data-URI images from converted submissions
- Code review findings across shared, cli, and tui
- *(exam)* Render a blank question as one row
- *(convert)* Strip bare base64 data-URI lines from converted markdown
- *(publish)* Half-up rubric points, course rating labels, criterion feedback
- *(publish)* Leave non-submitters ungraded for the Canvas missing policy
- *(publish)* Reset non-submitters via late status then blank grade
- *(publish)* Mark non-submitters as missing (未交) instead of clearing status
- *(processing)* Extract figures pasted into ipynb markdown cells
- *(provider)* Bind temperature per-call for openai>=3 constructor
- *(convert)* Keep OLE2 input away from calamine (RUSTSEC-2026-0436)
- *(canvas)* Make fetch futures Send so the pipeline can be spawned
- *(llm)* Report model timeouts as timeouts and stop retrying them

### 🚜 Refactor

- Make stages all subcommands that can be ran independently
- Migrate score viewer to src/, add --web flag
- Create entry point for tui `uv run tui`; move legacy files to correct location
- Rename assignments/ data root to data/
- Rename tata_alias to aliases (core module, tata_ prefix now means UI only)
- Replace hand-rolled TOML writers with tomlkit (fixes settings-save comment loss)
- Use python-dotenv for .env loading (declare dep, replace two hand-rolled parsers)
- Unify config-section loading via load_root_section (6 tomllib sites)
- Package CLI entry as src/cli.py, add tata console script, keep main.py shim
- Share aggregate row assembly between TUI pane and report via aggregate_pair_rows, drop dead _to_json
- Single-source count_files/count_recursive from tata_scan into workspace
- Promote cross-module private imports (score_review/processing/workspace) to public API
- Promote build_payload/to_text public, correct aggregate_pair_rows docstring
- *(tui)* Unify job protocol + single display threshold + dedup/dead-code pass
- *(processing)* In-process conversions via nbconvert/markitdown/firecrawl-anydoc
- *(fetch)* Course-config-only fetch settings; fix 0-submission regression
- *(tui)* Alias editing per selection level
- *(shared)* Consolidate env/canvas/provider/client/css loading
- *(shared)* Move fetch pipeline & plagiarism display helpers to shared
- Split library/app/processing monoliths into focused modules
- *(caching)* Add unified cache core (.cache, fmt envelope, atomic save, memoized file_digest)
- *(caching)* Move fetch cache to .cache/fetch.json via unified core
- *(caching)* Move preprocess cache to .cache/preprocess.json via unified core
- *(caching)* Move grading cache to .cache/grading.json; retire grading.checkpoint.json
- *(caching)* Move embedding cache to .cache/embedding.json; hash-based freshness

### 📚 Documentation

- Update usage examples
- *(design)* V1.1 multi-course TUI design — 3-level dashboard, course dir model, English copy, cross-course plagiarism
- *(tui)* Sync design docs to plagiarism tab rebuild & workspace change
- *(tui)* Drop unimplemented o/$EDITOR note from plagiarism design
- *(decision)* Record plagiarism-tab rework batch decision
- Record fetch config consolidation decision (DECISIONS.md)
- Record fetch all-types decision (DECISIONS.md)
- Record import quick-setup + settings v2 decision (DECISIONS.md)
- Refresh design 01-dashboard/05-settings for settings v2 and import quick-setup
- Settings v4 + library providers pane + pdf support
- Fix README Starter Assets dead links (rubrics/prompt live under data/)
- Record v5 assignment.md + rubric generate decision (DECISIONS.md)
- Record v6 decisions (DECISIONS.md)
- Align docs with current architecture; clean up stale script references
- Move design drafts to internal plans/; translate DECISIONS.md to English
- Zero-setup onboarding for non-technical users
- Rewrite README quick start, fix factual errors, add coding-agent prompt
- Publish lab.md prompt addendum; record feedback v7 decisions
- *(decisions)* Record feedback v8 (unified cache, grading hash completion, deepseek rename)
- *(decisions)* Record v9 feedback decisions
- *(decisions)* Record v10 verification fixes round 2
- *(decisions)* Record v10 verification fixes round 3
- Record v12 feedback decisions
- *(decisions)* Record 6.8.5 grading truncation retry decision
- *(decisions)* Record cancel harvest repair and ollama context raise
- Log half-up partial credit and the comment shape change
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

### ⚡ Performance

- Defer heavy imports to call sites and parallelize the test gates

### 🎨 Styling

- *(tui)* Frame Library panes and score-review criteria (feedback v9 item 5)

### 🧪 Testing

- Add module tests
- Remove real student/course identifiers from test fixtures (privacy)
- DRY-check TUI checks via e2e_common, move shared fixtures to conftest, add just test-e2e
- *(import)* Drive quick-setup modal in dash import check
- *(caching)* Sharpen foreign-envelope fetch test; add grade-hook-mount coverage tripwire
- *(tui)* Cover v10 head-row alignment and score/analyze/fetch cancel boundaries
- Close v10 verification residuals — encode-phase cancel test, foreign-job stopwatch guard, notebook cell ids
- *(pipeline)* Assert stage futures stay Send

### ⚙️ Miscellaneous Tasks

- Drop misc from wheel, single schema generator via tata schema
- Format code; update dependencies
- Ignore hermes working files
- Update dependency versions
- *(provider)* Refresh provider examples and docs, add ollama default
- Redact real course/assignment/student identifiers from public files
- *(provider)* Rename deepseek example to deepseek-v4-flash, ollama sample mode tool_call
- Update dependencies versions
- *(provider)* Rename deepseek provider file to deepseek.toml (model deepseek-flash)
- *(provider)* Update stale deepseek-v4-flash references in docs and test fixtures
- Remove outdated schema headers
- *(tui)* V10 docs & gate hygiene — two-tab README, mdformat glob, decision log
- Dependencies maintenance
- *(providers)* Switch ollama grading mode to json_mode
- *(tests)* Clear pre-existing ruff 0.16.10 lint and format drift
- Dependencies maintenance
- *(rust)* Add fmt/clippy/test matrix, cargo-deny, and just recipes

### ◀️ Revert

- Revert ollama sample mode to markdown json mode

<!-- generated by git-cliff -->
