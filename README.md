<div align="center"><a name="readme-top"></a>

<img src="assets/readme/banner.png" alt="TATA: grade Canvas assignments with AI, and stay in control" width="100%">

# TATA

**Grade Canvas assignments with AI, and stay in control.**

TATA (TATA-Assisted Teaching Assistant) fetches submissions from Canvas, grades them against your
rubric with a language model, and lets you review and correct every grade before anything is sent back.

[Install](#-install) · [Features](#-features) · [For agents](#-for-scripts-and-agents) ·
[Changelog](CHANGELOG.md) · [Releases](https://github.com/TeddyHuang-00/TATA/releases)

[![Release](https://img.shields.io/github/v/release/TeddyHuang-00/TATA?style=flat-square&color=ffd400&labelColor=1d1f23)](https://github.com/TeddyHuang-00/TATA/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/TeddyHuang-00/TATA/ci.yml?branch=main&label=CI&style=flat-square&labelColor=1d1f23)](https://github.com/TeddyHuang-00/TATA/actions/workflows/ci.yml)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Linux%20·%20Windows-x86__64%20%2B%20ARM-2fc8ff?style=flat-square&labelColor=1d1f23)](#-install)
[![License](https://img.shields.io/github/license/TeddyHuang-00/TATA?style=flat-square&color=aeb8c3&labelColor=1d1f23)](LICENSE)

<img src="assets/readme/overview.webp" alt="An assignment in TATA: rubric and model, class results, and every student's status and score" width="100%">

</div>

<details>
<summary><kbd>Table of contents</kbd></summary>

- [📖 User guide](docs/guide.md)
- [✨ Features](#-features)
- [📦 Install](#-install)
- [🚀 First run](#-first-run)
- [📝 Grading an assignment](#-grading-an-assignment)
- [🤖 For scripts and agents](#-for-scripts-and-agents)
- [🗂️ Your workspace](#️-your-workspace)
- [↪️ Coming from TATA v1](#️-coming-from-tata-v1)
- [🛠️ Building from source](#️-building-from-source)
- [🏷️ The name](#️-the-name)

</details>

## ✨ Features

### Grade a whole class in one run

Pick a rubric and a model, press **Run all**. TATA downloads every submission, turns notebooks,
PDFs, Word files, slides, and web pages into text, grades each student, and scores them, with
progress as it goes. Run it again and only what changed is redone: a new prompt regrades, a late
submission is processed on its own. Class results show the spread and how every criterion went.

Works with a **local model through [Ollama](https://ollama.com)** (free and private), any
OpenAI-compatible service, or the **Claude or ChatGPT plan** you already pay for, through Claude Code
or Codex.

### Review every grade, change any of them

<img src="assets/readme/review.webp" alt="Reviewing one student: the submission on the left, each criterion with its rating, points, and feedback on the right" width="100%">

The submission on the left, each criterion on the right with the model's rating, feedback, and
reasoning. Click another rating to correct it; the change is saved at once, marked as edited, and
kept through later runs.

### Spot copied work

<img src="assets/readme/similarity.webp" alt="Two submissions side by side with the shared code highlighted" width="100%">

Compares every pair of submissions for shared code and prose, ignoring the assignment's own
instructions, starter code, and anything most of the class has in common. Open a pair to see the
shared passages side by side; a course view shows overlap that repeats across assignments.

### Rubrics anyone can edit

<img src="assets/readme/rubric.webp" alt="The rubric editor: one card per criterion with its name, points, description, rating scale, and grading rule" width="100%">

One card per criterion: what earns credit, how many points, a rating scale (binary, ternary, or
five levels), and how levels turn into points. Prefer text? Switch to TOML. TATA can also draft a
rubric from the assignment's instructions for you to edit.

### Publish only what you meant to

The Publish tab is a dry run first: the rubric that will be attached, every grade that will change
on Canvas, students past their due date to mark missing. Grades someone entered on Canvas by hand
are kept unless you choose otherwise, and a send goes out only as the plan you reviewed; it is
checked against Canvas afterwards.

### Light or dark, any window size

<img src="assets/readme/overview-dark.webp" alt="The assignment view in the dark theme" width="100%">

Follows your system theme (or pick one in Settings, along with interface size and density), and
rearranges itself for narrow windows. Updates arrive from inside the app (Settings → About).
Everything is a form: the app never asks you to edit a file by hand.

<div align="right"><a href="#readme-top">↑ Back to top</a></div>

## 📦 Install

| System | Both | Desktop app only | Command line only |
|---|---|---|---|
| macOS (Homebrew) | `brew install teddyhuang-00/app/tata-cli teddyhuang-00/app/tata-gui` | `brew install --cask teddyhuang-00/app/tata-gui` | `brew install teddyhuang-00/app/tata-cli` |
| Arch Linux (AUR) | `yay -S tata-bin` | `yay -S tata-gui-bin` | `yay -S tata-cli-bin` |
| Debian / Ubuntu | `tata` `.deb` | `tata-gui` `.deb` | `tata-cli` `.deb` |
| Fedora / openSUSE | `tata` `.rpm` | `tata-gui` `.rpm` | `tata-cli` `.rpm` |

The `.deb` and `.rpm` files are on the [latest release][latest]; install `tata` together with the
other two, e.g. `sudo apt install ./tata_*.deb ./tata-cli_*_amd64.deb ./tata-gui_*_amd64.deb`.
Without a package manager, use the install scripts (macOS and Linux, then Windows):

```sh
curl -LsSf https://github.com/TeddyHuang-00/TATA/releases/latest/download/tata-app-installer.sh | sh   # app
curl -LsSf https://github.com/TeddyHuang-00/TATA/releases/latest/download/tata-cli-installer.sh | sh   # CLI
```

```powershell
irm https://github.com/TeddyHuang-00/TATA/releases/latest/download/tata-app-installer.ps1 | iex
irm https://github.com/TeddyHuang-00/TATA/releases/latest/download/tata-cli-installer.ps1 | iex
```

Every channel has builds for Intel/AMD and ARM. There is nothing else to install: no Python, no
packages. On macOS, the release also has `TATA-<version>-macos-universal.zip` with **TATA.app**
for both Apple Silicon and Intel.

<details>
<summary><b>macOS says TATA "cannot be opened"?</b></summary>

TATA is not notarized by Apple (that needs a paid developer account), so macOS blocks it the first
time. The Homebrew cask clears this for you. If you downloaded the app yourself, either:

- open **System Settings → Privacy & Security**, scroll to the message about TATA, and click
  **Open Anyway**; or
- run `xattr -dr com.apple.quarantine /Applications/TATA.app` in Terminal.

</details>

**Updating.** With Homebrew, the AUR, or a .deb/.rpm, update with your package manager. Copies
from the install script update themselves: the app offers new releases when it starts, and
`tata update` does the same on the command line. Updating only replaces the program; your
workspace (courses, grades, rubrics, settings) is never touched. Set `TATA_NO_UPDATE_CHECK=1` to
turn the check off.

You also need a language model:

- **Local (free, private):** install [Ollama](https://ollama.com), run `ollama serve`, and pull a
  model (e.g. `ollama pull qwen3:14b`). TATA finds it automatically.
- **Cloud:** any OpenAI-compatible service. In **Settings → Models**, pick the provider from the
  list (its address is filled in), paste the key (kept in your system keyring), choose a model from
  the ones the provider offers, and press **Test**. Coding plans with an API key (Z.AI, Kimi,
  Alibaba, Volcengine, and others) are in the list too.
- **Your Claude or ChatGPT plan:** install [Claude Code](https://code.claude.com) or
  [Codex](https://developers.openai.com/codex) and sign in once. Then pick **Claude Code** or **Codex**
  in **Settings → Models**. TATA runs the tool on your computer with its tools turned off, and
  grading counts against the plan's usage limits.

## 🚀 First run

Open **TATA** (`tata-gui`). Setup walks you through three steps:

1. **Connect Canvas**: your Canvas address and an access token (Canvas → Account → Settings →
   *New Access Token*). TATA tests it right away and keeps the token in your system keyring, never
   in a file.
2. **Choose a grading model**: a running Ollama is detected with its models; pick one, or pick a
   cloud provider and paste its key.
3. **Import assignments**: your teaching courses are listed; import the assignments you grade.

## 📝 Grading an assignment

1. Choose a **rubric** and a **model** at the top (the card turns amber until both are set). Write
   or edit rubrics in the **Library**, or draft one from the assignment's instructions.
2. Press **Run all**. Stop finishes the students in progress.
3. **Review**: click a student. Figures sit where they were in the submission (marked when the
   model did not see them). Each criterion shows its rating, the feedback (edit it and Save), and
   the model's reasoning split into differences and why. Click another rating to correct it.
4. **Similarity**: give the starter notebook or handout as a template (any format TATA reads) so its
   text does not count, then check for shared code and prose; open a pair to compare. The course
   page checks every assignment at once and shows pairs who overlap again and again.
5. **Publish**: read the dry run, then send.

Rename a course or assignment with the pencil by its title (the name changes in TATA only). Drag
the edge of the sidebar or the grading panel to resize it. Press **?** for keyboard shortcuts:
**J/K** move between assignments, **←/→** between students, **F/P/G/S** run single stages, **Esc**
backs up a level, and more.

## 🤖 For scripts and agents

The same operations are available on the command line (with `--json`) and as an MCP server, all on
the same workspace as the app:

```sh
tata --json status 12345/67890          # every student, stage state, score
tata run 12345/67890                    # fetch, convert, grade, score
tata grade 12345/67890 4242             # one student's criteria
tata override 12345/67890 4242 style --rating correct
tata similarity 12345/67890 --check
tata integrity 12345 --check            # every assignment of a course
tata publish 12345/67890                # dry run; add --yes to send
tata model presets deepseek             # provider presets; 'model test <name>' tries one
tata rename 12345/67890 "Lab 1"         # a local name
tata mcp                                # MCP server over stdio
```

See [docs/agents.md](docs/agents.md) for the command line, the MCP tools, and the JSON contract.
Every change records whether it came from the app, the CLI, or MCP.

**Teach your agent TATA.** The [`tata` agent skill](skills/tata/SKILL.md) explains the workflow
and the rules an agent must follow: Canvas writes only after your yes, grades hidden until you
review them, and secrets never in chat. You can give it to an agent in three ways:

- **In one sentence**, to any agent with a shell: *"Run `tata skill` and follow it."* The skill
  printed this way matches the installed version of TATA.
- **As a Claude Code plugin** (the skill plus the MCP server):
  `/plugin install tata --marketplace TeddyHuang-00/TATA`
  (or `/plugin marketplace add TeddyHuang-00/TATA`, then `/plugin install tata@tata`).
- **As a skill folder** for any agent that reads skills: `npx skills add TeddyHuang-00/TATA`, or
  `tata skill --install ~/.claude/skills` (or another agent's skills folder).

## 🗂️ Your workspace

Everything lives in one folder (default `~/TATA`, or `TATA_WORKSPACE`):

```text
tata.toml                      workspace defaults and the Canvas address
library/rubrics/*.toml         rubrics
library/prompts/*.md           grading instructions
library/providers/*.toml       language models (Settings → Models)
courses/<course>/<assignment>/ submissions (raw/), converted text (processed/), reports (scored/)
.tata/state.db                 grades, edits, and progress
```

Settings layer from workspace to course to assignment, so set the model once for a course and only
pick the rubric per assignment.

## ↪️ Coming from TATA v1

TATA 2 does not need Python. One command moves your v1 `data` folder into a TATA 2 workspace,
grades included:

```sh
tata migrate path/to/data --dry-run   # see what would move; writes nothing
tata migrate path/to/data             # into ~/TATA (or --workspace / TATA_WORKSPACE)
```

It copies your rubrics, prompts, and models; your courses and assignments with their names,
grading settings, instructions, and submissions; and the Canvas address. The grades are kept as
they are: running an assignment again does not regrade students whose submission is unchanged.
Your v1 folder is not modified, and running the command twice is safe.

Not carried over: the Canvas token (paste it in Setup), v1 hook scripts, and exams. **Exam mode**
(grading Canvas quiz exports per question) is not in TATA 2 yet; for exams, keep using v1 from the
`prototype` tag (`git checkout prototype`, then read `docs/README-python.md` there).

## 🛠️ Building from source

```sh
cargo run --release -p tata-app          # the desktop app
cargo run --release -p tata-cli -- --help
just check                               # format, lint, licenses (as CI)
just test                                # check, then every test
```

On Linux the app needs the usual graphics headers (Wayland/X11, Vulkan, fontconfig); see
`.github/actions/linux-deps`.

**Try it without Canvas.** The screenshots above come from a demo workspace with made-up students:

```sh
cargo run -p tata-migrate --example demo_workspace -- /tmp/tata-demo
TATA_WORKSPACE=/tmp/tata-demo cargo run -p tata-app -- 10001/20003
```

How to build, test, and release TATA is in [docs/development.md](docs/development.md).

## 🏷️ The name

TATA is named after TATA, the little robot from *Arknights: Endfield*. The logo is an original,
minimal drawing inspired by it: a wide, flat diamond body with a yellow rear, a diamond face with
cyan eyes, and short, angled legs. This project is not affiliated with or endorsed by the game's
makers.

## License

[MIT](LICENSE)

<div align="right"><a href="#readme-top">↑ Back to top</a></div>

[latest]: https://github.com/TeddyHuang-00/TATA/releases/latest
