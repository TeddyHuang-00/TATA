# Scripts and agents: the CLI and MCP server

TATA has three front ends over one set of operations (`crates/tata-service`): the desktop app, the
`tata` command line, and the `tata mcp` server. They share the workspace and its state: grade edits,
runs, and results appear in the others within a second, while settings files are read when a page
opens or the workspace reloads (**R**). Grade edits and runs record **which front end made them**
(`gui`, `cli`, or `mcp`), never who is behind them.

## The command line

Assignments are written `<course id>/<assignment id>`; a student is their Canvas user id.

```sh
tata courses                              # your teaching courses on Canvas
tata import 12345/67890                   # add an assignment to the workspace
tata setup 12345/67890 --rubric lab --provider ollama
tata status 12345/67890                   # every student: stages, score, edits
tata run 12345/67890                      # fetch, convert, grade, score (only what changed)
tata run 12345/67890 -s convert,grade     # chosen stages
tata submission 12345/67890 4242          # the text the model grades
tata grade 12345/67890 4242               # one student's criteria
tata scores 12345/67890
tata override 12345/67890 4242 style --rating correct
tata override 12345/67890 4242 style --feedback "Name the variables."
tata override 12345/67890 4242 style --clear      # back to the model's verdict
tata analyze 12345/67890                  # class statistics
tata similarity 12345/67890 --check       # recompute and list overlapping pairs
tata similarity 12345/67890 --template starter.ipynb   # or --no-template
tata compare 12345/67890 4242 4343        # what two students share
tata integrity 12345 --check              # every assignment of a course, then repeat overlap
tata publish 12345/67890                  # dry run; add --yes to send
tata publish 12345/67890 --student 4242   # one student only
tata publish 12345/67890 --no-rubric      # scores only, when Canvas's rubric differs
tata rubric draft 12345/67890 --save-as lab-3
tata rename 12345/67890 "Lab 1"           # a local name (Canvas keeps its own)
tata model presets deepseek               # provider presets
tata model available deepseek             # models the server offers
tata model test deepseek                  # a one-word request
tata migrate path/to/v1/data              # move a TATA v1 folder in
tata update [--check]
tata mcp                                  # the MCP server, over stdio
```

`tata --help` and `tata <command> --help` list every option. The workspace is `--workspace`, else
`TATA_WORKSPACE`, else the current folder if it is a workspace, else `~/TATA`.

**`--json`** makes a command print the service's response as JSON instead of text. Progress of long
runs goes to stderr, so stdout stays one JSON document; with `--json` progress is left out entirely.

**Exit codes:** `0` success; `1` error (with `--json`, `{"error": "…"}` on stdout, or the command's
own result shape, as when `tata rubric validate` reports `{"valid": false, "problems": […]}`); `2`
usage error; `3` the run finished but some students failed. Running again retries only what failed
or changed.

## The MCP server

`tata mcp` serves the operations as tools over stdio, on this machine only. Register it with your
client; for Claude Code:

```sh
claude mcp add tata -- tata mcp --workspace ~/TATA
```

or in a project `.mcp.json`:

```json
{ "mcpServers": { "tata": { "command": "tata", "args": ["mcp", "--workspace", "/home/you/TATA"] } } }
```

Tools carry read-only, destructive, and open-world hints. Tool results never contain secrets.

| Tool | Kind | What it does |
|---|---|---|
| `workspace_status` | read | Canvas connection, library items, imported assignments |
| `list_canvas_courses`, `list_canvas_assignments` | read (Canvas) | What can be imported |
| `import_assignment` | write | Add a Canvas assignment to the workspace |
| `get_grading_setup`, `set_grading_setup` | read / write | Rubric, model, prompts, parallelism, visual grading |
| `rename` | write | A local name for a course or assignment |
| `assignment_status` | read | Every student: late/missing, stage state and errors, score, edits with their source |
| `get_submission` | read | The Markdown the model grades, plus file and image names |
| `get_grade` | read | Per criterion: levels, effective and model rating, feedback, reasoning, points, edit |
| `set_override` | write | Change a rating and/or feedback, or `clear` to restore the model's |
| `run_stages`, `job_status`, `list_jobs`, `cancel_job` | write / read | Background runs; poll until the job is no longer `running` |
| `analyze_assignment` | read | Class statistics and per-criterion breakdown |
| `check_similarity`, `list_similar_pairs`, `compare_pair` | write / read | Overlap within one assignment; a pair with its shared spans |
| `set_similarity_template` | write | A starter file whose text never counts; rechecks |
| `check_course_similarity`, `course_similarity` | write / read | Repeat overlap across a course; `unchecked` lists what was left out and why |
| `get_rubric`, `validate_rubric`, `save_rubric` | read / write | Library rubrics |
| `draft_rubric` | write (model) | Draft a rubric from the instructions; `save_as` stores it |
| `publish_grades` | write (Canvas) | A dry run unless `confirm: true` |

A typical agent loop: `workspace_status` → `set_grading_setup` → `run_stages` and poll
`job_status` → `assignment_status` → `get_grade` / `get_submission` → `set_override` where the
model was wrong → `publish_grades` (dry run, then `confirm: true`). What publishing does on Canvas,
case by case, is in [canvas.md](canvas.md).

## Secrets

The Canvas token and model API keys are read from the system keyring (where the app saves them),
then from the environment and the workspace's `.env`:

| Secret | Environment |
|---|---|
| Canvas token | `CANVAS_ACCESS_TOKEN` |
| A model's key | `TATA_<MODEL NAME>_API_KEY` (uppercased; other characters become `_`), or a `${VAR}` named in the model's `api_key` |

To manage them from the command line:

```sh
tata secret set canvas      # prompts without echo; or pipe the value in
tata secret set deepseek    # a model's key, by model name
tata secret status          # which are set (never the values)
tata secret clear deepseek
```

## Two front ends at once

Only one front end runs an assignment's pipeline at a time. A second attempt is refused ("MCP is
already running this assignment"), and the app shows "Running in MCP". A crashed process's lock
expires after 90 seconds. Reading and editing grades are always allowed.

## Updates

`tata update --check` reports whether a newer release exists; `tata update` installs it with the
official installer when this copy came from one, and prints a download link otherwise. Only the
program changes, never the workspace. `TATA_NO_UPDATE_CHECK=1` turns the app's check at launch off.
