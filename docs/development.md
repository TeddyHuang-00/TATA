# Developing TATA

## Layout

One Cargo workspace; only `tata-app` depends on the GUI toolkit, so everything else builds and
tests headless.

| Crate | What it does |
|---|---|
| `tata-core` | Workspace layout, layered settings, rubrics and scoring, providers, TOML editing that keeps comments, the SQLite store (`.tata/state.db`). |
| `tata-canvas` | Canvas REST client: fetching submissions, and publishing grades and rubrics. |
| `tata-convert` | Submissions to Markdown: notebooks, HTML, Word/PowerPoint/Excel, PDF, code, images; page images for visual grading. |
| `tata-llm` | Grading with any OpenAI-compatible model: per-rubric reply schema, validation and re-asks, rubric drafting, the models.dev catalog, the reasoning parser. |
| `tata-plagiarism` | Fingerprint similarity (code and prose channels), class-wide boilerplate, course-wide statistics. |
| `tata-pipeline` | The stages (fetch, convert, grade, score), input-hash caching, hooks, events, cancellation. |
| `tata-service` | Every operation the front ends offer, with serde/schemars types; shared by the app, CLI, and MCP. |
| `tata-cli` | The `tata` binary: commands, `--json`, and the MCP server (`rmcp`, stdio). |
| `tata-app` | The `tata-gui` desktop app (gpui with Ely components and GPUI Kit). |
| `tata-migrate` | `tata migrate`: TATA v1 data folders into a workspace, grades kept. Also builds the demo workspace. |
| `tata-secrets` | Keyring first, then environment. |
| `tata-update` | Self-update through the official installers (axoupdater). |

Principles:

- **One operations layer.** A feature lands in `tata-service` first, then gets a CLI command, an MCP
  tool, and app UI. Grade edits and runs record their channel (`gui`, `cli`, `mcp`), never an
  identity.
- **People write TOML and Markdown; machines write SQLite.** Rubrics, prompts, models, and settings
  are files a person can version; grades, edits, progress, and similarity results are in the store.
- **Incremental by hash.** Convert and grade redo a student only when the hash of their inputs
  (files, rubric, prompts, model, hooks, settings) changed.
- **Nothing outward without a dry run.** Publishing plans first and needs a confirm.

## Building and checking

```sh
just gui [args]     # run the app (e.g. `just gui 12345/67890/4242` opens a student)
just cli [args]     # run the CLI
just format         # rustfmt (nightly), manifest sorting, autoinherit
just check          # format, typos, machete, clippy -D warnings, cargo-deny
just test           # check, then every test
```

The app also opens `library`, `settings/<section>`, `<course>`, `<course>/<assignment>` (optionally
`/publish` or `/similarity`), and `<course>/<assignment>/<student>` from its first argument, and
honours `TATA_WORKSPACE`.

A demo workspace with made-up students (used for the README screenshots):

```sh
cargo run -p tata-migrate --example demo_workspace -- /tmp/tata-demo
TATA_WORKSPACE=/tmp/tata-demo cargo run -p tata-app -- 10001/20003
```

On Linux the app needs graphics headers (Wayland/X11, Vulkan, fontconfig); see
`.github/actions/linux-deps`. Debug builds optimise dependencies (gpui is unusably slow
otherwise); `target/` grows large, so `cargo clean` now and then.

## Conventions

- **Version control is jj** (colocated with git). Commit with `jj commit -m`, one logical change per
  commit, Conventional Commits (`feat(app): …`, `fix(service): …`, `docs: …`). Every commit should
  build.
- **Lints:** clippy all, pedantic, and nursery; `unwrap`/`expect` are denied outside tests.
  Dependencies are inherited from the workspace (`cargo autoinherit`), manifests sorted
  (`cargo sort`), spelling checked (`typos`), unused dependencies caught (`cargo machete`).
- **Toolchain:** latest stable (no pin; the MSRV is declared in `Cargo.toml`); nightly only for
  rustfmt.
- **Privacy:** never put real course, assignment, or student ids, names, course codes, or
  institutions in tracked files. Use `12345`/`67890` and "CS 1010". Real data stays in ignored
  folders (`data/`, `target/`).
- **Canvas:** tests use wiremock. Against a real course, only read (dry runs); never publish while
  developing.
- **UI text** says what a TA would say: short, plain, no internal names. Errors say what to do next.

## Testing the app by hand

- Screens are checked on a real or demo workspace with screenshots. On niri:
  `niri msg action screenshot-window --id <id> --path <file>` (window ids from
  `niri msg --json windows`; the file shows up a moment later).
- The app can be driven under XWayland: start it with `env -u WAYLAND_DISPLAY`, find the window
  with `xdotool search --class tata`, then give it focus twice. `niri msg action focus-window --id
  <niri id>` moves the compositor's focus; `xdotool windowfocus <x id>` sets X input focus, which is
  what keystrokes need. Events sent without both are dropped. Keys then work; pointer clicks only
  land when the window is not scaled by the layout, so check a screenshot first. Window ids come
  from `niri msg --json windows`.

## Dependencies worth knowing

- **gpui** comes as `gpui-pre 0.3.16` through **GPUI Kit 0.13**. **Ely** is pinned to a git
  revision (no stable API yet; the crates.io release targets an older gpui). Upgrade both together
  and check every screen.
- `cargo-deny` flags only our direct dependencies as unmaintained (gpui brings several transitive
  ones we cannot replace). `RUSTSEC-2026-0436` (calamine through anytomd) is ignored because Office
  files without a ZIP signature are rejected before parsing.
- The bundled model catalog (`crates/tata-llm/assets/models-dev.json.gz`) is refreshed with
  `just presets`.

## Releasing

```sh
just changelog      # preview the notes since the last version
just release        # tests, bump version from commits, CHANGELOG, commit, push main
just tag            # after CI is green: tag main and push the tag
```

Pushing a `v*` tag runs `release.yml` (cargo-dist): `tata` and `tata-gui` for macOS, Linux, and
Windows on x86_64 and ARM, with shell and PowerShell installers. When it succeeds,
`publish-packages.yml` builds TATA.app (universal, ad-hoc signed), `.deb`/`.rpm` (nfpm), the
`tata-bin` AUR package, and pull requests on the Homebrew tap `TeddyHuang-00/homebrew-app`. It can
be run by hand: `gh workflow run publish-packages.yml -f tag=vX.Y.Z [-f aur=false]`.

Notes:

- Release builds run uncached (`cache-builds = false`): a tag builds rarely, and its caches were
  evicting CI's from the repository's 10 GB budget, which tripled CI's time.
- dist's "host" job sometimes fails on an artifact race ("No artifacts found"); rerun it with
  `gh run rerun <id> --failed`.
- Secrets: `AUR_PRIVATE_KEY`, `HOMEBREW_TAP_TOKEN`.
- Release notes come from git-cliff with tag pattern `^v[0-9]+…`, so the `prototype` tag (the last
  Python version) is not a version boundary.

## Known limits

- **Quizzes**: a classic quiz's answers are read from each submission's latest attempt; a New
  Quiz's come only from the Student Analysis CSV the TA downloads (Canvas has no API for its
  answers or per-question scores), and that export leaves out the Test Student. Per-question sending to classic quizzes uses the quiz
  submissions API and does not detect scores entered on Canvas by hand.
- **Discussion entries** are read as of the last fetch; replies posted later need another fetch,
  and a reply's quoted context is clipped at 4000 bytes.
- **Embedding similarity** (catching paraphrase) is not implemented; fingerprints and class-wide
  boilerplate cover the real data seen so far.
- Local models are slow on large rubrics (minutes per student for a 27B model); keep parallelism
  near what the server actually runs.
