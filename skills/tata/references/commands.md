# CLI commands and MCP tools

Each row is one operation. `T` is `<course id>/<assignment id>`, `UID` a Canvas user id. Every
command takes `--json` and `--workspace DIR`. In MCP an assignment is `course_id` +
`assignment_id`, and a student is `student_id`. **W** marks a write to Canvas: it always needs a
confirmation, and that comes from the TA (see SKILL.md, rule 1).

## Workspace, Canvas, import

| CLI | MCP | Notes |
|---|---|---|
| `tata init [--canvas URL]` | — | Creates a workspace. Run it only when the TA asks for a new one. |
| `tata status` | `workspace_status` | Canvas address, where the token comes from, the library, what is imported |
| `tata secret status` | — | Which secrets are set, and from where. Never shows values. |
| `tata secret set canvas` / `set MODEL` / `clear NAME` | — | **The TA runs these themselves.** Never pipe a secret in for them. |
| `tata courses [--all]` | `list_canvas_courses` | Teaching courses by default |
| `tata assignments COURSE [--module M] [--search TEXT]` | `list_canvas_assignments` (`module`, `search`) | M is a module id or a unique part of its name |
| `tata import T [T…]` / `tata import COURSE --search TEXT [--module M] [--yes]` | `import_assignment` | Local only. `--yes` is needed when a filter matches several assignments. Graded discussions and quizzes are detected (`source`). |
| `tata discussions COURSE` | `list_canvas_discussions` | Topics, whether graded (`assignment_id`), group, and `used_by` imported assignments |
| `tata discussion link T TOPIC` / `tata discussion unlink T` | `link_discussion` (`topic_id`, omit to unlink) | Local only. Grades an assignment that collects nothing itself from a topic's posts; fetch again afterwards. |
| `tata quiz import T FILE` | `import_quiz_report` (`path`) | A quiz's answers from its Student Analysis CSV (needed for New Quizzes; a classic quiz's come with fetch); bank questions become variants of Q1, Q2, … Then convert, grade, score |
| `tata grades hold\|hide\|release T` **W** | `set_grade_access` (`access`) | hold: new grades wait until released (posting policy Manual); hide: hide grades already shown; release: show every graded student their grade |
| `tata quiz answer T Q1 TEXT [--version ITEM]` | `set_quiz_answer` (`label`, `answer`, `item_id`) | One question's reference answer ("" removes it); changed answers regrade on the next run |
| `tata quiz publish T [--student UID]` | `publish_quiz_questions` (`confirm: false`) | Classic quiz only: dry run of per-question scores and comments, with `plan_id` |
| `tata quiz publish T --yes --plan ID` **W** | `publish_quiz_questions` (`confirm: true`, `plan_id`) | Sends exactly that plan; Canvas totals each attempt |
| `tata quiz question T Q1` | `quiz_question` | One question across the class: each student's answer, version, and ratings, to check consistency |
| `tata quiz key T` | `quiz_key` | Writes `quiz/key.toml` (every question and version, answers blank) when missing; lists questions still without a reference |
| `tata discussion import COURSE TOPIC` | `import_topic` | An ungraded topic (no assignment grades it), under the topic's id; graded here, never published |
| `tata discussion participation T` | `discussion_participation` | Posts, replies, words, late entries, replies received, and `meets` against `discussion.required_posts` / `required_replies` / `min_words` (set with `tata config set`) |
| `tata discussion thread T [--student UID]` | `discussion_thread` | The whole topic as Markdown, replies under what they answer; for context, not grading |
| `tata rename T|COURSE "Name"` | `rename` | The name in TATA only. Canvas keeps its own. |
| `tata remove T|COURSE` | `remove` | Only when the TA asks. Canvas is not touched, and importing again brings it back, grades included. |

## Setup, library, models, settings

| CLI | MCP | Notes |
|---|---|---|
| `tata setup T [--rubric R] [--provider P] [--prompts a,b] [--max-parallel N] [--visual true|false]` | `get_grading_setup`, `set_grading_setup` | Without flags, shows the setup |
| `tata rubric show|validate|save` | `get_rubric`, `validate_rubric`, `save_rubric` | Library rubrics (TOML) |
| `tata rubric draft T [--save-as NAME]` | `draft_rubric` | Calls the model |
| `tata rubric canvas T` | `get_canvas_rubric` | What Canvas has, and what TATA suggests doing |
| `tata rubric import T` | `import_canvas_rubric` | Grade with the Canvas rubric. The model writes the missing notes. |
| `tata rubric link T` | `link_canvas_rubric` | The local rubric already matches the Canvas one |
| `tata rubric fill T` | `fill_rubric_notes` | Notes for criteria that have none |
| `tata rubric sync T` / `pull T` | `rubric_sync_status`, `pull_canvas_rubric` | Pull keeps local notes |
| `tata rubric push T [--yes]` **W** | `push_rubric_to_canvas` (`confirm`) | A dry run unless confirmed. Notes go only with `publish.sync_descriptions`. |
| `tata prompt show|save` | `get_prompt`, `save_prompt` | |
| `tata library list|rename|delete` | `rename_library_item`, `delete_library_item` | Delete is refused while an item is in use |
| `tata model presets|available|test|add|default` | `list_model_presets`, `list_catalog_models`, `list_available_models`, `test_model`, `save_model` | Keys are never accepted. Give `--key-env VAR`, or ask the TA to run `tata secret set`. Re-adding a model keeps its key. Presets `claude-code` and `codex` run those tools on the TA's own plan (no key; the TA signs in to them once). |
| `tata config show|set|reset [COURSE[/ASSIGNMENT]] key [value]` | `get_settings`, `set_setting` (`value: null` resets) | Levels: workspace < course < assignment |

## Grading and review

| CLI | MCP | Notes |
|---|---|---|
| `tata run T [-s fetch,convert,grade,score] [--unscored] [--student a,b] [--force]` | `run_stages` (`student_ids`, `unscored`, `force`) → `job_status`, `list_jobs`, `cancel_job` | Incremental. In MCP, poll `job_status` until it is no longer `running`. Exit 3 means some students failed. |
| `tata status T` | `assignment_status` | Per student: stages, errors, late/missing, score, edits. Also the publish visibility. |
| `tata progress COURSE` | `course_progress` | Each assignment: submitted, graded, reviewed, sent |
| `tata scores T [--by-uid]` | `assignment_status` | Score, id, and name, sorted by name |
| `tata grade T UID` | `get_grade` | Per criterion: levels, model and effective rating, feedback, reasoning |
| `tata submission T UID` | `get_submission` | The Markdown the model graded |
| `tata override T UID CRIT --rating L [--feedback "…"]` / `--clear` | `set_override` | Recorded as an edit from the CLI or MCP |
| `tata review T UID… [--clear]` | `set_reviewed` | Only when the TA says they looked at the grade. Grading again or an override undoes it. |
| `tata analyze T` | `analyze_assignment` (`write`) | Class statistics, per criterion |
| `tata export T` | `export_grades` | JSON and `grades.csv` under `export/`; for a quiz graded per question also `quiz-questions.csv` (points and comment per question) |

## Integrity

| CLI | MCP | Notes |
|---|---|---|
| `tata similarity T [--check] [--template FILE | --no-template]` | `check_similarity`, `list_similar_pairs`, `set_similarity_template` | Starter code passed as the template never counts |
| `tata compare T A B` | `compare_pair` | Shared passages |
| `tata integrity COURSE [--check]` | `check_course_similarity`, `course_similarity` | Repeat overlap across a course |

## Canvas statuses and publishing

| CLI | MCP | Notes |
|---|---|---|
| `tata submissions T` | `list_submissions` | Canvas status, lateness, deduction, publishable score, and submissions never fetched (`not fetched`) |
| `tata late set T UID STATUS [--days N] [--yes]` **W** | `set_submission_statuses` (`confirm`) | STATUS: none, late, missing, extended, or excused. A preview without yes. |
| `tata late apply T FILE.csv [--yes]` **W** | `set_submission_statuses` | `uid,status[,days]` lines |
| `tata log T` | `submission_status_log` | Status changes made from TATA |
| `tata publish T [options]` | `publish_grades` (`confirm: false`) | A dry run, saved as the plan for these options |
| `tata publish T --yes [same options]` **W** | `publish_grades` (`confirm: true`, `plan_id`) | Sends exactly the reviewed plan, then reads it back |
| `tata publish T --verify-only` | `publish_grades` (`verify_only`) | Compares Canvas with the plan. Sends nothing. |

Publish options (the MCP fields have the same names in snake_case): `--student UID`,
`--ungraded-only`, `--no-rubric`, `--no-mark-missing`, `--replace-rubric`, `--overwrite`,
`--allow-unmuted`, `--quiz-total`. The last four are the TA's call (SKILL.md, rules 2 and 3).
A quiz's send is refused without `--quiz-total`: Canvas scores a quiz from its questions, so
offer `tata export` and its `quiz-questions.csv` first.

## Not available to agents

- No MCP tool for secrets, `update`, `migrate`, or `init`. Use the CLI, and for secrets let the TA
  do it.
- Discussion topics cannot be listed, fetched, or graded. Only assignment submissions can.
