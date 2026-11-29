# Using TATA from agents and scripts

TATA has three front ends over one operations layer (`crates/tata-service`):
the desktop app, the `tata` CLI, and the `tata mcp` server. They share the
workspace and its state database, so changes made in one show up in the others.
Every edit records **which front end made it** (`gui`, `cli`, `mcp`) and never
who is behind it.

## MCP (local, stdio)

Register the server with your MCP client. For Claude Code, run:

```sh
claude mcp add tata -- tata mcp --workspace ~/TATA
```

or put the equivalent in a project `.mcp.json`:

```json
{
  "mcpServers": {
    "tata": { "command": "tata", "args": ["mcp", "--workspace", "/home/you/TATA"] }
  }
}
```

Secrets come from the environment or the workspace `.env`
(`CANVAS_ACCESS_TOKEN`, provider keys via `${VAR}` in the provider file or
`TATA_<PROVIDER>_API_KEY`). Tool results never contain secrets.

| Tool | Kind | What it does |
|---|---|---|
| `workspace_status` | read | Canvas connection, library rubrics/prompts/providers, imported assignments |
| `list_canvas_courses`, `list_canvas_assignments` | read (Canvas) | What can be imported |
| `import_assignment` | write | Add a Canvas assignment to the workspace |
| `get_grading_setup`, `set_grading_setup` | read / write | Rubric, provider, prompts, parallelism, visual evaluation |
| `assignment_status` | read | Every student: late/missing, convert/grade state and errors, score, edits with source |
| `get_submission` | read | The Markdown the model grades, plus file and image names |
| `get_grade` | read | Per criterion: levels, effective vs. model rating, feedback, model reasoning, points, edit |
| `set_override` | write | Change a criterion's rating/feedback, or `clear` to restore the model's |
| `run_stages`, `job_status`, `list_jobs`, `cancel_job` | write / read | Background runs; poll until the job is no longer `running` |
| `get_rubric`, `validate_rubric`, `save_rubric` | read / write | Library rubrics |
| `draft_rubric` | write (model) | Draft a rubric from the assignment's instructions; `save_as` stores it |
| `rename` | write | A local name for a course or assignment (Canvas keeps its own) |
| `analyze_assignment` | read | Class statistics and per-criterion breakdown |
| `check_similarity`, `list_similar_pairs`, `compare_pair` | write / read | Overlap within one assignment; a pair side by side with shared spans |
| `set_similarity_template` | write | Starter file (any convertible format) whose text never counts; rechecks |
| `check_course_similarity`, `course_similarity` | write / read | Every assignment of a course; repeat pairs and students, `unchecked` with reasons |
| `publish_grades` | write (Canvas) | Dry run unless `confirm: true` |

## CLI with `--json`

Every command accepts `--json` and prints the same shapes the MCP tools return:

```sh
tata --json status 12345/67890           # students, stage state, scores
tata --json grade 12345/67890 4242      # one student's criteria
tata override 12345/67890 4242 style --rating correct
tata override 12345/67890 4242 style --clear
tata --json run 12345/67890 -s convert,grade,score   # progress on stderr only
tata rename 12345/67890 "Lab 1"           # or a course: tata rename 12345 "CS 1010"
tata similarity 12345/67890 --template starter.ipynb   # or --no-template
tata integrity 12345 --check              # check every assignment, then the course view
tata --json model presets                 # provider presets (models.dev catalog, bundled)
tata model available deepseek             # models the server offers now
tata model test deepseek                  # a one-word request
```

Exit codes: `0` success, `1` error (with `--json`, `{"error": "…"}` on stdout),
`2` usage error, `3` the run finished but some students failed. Rerunning only
retries what failed or changed.

## Running from two places at once

Only one front end runs an assignment's pipeline at a time. A second attempt
is refused with "MCP is already running this assignment", and the app shows
"Running in MCP". If a process crashes, its lock expires after 90 seconds.
Reads and overrides are always allowed.

## Updating

`tata update --check` reports whether a newer release exists (`--json` for agents); `tata update` installs it with the official installer. Only the program changes; the workspace is never touched.

## Secrets

The CLI and MCP server read the Canvas token and model API keys from the system keyring, where
the app's Setup saves them, then from the environment (`CANVAS_ACCESS_TOKEN`,
`TATA_<MODEL>_API_KEY`) and the workspace's `.env`. To save one from the command line:

```sh
tata secret set canvas          # prompts without echo; or pipe the value in
tata secret set deepseek        # a model's API key
tata secret status              # which are set (never the values)
```
