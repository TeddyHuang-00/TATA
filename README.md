# TATA

TATA (TATA-Assisted Teaching Assistant) helps teaching assistants grade.
It downloads submissions from Canvas, turns them into readable text, grades
each one against your rubric with a language model, lets you review and
correct every grade, checks for copied work, and sends the final grades back
to Canvas.

It is a desktop app for people and a command-line tool and MCP server for
scripts and AI agents. All three share the same workspace, so a change made
in one shows up in the others.

## Install

Download the installer for your system from the
[latest release](https://github.com/TeddyHuang-00/TATA/releases/latest):

| System | Command |
|---|---|
| macOS / Linux | `curl -LsSf https://github.com/TeddyHuang-00/TATA/releases/latest/download/tata-app-installer.sh \| sh` |
| Windows (PowerShell) | `irm https://github.com/TeddyHuang-00/TATA/releases/latest/download/tata-app-installer.ps1 \| iex` |

Replace `tata-app` with `tata-cli` for the command-line tool and MCP server.
There is nothing else to install: no Python, no packages.

You also need a language model:

- **Local (free, private):** install [Ollama](https://ollama.com), run
  `ollama serve`, and pull a model (e.g. `ollama pull qwen3.8`). TATA finds it
  automatically.
- **Cloud:** any OpenAI-compatible service. Add it in the app's Library and
  paste the key in Setup.

## First run

Open **TATA** (`tata-gui`). Setup walks you through three steps:

1. **Connect Canvas** — your Canvas address and an access token (Canvas →
   Account → Settings → *New Access Token*). TATA tests it right away and
   keeps the token in your system keyring, never in a file.
2. **Choose a grading model** — a running Ollama is detected with its models;
   pick one, or pick a cloud provider and paste its key.
3. **Import assignments** — your teaching courses are listed; import the
   assignments you grade.

## Grading an assignment

Pick the assignment in the sidebar.

1. Choose a **rubric** and a **model** at the top (the card turns amber
   until both are set). Write or edit rubrics in the **Library**, or draft
   one from the assignment's instructions.
2. Press **Run all**. TATA fetches the submissions, converts notebooks, PDFs,
   Word files, slides and web pages to text, grades every student, and
   scores them. Progress shows live; Stop finishes the students in progress.
   Running again only redoes what changed — edit a prompt and only grading
   reruns; add a late submission and only that student is processed.
3. **Review.** Click a student: their submission on the left, each criterion
   on the right with the model's rating, feedback, and reasoning. Click
   another rating to correct it; the change is saved at once and marked
   *edited*.
4. **Similarity.** Check how much code and prose submissions share. The
   assignment's instructions and starter code never count; open a pair to
   see the shared passages highlighted side by side. Click a course in the
   sidebar for overlap that repeats across assignments.
5. **Publish.** The Publish tab shows exactly what would change on Canvas —
   the rubric, every grade that differs, students to mark missing — before
   anything is sent. Sending takes two clicks and is verified afterwards.

## For scripts and agents

```sh
tata --json status 271218/3051819          # every student, stage state, score
tata run 271218/3051819                    # fetch, convert, grade, score
tata grade 271218/3051819 48650            # one student's criteria
tata override 271218/3051819 48650 style --rating correct
tata similarity 271218/3051819 --check
tata publish 271218/3051819                # dry run; add --yes to send
tata mcp                                   # MCP server over stdio
```

See [docs/rust/AGENTS.md](docs/rust/AGENTS.md) for the MCP tools and the JSON
contract. Every change records whether it came from the app, the CLI, or MCP.

## Your workspace

Everything lives in one folder (default `~/TATA`, or `TATA_WORKSPACE`):

```text
tata.toml                      workspace defaults and the Canvas address
library/rubrics/*.toml         rubrics
library/prompts/*.md           grading instructions
library/providers/*.toml       language models
courses/<course>/<assignment>/ submissions (raw/), converted text (processed/), reports (scored/)
.tata/state.db                 grades, edits, and progress
```

Settings layer from workspace to course to assignment, so set the model once
for a course and only pick the rubric per assignment.

## Building from source

```sh
cargo run --release -p tata-app    # the desktop app
cargo run --release -p tata-cli -- --help
just rs-check                      # format, lint, test, licenses (as CI)
```

On Linux the app needs the usual graphics headers (Wayland/X11, Vulkan,
fontconfig); see `.github/workflows/rust.yml`.

## Status

This is a Rust rewrite of the earlier Python tool; progress and every
intentional change in behavior are in [docs/rust/PROGRESS.md](docs/rust/PROGRESS.md).
**Exam mode** (grading Canvas quiz exports per question) has not been ported
yet; until it is, use the Python version described in
[docs/README-python.md](docs/README-python.md) for exams.

## License

MIT
