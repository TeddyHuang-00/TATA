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
tata assignments 12345 --module "Module 15" --search lab   # a module (id or name) and/or title text
tata import 12345 --search "Lab 15"       # import what matches (--yes when several do)
tata discussions 12345                    # discussion topics, graded or not, and which assignments use them
tata discussion link 12345/67890 555      # grade an assignment from topic 555's posts (unlink to undo)
tata quiz import 12345/67890 report.csv   # a quiz's answers from its Student Analysis export
tata quiz key 12345/67890                 # write quiz/key.toml to fill in; list what is missing
tata quiz question 12345/67890 Q3         # every student's answer to Q3, with their grade on it
tata quiz publish 12345/67890             # classic quiz: dry run of per-question scores and comments
tata discussion import 12345 555          # an ungraded topic, imported as 12345/555 (never published)
tata discussion participation 12345/67890 # posts, replies, words, late, and whether each student meets the requirements
tata discussion thread 12345/67890 --student 777   # the whole topic, that student's entries marked
tata config set 12345 discussion.required_replies 2      # what a course's discussions ask for
tata setup 12345/67890 --rubric lab --provider ollama
tata status 12345/67890                   # every student: stages, score, edits
tata run 12345/67890                      # fetch, convert, grade, score (only what changed)
tata run 12345/67890 -s convert,grade     # chosen stages
tata run 12345/67890 -s grade --unscored  # only students with no grade yet (e.g. after a model change)
tata run 12345/67890 -s grade --student 4242,4243   # these students again
tata submission 12345/67890 4242          # the text the model grades
tata grade 12345/67890 4242               # one student's criteria
tata scores 12345/67890 [--by-uid]        # score, student id, name; sorted by name
tata override 12345/67890 4242 style --rating correct
tata override 12345/67890 4242 style --feedback "Name the variables."
tata override 12345/67890 4242 style --clear      # back to the model's verdict
tata analyze 12345/67890                  # class statistics
tata similarity 12345/67890 --check       # recompute and list overlapping pairs
tata similarity 12345/67890 --template starter.ipynb   # or --no-template
tata compare 12345/67890 4242 4343        # what two students share
tata integrity 12345 --check              # every assignment of a course, then repeat overlap
tata publish 12345/67890                  # dry run (saved as the plan to send)
tata publish 12345/67890 --yes            # send exactly that dry run (same options)
tata publish 12345/67890 --student 4242   # one student only
tata publish 12345/67890 --ungraded-only  # only rows Canvas has not graded
tata publish 12345/67890 --no-rubric      # scores only
tata publish 12345/67890 --replace-rubric # attach this rubric over a mismatched one
tata publish 12345/67890 --overwrite      # also replace grades entered on Canvas by hand
tata publish 12345/67890 --no-mark-missing
tata publish 12345/67890 --yes --allow-unmuted   # send although students will see the grades at once
tata submissions 12345/67890              # Canvas status, lateness, score per student
tata late set 12345/67890 4242 late --days 2   # preview; add --yes to send
tata late apply 12345/67890 late.csv      # uid,status[,days] lines; preview, then --yes
tata log 12345/67890                      # status changes made from TATA
tata config show 12345/67890              # settings in effect (or a course, or none: the workspace)
tata config set publish.labels coding     # at the workspace
tata config set 12345/67890 grading.provider deepseek   # at an assignment (also --assignment); prints one line
tata config reset 12345 plagiarism.display_threshold    # at a course (also --course); prints one line
tata export 12345/67890                   # every grade as JSON and CSV under export/
tata rubric canvas 12345/67890           # the rubric on Canvas and what to do with it
tata rubric import 12345/67890           # grade with it; the model writes missing notes
tata rubric link 12345/67890             # when the local rubric already matches
tata rubric fill 12345/67890             # notes for criteria that have none
tata rubric sync 12345/67890             # what changed on each side since the last sync
tata rubric pull 12345/67890             # take Canvas's version (notes kept)
tata rubric push 12345/67890             # dry run; add --yes to send yours (notes only with publish.sync_descriptions)
tata prompt show lab
tata prompt save tone tone.md
tata library list
tata library rename rubric lab-3 lab-3-final
tata library delete prompt tone           # refused while an assignment uses it
tata rubric draft 12345/67890 --save-as lab-3
tata rename 12345/67890 "Lab 1"           # a local name (Canvas keeps its own)
tata remove 12345/67890                   # out of TATA (importing brings it back)
tata model presets deepseek               # provider presets
tata model add claude --preset claude-code --model sonnet  # the TA's Claude plan, via Claude Code
tata model available deepseek             # models the server offers
tata model test deepseek                  # a one-word request
tata model add deepseek --preset deepseek --model deepseek-chat  # again: keeps its key (same server)
tata model default deepseek
tata migrate path/to/v1/data              # move a TATA v1 folder in
tata update [--check]
tata mcp                                  # the MCP server, over stdio
tata skill [--install DIR]                # the agent skill: how to use all this
```

`tata --help` and `tata <command> --help` list every option. The workspace is `--workspace`, else
`TATA_WORKSPACE`, else the current folder if it is a workspace, else `~/TATA`.

**`--json`** makes a command print the service's response as JSON instead of text. Progress of long
runs goes to stderr, so stdout stays one JSON document; with `--json` progress is left out entirely.

**Exit codes:** `0` success; `1` error (with `--json`, `{"error": "…"}` on stdout, or the command's
own result shape, as when `tata rubric validate` reports `{"valid": false, "problems": […]}`, or
`tata publish --yes` refuses a changed plan or sends nothing because its students were held back,
with the reason on stderr); `2` usage error; `3` the run finished but some students failed. Running again retries only what failed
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
| `import_assignment` | write | Add a Canvas assignment to the workspace (graded discussions and quizzes are detected) |
| `list_canvas_discussions` | read (Canvas) | A course's discussion topics and which assignments use them |
| `link_discussion` | write | Grade an assignment from a discussion topic's posts, or unlink it |
| `set_quiz_answer` | write | One quiz question's reference answer (or one version's) |
| `set_grade_access` | write (Canvas) | Hold new grades until released, hide grades already shown, or release them to students |
| `publish_quiz_questions` | write | Classic quiz: per-question scores and comments, dry run then confirmed with its plan id |
| `quiz_question` | read | One question across the class, with each student's answer and ratings |
| `quiz_key` | write | Write the reference-answer file to fill in, and list what is missing |
| `import_quiz_report` | write | A New Quiz's questions and answers from its Student Analysis CSV (a classic quiz's come with fetch) |
| `import_topic` | write | Import an ungraded discussion topic (no assignment grades it); never published |
| `discussion_thread` | read | The whole topic as Markdown, replies under what they answer |
| `discussion_participation` | read | Each student's posts, replies, words, lateness, and whether they meet the requirements |
| `get_grading_setup`, `set_grading_setup` | read / write | Rubric, model, prompts, parallelism, visual grading |
| `rename` | write | A local name for a course or assignment |
| `remove` | write | Take a course or assignment out of TATA; importing it again brings it back |
| `assignment_status` | read | Every student: late/missing, stage state and errors, score, edits with their source, reviewed or not |
| `course_progress` | read | Each assignment of a course: submitted, graded, reviewed, sent, mean |
| `get_submission` | read | The Markdown the model grades, plus file and image names |
| `get_grade` | read | Per criterion: levels, effective and model rating, feedback, reasoning, points, edit |
| `set_override` | write | Change a rating and/or feedback, or `clear` to restore the model's |
| `set_reviewed` | write | Mark a grade as reviewed by the TA, or not |
| `run_stages`, `job_status`, `list_jobs`, `cancel_job` | write / read | Background runs; poll until the job is no longer `running` |
| `analyze_assignment` | read | Class statistics and per-criterion breakdown; `write: true` saves the report |
| `check_similarity`, `list_similar_pairs`, `compare_pair` | write / read | Overlap within one assignment; a pair with its shared spans |
| `set_similarity_template` | write | A starter file whose text never counts; rechecks |
| `check_course_similarity`, `course_similarity` | write / read | Repeat overlap across a course; `unchecked` lists what was left out and why |
| `get_rubric`, `validate_rubric`, `save_rubric` | read / write | Library rubrics |
| `draft_rubric` | write (model) | Draft a rubric from the instructions; `save_as` stores it |
| `list_submissions` | read (Canvas) | Each student's status, lateness, deduction, and publishable score |
| `set_submission_statuses` | write (Canvas) | Late/missing/extended/excused for a list of students; a preview unless `confirm: true` |
| `submission_status_log` | read | Status changes made from TATA |
| `get_settings`, `set_setting` | read / write | Any setting at the workspace, a course, or an assignment (`value: null` resets) |
| `get_prompt`, `save_prompt` | read / write | Library prompts |
| `rename_library_item`, `delete_library_item` | write | Rubrics, prompts, and models; delete is refused while in use |
| `list_model_presets`, `list_catalog_models`, `list_available_models`, `test_model`, `save_model` | read / write | Models; keys are never accepted (name an environment variable, or `tata secret set`) |
| `get_canvas_rubric`, `import_canvas_rubric`, `link_canvas_rubric`, `fill_rubric_notes` | read / write | Grade with the instructor's Canvas rubric |
| `rubric_sync_status`, `pull_canvas_rubric`, `push_rubric_to_canvas` | read / write (Canvas) | Keep a linked rubric in step; `push_rubric_to_canvas` is a dry run unless `confirm: true`, and reads the rubric back. See [canvas.md](canvas.md#rubrics-on-canvas-import-link-sync) |
| `export_grades` | write | Every effective grade as JSON, and `grades.csv` (plus `quiz-questions.csv` for a quiz graded per question), under `export/` |
| `publish_grades` | write (Canvas) | A dry run unless `confirm: true` with the dry run's `plan_id`; takes every CLI option |

A typical agent loop: `workspace_status` → `set_grading_setup` → `run_stages` and poll
`job_status` → `assignment_status` → `get_grade` / `get_submission` → `set_override` where the
model was wrong → `publish_grades` (dry run; read `blockers`, `hand_graded`, `skipped`; then the
same options with `confirm: true` and the returned `plan_id`). What publishing does on Canvas,
case by case, is in [canvas.md](canvas.md).

## The agent skill

`skills/tata/` is an [Agent Skill](https://agentskills.io): `SKILL.md` covers the workflow, the
ground rules (Canvas writes only after the TA's yes, grades posted manually, no secrets in chat, no
bulk overrides), and what to do when something goes wrong. Its `references/` hold the command and
tool map and the publishing details. The `tata` binary carries a copy that matches its version:

```sh
tata skill                          # print it (SKILL.md, then each reference)
tata skill --install ~/.claude/skills   # write it as a skill folder: ~/.claude/skills/tata/
```

The repository is also a Claude Code plugin marketplace (`.claude-plugin/`). The plugin bundles the
skill and registers `tata mcp`:

```text
/plugin install tata --marketplace TeddyHuang-00/TATA
```

The MCP server's instructions repeat the ground rules for clients that load no skills. Tests keep
the skill in step with the code: every `tata …` command it names must exist, and its tool table
must list exactly the tools the server offers.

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
tata secret status          # which are set, and from the keyring or the environment (never the values)
tata secret clear deepseek
```

A secret saved in a **locked** keyring is not missing: `secret status` says "saved, but the
keyring is locked", `status` says "token saved, but the keyring is locked", and Canvas commands
fail with that reason rather than "no Canvas access token is saved". Unlock the keyring (log in to
the desktop session, or open the keyring manager), or put the secret in the environment or the
workspace `.env`.

## Two front ends at once

Only one front end runs an assignment's pipeline at a time. A second attempt is refused ("MCP is
already running this assignment"), and the app shows "Running in MCP". A crashed process's lock
expires after 90 seconds. Reading and editing grades are always allowed.

## Updates

`tata update --check` reports whether a newer release exists; `tata update` installs it with the
official installer when this copy came from one, and prints a download link otherwise. Only the
program changes, never the workspace. `TATA_NO_UPDATE_CHECK=1` turns the app's check at launch off.
