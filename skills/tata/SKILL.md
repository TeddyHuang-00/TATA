---
name: tata
description: Grade Canvas assignments with TATA (TATA-Assisted Teaching Assistant) through its `tata` command line or its `tata mcp` server. Covers importing assignments, choosing a rubric and model, running the grading pipeline, reviewing and correcting grades, similarity checks, late/missing statuses, and publishing grades to Canvas without leaking them to students early. Use whenever the user mentions TATA or the `tata` command, a TATA workspace, grading Canvas submissions with an LLM, or posting TATA grades, rubrics, or statuses to Canvas.
---

# Using TATA as an agent

TATA grades students' Canvas submissions with an LLM against a rubric. A human TA reviews the
grades and decides what reaches Canvas. You do the legwork: import, run, check, correct, prepare
the publish plan. **The TA makes every decision that students or Canvas will see.**

Two ways in, over the same operations and the same workspace:

- **CLI**: `tata <command>`. Add `--json` to any command for one JSON document on stdout. Progress
  goes to stderr.
- **MCP**: `tata mcp` over stdio. Tool names are in
  [references/commands.md](references/commands.md), next to the matching commands.

Use whichever one your session has. If neither works, check `tata --version`. To install TATA, see
<https://github.com/TeddyHuang-00/TATA#install>.

## Ground rules

These are the behaviours the TA expects. Do not trade them away for speed.

1. **Canvas writes need the TA's go-ahead for that write.** Every write starts as a preview:
   `publish` without `--yes`, `late set|apply` without `--yes`, `rubric push` without `--yes`
   (MCP: `confirm: false`). Show the TA the preview, say what will change, and wait for a clear
   yes. Approval covers that plan only. A changed plan, another student, or other options need a
   new yes. Reading Canvas (courses, assignments, fetch, dry runs) is always fine.
2. **Students must not see grades before the TA has reviewed them.** Before publishing, the
   assignment's **grade posting policy must be Manual** in Canvas: the dry run says
   `visibility: held`. If the dry run says `VISIBLE`, offer `tata grades hold <target>` (MCP
   `set_grade_access`, `access: "hold"`), which only keeps grades back. A grade the student can
   already see shows a change at once, even when held. The dry run then names those students as
   a blocker; hiding them (`tata grades hide`) changes what students see, so ask first. Release
   grades (`tata grades release`) only when the TA says the review is done. Pass
   `--allow-unmuted` / `allow_unmuted` only when the TA asks for it in so many words.
3. **Never overwrite a person's work by default.** Grades entered on Canvas by hand are kept
   (`hand_graded`). Use `--overwrite` only on request. Do the same with `--replace-rubric` and
   `rubric push --yes`.
4. **Secrets never pass through you.** Never ask for the Canvas token or an API key in chat. Never
   print `.env` or keyring contents, and never put a key on a command line. The TA runs
   `tata secret set canvas` (or `tata secret set <model>`) in their own terminal. In Claude Code
   they can type `! tata secret set canvas`. `tata secret status` tells you what is set and where
   it comes from, without the values. MCP never accepts secrets.
5. **Rubric notes stay private.** Criterion descriptions and level guidance often give the answer
   away. They go to Canvas only when `publish.sync_descriptions = true`. Never turn that on unless
   the TA asks.
6. **Student data stays put.** Submissions, names, and grades go to the configured model and to
   Canvas, nowhere else. Refer to students by id in anything you write outside the workspace.
7. **The model drafts and the TA decides.** Spot-check grades. Correct a criterion with an
   override and a short reason in the feedback. Don't bulk-override a whole class to hit a target
   distribution. Report what you changed.
8. **Let runs be incremental.** Stages skip students whose inputs did not change, and a rerun
   retries only failures. Use `--unscored` after a model or rubric change when only new students
   need grading. Use `--student a,b` for a few students again. Use `--force` only when the TA wants
   everything regraded, because it costs model time.

## Identifiers and workspace

- An assignment is `<course id>/<assignment id>` (Canvas ids), for example `12345/67890`. In MCP
  it is `course_id` + `assignment_id`.
- A student is their Canvas user id. Get ids from `tata scores <target>` (sorted by name, with
  the id) or `tata status <target>`.
- The workspace comes from `--workspace`, then `TATA_WORKSPACE`, then the current folder if it is
  a workspace, then `~/TATA`. Run `tata status` first to see which one is in use, the Canvas
  connection, and what is imported.
- A setting is `section.key` and is set at three levels: workspace < course < assignment
  (`tata config show|set|reset [<course>[/<assignment>]] key [value]`).

## The workflow

```
status → import → setup → run → review (grade/override) → [similarity] → [late] → publish (dry run → TA yes → send) → verify
```

1. **Orient.** Run `tata status` and `tata secret status`. If the token is missing, stop and ask
   the TA to set it (rule 4).
2. **Import.** Use `tata courses`, then `tata assignments <course> [--module M] [--search text]`,
   then `tata import <course>/<assignment>`. To import by filter, run
   `tata import <course> --search "Lab 3"`. When the filter matches several assignments it needs
   `--yes`, so show the TA the matches first. Importing only writes local files. A graded
   discussion imports like any assignment and is graded from each student's posts and replies.
   When a course grades a discussion through an assignment that collects nothing itself, find the
   topic with `tata discussions <course>` and run `tata discussion link <target> <topic>`. An
   ungraded topic imports on its own with `tata discussion import <course> <topic>`; nothing is
   ever published for it. For discussions, `tata discussion participation <target>` counts each
   student's posts and replies against the `discussion.*` settings, and a rubric criterion with
   `[criterion.each]` rates every reply on its own. A classic quiz's answers come with
   fetch; a New Quiz's from its Student Analysis CSV, which the TA downloads:
   `tata quiz import <target> <file>`. Criteria with
   `question = "Q1"` grade each answer on its own; `tata quiz key <target>` writes the reference
   answers file for the TA to fill in, and `tata quiz question <target> Q1` shows one question
   across the class. Never post a quiz total unless the TA asks (`--quiz-total`): for a classic
   quiz use `tata quiz publish` (dry run first), for a New Quiz the export's `quiz-questions.csv`.
3. **Set up.** Run `tata setup <target>` to see the current setup, then
   `tata setup <target> --rubric NAME --provider MODEL [--prompts a,b]`. If the assignment
   already has a rubric on Canvas, prefer it:
   - `tata rubric canvas <target>` says what to do.
   - `tata rubric import` grades with the Canvas rubric, and the model writes the missing notes.
   - `tata rubric link` applies when the local rubric already matches the Canvas one.

   Check the model with `tata model test MODEL` before a big run.
4. **Run.** `tata run <target>` runs fetch → convert → grade → score. Long runs: run it in the
   background, or in MCP use `run_stages` and poll `job_status` until it is no longer `running`.
   Exit code 3 means some students failed. Read `tata status <target>` for the errors, fix the
   cause, and run again; only the failures are retried. Only one front end runs an assignment at
   a time. "Already running in …" means wait; don't kill the other process.
5. **Review.** Use `tata scores`, `tata analyze` for outliers and criteria that everyone missed,
   `tata grade <target> <uid>`, and `tata submission <target> <uid>` (the text the model saw).
   Correct with
   `tata override <target> <uid> <criterion> --rating <level> --feedback "…"`, or undo with
   `--clear`. Criterion ids and level names come from `tata grade`. Then summarise for the TA:
   the distribution, which students you checked, which overrides you made, and anything that
   needs their judgement.
6. **Integrity (optional).** Run `tata similarity <target> --check` and look at a pair with
   `tata compare <target> A B`. Exclude starter code with `--template FILE`. Across a course, run
   `tata integrity <course> --check`. Report overlap as something to look into, never as a
   finding of misconduct.
7. **Late, missing, extended, excused (optional).** `tata submissions <target>` shows each student's
   Canvas status, and marks submissions TATA has `not fetched`. To change one, run `tata late set
   <target> <uid> late --days 2` and show the preview. Add `--yes` only after the TA approves. For
   many students, `tata late apply <target> file.csv` takes `uid,status[,days]` lines.
8. **Publish.** See [references/publishing.md](references/publishing.md). In short:
   1. Run `tata publish <target>` (a dry run, saved as the plan).
   2. Read it: `visibility`, *Cannot send yet* (blockers), held back students, `hand_graded`,
      students marked missing, and the rubric action.
   3. Tell the TA what will happen and wait for a yes.
   4. Run `tata publish <target> --yes` with **the same options** as the dry run.
   5. The send verifies itself. Afterwards, `tata publish <target> --verify-only` re-checks.

   Exit 1 on `--yes` means nothing was sent or something was refused. The reason is on stderr.
   Tell the TA that the hidden grades are theirs to release in Canvas after review.

## Reading results

- Exit codes: `0` ok · `1` error, refused, or nothing sent (with `--json`, `{"error": "…"}` or the
  command's own result) · `2` usage error · `3` run finished but some students failed.
- With `--json`, parse stdout only. Read stderr for warnings and the reasons for a refusal.
- Grades, edits, and runs appear in the other front ends (the desktop app, the CLI, MCP) within a
  second. Settings files are read when an operation starts.
- `tata <command> --help` is the reference for options. Trust it over memory when they disagree.

## When something goes wrong

| Symptom | What to do |
|---|---|
| `token missing` / "no Canvas access token" | Ask the TA to run `tata secret set canvas` themselves. |
| "saved, but the keyring is locked" | The token exists, so don't ask for a new one. The TA unlocks their keyring (by logging in to the desktop, or with their keyring manager), or sets `CANVAS_ACCESS_TOKEN` themselves. Never run unlock commands that need their password. |
| "Canvas rejected the access token" (401) | The token expired or was revoked. The TA makes a new one in Canvas settings and sets it again. |
| "not among your active courses" | The course is not one the TA teaches, or the id is wrong. Check `tata courses --all`. |
| Run exits 3 | `tata status <target>` shows the per-student errors. Fix the cause (model down, file type), then run again. |
| "no rubric is chosen" | Run `tata setup <target> --rubric NAME`, or `tata rubric import <target>`. |
| Publish blocker: rubric mismatch | Show the TA the mismatch. Options: `rubric import`/`link` to use Canvas's rubric, `--replace-rubric`, or `--no-rubric` for scores only. The TA chooses. |
| Publish: `VISIBLE` | Offer `tata grades hold <target>` (keeps grades back), then run the dry run again. Canvas's own "muted" state is not enough. |
| Publish: "can already see their grade" | Those grades are posted, so a change would show at once. The TA hides the grades in Canvas, or you leave those students out with `--student`, as the TA chooses. |
| `--yes`: "the plan changed" | Something moved since the dry run (an edit, SpeedGrader, other options). Run the dry run again, show the differences, and ask again. |
| `--yes` exits 1 "nothing to post" | Every student was held back (not graded, rubric changed, hand-graded). Explain why; don't reach for `--overwrite`. |
| "Already running in MCP/app" | Another front end holds the run. Wait. A crashed lock expires after 90 seconds. |

## More

- [references/commands.md](references/commands.md): every CLI command with its MCP tool.
- [references/publishing.md](references/publishing.md): how publishing decides each student, and
  how to read a dry run.
- Full docs: `docs/agents.md`, `docs/canvas.md`, and `docs/guide.md` in the TATA repository.
