# Publishing grades to Canvas

Publishing is the only step students can see, so it has the most rules. The full behaviour is in
`docs/canvas.md` in the TATA repository. This page is what an agent needs to do it right.

## Before the dry run

- Every student who should be published has a current grade: `tata status T` shows no failures
  and no stale grades. A rubric changed after grading means those students are held back.
- The TA has reviewed the grades, or said they will review them in Canvas while the grades are
  hidden.
- The assignment is **muted** in Canvas. Only the TA can do this, in the Canvas UI: Canvas
  ignores API writes to `muted`.

## The dry run

`tata publish T [options]` (MCP: `publish_grades` with `confirm: false`) reads Canvas, sends
nothing, and saves the plan under its options. Read these parts of it:

| Part | What it means | What you do |
|---|---|---|
| `visibility: hidden` | Students cannot see grades until the TA releases them | Good |
| `visibility: VISIBLE …` | Students would see grades at once. This is also a blocker. | Ask the TA to mute the assignment, then run the dry run again |
| Cannot send yet (`blockers`) | For example a rubric mismatch, another front end running, or not muted | Explain each one. The TA picks the fix. |
| Grades to post (`grades`) | Score, points per criterion, comments. Rows already matching Canvas are marked. | Summarise: how many, the range, and anything odd |
| Held back (`skipped`) | Not on the roster, excused, no submission, not graded yet, or the rubric changed | List them with their reasons |
| Graded by hand (`hand_graded`) | Canvas has a score that TATA did not post | Kept. Mention them. Use `--overwrite` only on request. |
| Mark missing (`mark_missing`) | Never submitted and past their own due date | These will be marked missing. Skip with `--no-mark-missing` if the TA prefers. |
| Rubric | Reuses #id, attaches #id, creates one, or replaces #id | Point out a create or a replace |
| `plan_id` | Covers every value above and the options | MCP: send it back with `confirm: true` |

Several plans can be reviewed and then each one sent, for example one per `--student`. The CLI
keeps the last dry run for each set of options.

## Sending

Only after the TA says yes to that plan:

- CLI: `tata publish T --yes` with **exactly the dry run's options**. `--allow-unmuted` is the one
  option outside the plan; add it only if the TA asked for it.
- MCP: `publish_grades` with the same fields, `confirm: true`, and the `plan_id`.

TATA then reads Canvas again and refuses if anything changed ("the plan changed",
"Canvas changed since planning"). It sends, then reads every row back. A row that Canvas released
to students (`posted_at` set) fails the send and names those students. The grades were still
recorded.

Exit 1 with nothing sent is a refusal, not a crash. Read stderr, tell the TA, and don't retry with
stronger options on your own.

## After

- `tata publish T --verify-only` compares Canvas with the plan at any time.
- The summary counts rows posted, hidden, and visible. **Releasing hidden grades is the TA's step
  in Canvas** (unmute, or post the grades) after their review. Say so when you report back.
- Changing a grade later: override it in TATA, then dry-run and send again. Rows that already
  match are not sent again.
