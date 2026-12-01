# TATA and Canvas

Everything TATA reads from or writes to Canvas, and the rules it follows when the cases get
complicated: rubrics that already exist, students who never submitted, grades someone entered by
hand, and partial publishes. For day-to-day use see the [guide](guide.md); for the command line and
MCP see [agents.md](agents.md).

- [Where Canvas is touched](#where-canvas-is-touched)
- [Connecting](#connecting)
- [Importing an assignment](#importing-an-assignment)
- [Fetching submissions](#fetching-submissions)
- [Submission status: late, missing, extended, excused](#submission-status-late-missing-extended-excused)
- [How a rubric looks on Canvas](#how-a-rubric-looks-on-canvas)
- [Publishing grades](#publishing-grades)
- [Requests, retries, and errors](#requests-retries-and-errors)
- [Which front end can do what](#which-front-end-can-do-what)

## Where Canvas is touched

TATA only talks to Canvas in the operations below. Grading, scoring, edits, and similarity are
entirely local.

```mermaid
flowchart LR
    subgraph Reads["Read only"]
        C1[List courses]
        C2[List assignments]
        C3[Import an assignment]
        C4[Fetch: instructions,<br/>submissions, files]
        C5[Students table:<br/>status and lateness]
        C6[Publish dry run]
        C7[Publish --verify-only]
    end
    subgraph Writes["Writes to Canvas"]
        W1[Set one student's status<br/>late / missing / extended / excused / none]
        W2[Publish, confirmed:<br/>create rubric, post grades,<br/>mark non-submitters<br/>past due missing]
    end
    Reads --> Canvas[(Canvas)]
    Writes --> Canvas
```

Writes always need an explicit confirmation (`--yes`, `confirm: true`, or the app's two-step
button), and every write is read back from Canvas afterwards to verify it.

## Connecting

The Canvas **address** lives in `tata.toml`; the **access token** is never written to a file.

```mermaid
flowchart TD
    A[Canvas call] --> B{Address set<br/>in tata.toml?}
    B -- no --> E1["Error: the Canvas address is not set"]
    B -- yes --> C{Token found?<br/>1. system keyring<br/>2. CANVAS_ACCESS_TOKEN<br/>3. workspace .env}
    C -- no --> E2["Error: no Canvas access token is saved"]
    C -- yes --> D[Request]
    D -- 401 --> E3["Canvas rejected the access token"]
```

A course URL pasted as the address (`https://school.instructure.com/courses/123`) is trimmed to the
site.

## Importing an assignment

Importing adds a course folder and an assignment folder to the workspace; nothing is downloaded
yet. Only **active** enrollments are listed; by default only courses where you are a teacher or
TA (`tata courses --all` lists every role).

```mermaid
flowchart TD
    A[Import course/assignment] --> B{Course among your<br/>active Canvas courses?}
    B -- no --> E[Refused: not among your active courses]
    B -- yes --> C[Read the assignment from Canvas]
    C --> D[Create course.toml and<br/>assignment.toml folders]
    D --> F[Local name = Canvas name<br/>rename later changes only TATA's name]
```

## Fetching submissions

Fetch is the first pipeline stage. It saves the instructions, records every student's Canvas status,
and downloads only what changed.

```mermaid
flowchart TD
    A[Fetch] --> B[Read the assignment]
    B --> B2{Instructions<br/>non-empty?}
    B2 -- yes --> B3[Write description.html]
    B2 -- no --> B4[Keep any old description.html]
    B3 & B4 --> C[List every submission row<br/>with user names]
    C --> D{Canvas listed<br/>nothing?}
    D -- yes --> K[Keep all local files and status rows<br/>may be a permission problem]
    D -- no --> E[Save names and status rows<br/>late, missing, excused, deduction]
    E --> F[For each student]
    F --> G{Has a text entry, URL,<br/>or attachments?}
    G -- no --> N[No submission]
    G -- yes --> H{Content hash equals<br/>the last fetch and<br/>files are on disk?}
    H -- yes --> U[Unchanged]
    H -- no --> L[Download: submission.html,<br/>submission-url.txt, attachments<br/>remove files no longer submitted]
    N & U & L --> P{Run cancelled?}
    P -- no --> Q[Delete the raw folder for students<br/>who no longer have a submission]
    P -- yes --> R[Leave folders as they are]
```

- The content hash covers the text body, the URL, and each attachment's id, name, update time,
  and size. A new attempt with different files is downloaded again; everything after it (convert,
  grade, score) is redone because its input changed.
- Only the **current attempt** is fetched.
- Duplicate attachment names are made unique; characters that are unsafe in file names are
  replaced.

## Submission status: late, missing, extended, excused

Canvas's own late policy decides deductions. TATA shows each student's status and lets you change
it; the status shown follows this order:

```mermaid
flowchart TD
    A[Submission row] --> B{excused?}
    B -- yes --> X[excused]
    B -- no --> C{late_policy_status<br/>set by a person?}
    C -- yes --> Y[that status:<br/>late / missing / extended / none]
    C -- no --> D{Canvas computed<br/>missing?}
    D -- yes --> M[missing]
    D -- no --> E{Canvas computed<br/>late?}
    E -- yes --> L[late]
    E -- no --> O[none]
```

Changing a status:

```mermaid
sequenceDiagram
    participant U as You
    participant T as TATA
    participant C as Canvas
    U->>T: student, status, days (late only)
    T->>T: validate (days only with "late", finite, ≥ 0)
    T->>C: read the row (before)
    T->>C: PUT late_policy_status / excuse / seconds_late_override
    T->>C: read the row again (after)
    T->>T: append changed fields to logs/submission_changes.jsonl
    alt status or seconds late differ from the request
        T-->>U: error: Canvas did not apply the change
    else
        T-->>U: before → after
    end
```

| Status | Sent to Canvas | Effect |
|---|---|---|
| `none` | `late_policy_status = none` | Clears a manual status; no deduction. |
| `late` | `late_policy_status = late`, optional `seconds_late_override` | Canvas's late policy deducts by the days late. |
| `missing` | `late_policy_status = missing` | Canvas's missing-submission policy applies. |
| `extended` | `late_policy_status = extended` | Not late, no deduction. |
| `excused` | `excuse = true` | Not counted in the grade. Any other status clears the excuse. |

Several students at once: a CSV of `uid,status[,days]` lines (a header row is fine). Every student
is checked against Canvas first; nothing is sent until you confirm, and each change is then sent
and read back as above. A failed write stops the rest.

**Scores in the students table** are on Canvas's scale (the same conversion as publishing, below):
*content* is what TATA would publish, *final* subtracts Canvas's late deduction. With no network the
saved rows are shown without scores rather than on the local rubric's scale.

## How a rubric looks on Canvas

The local rubric is **not** copied verbatim. Publishing converts it so students see only names
and generic labels, on Canvas's points.

```mermaid
flowchart TD
    A[Local rubric] --> B{Canvas points_possible > 0?}
    B -- no --> E1[Refused: set points on Canvas first]
    B -- yes --> C{Local total > 0?}
    C -- no --> E2[Refused: criteria add up to zero]
    C -- yes --> D[Scale each criterion:<br/>pts × points_possible ÷ local total]
    D --> F[Snap to half points;<br/>the largest criterion absorbs<br/>the rounding so the total stays exact]
    F --> G[Each level's points by the criterion's<br/>own grading rule, on the new scale]
    G --> J{publish.labels}
    J -- coding --> K[Correct / Partial / Incorrect]
    J -- general --> L[Perfect / Flawed / Invalid]
    J -- "auto (default)" --> M{Grading prompts<br/>include 'lab'?}
    M -- yes --> K
    M -- no --> L
```

What is sent and what is not:

| On Canvas | Never sent |
|---|---|
| Rubric title (the Canvas assignment name), criterion **names**, points, rating labels and their points | Criterion descriptions, prompts, model reasoning |
| Per student: total score, each criterion's points and **feedback** (your edit when there is one; empty feedback clears an old comment) | Model's original feedback when you replaced it |

Things to know:

- Every grading rule (standard, strict, round up, half up, custom) is kept, applied to the scaled
  points, so a student's Canvas score is exactly what TATA reports on Canvas's scale.
- Labels: five-level (Likert) scales get Correct / Mostly correct / Partial / Mostly incorrect /
  Incorrect, or Perfect / Good / Fair / Poor / Invalid. Choose the set with `publish.labels`
  (Settings → *Rating labels on Canvas*, `tata config set publish.labels coding`, or MCP
  `set_setting`) at the workspace, a course, or an assignment.
- Canvas cuts long criterion names; a Canvas name of 20 or more characters that is a prefix of
  exactly one local name still matches.

## Publishing grades

### The options

| Option | CLI | MCP `publish_grades` | App (Publish tab) | What it does |
|---|---|---|---|---|
| Dry run | default | `confirm: false` (default) | opens with it; **Check again** | Reads Canvas, sends nothing, saves the plan. |
| Send | `--yes` (sends the last dry run) | `confirm: true` + `plan_id` | **Send to Canvas…** → **Confirm** | Sends exactly the reviewed plan, then verifies. |
| Verify only | `--verify-only` | `verify_only` | (re-check after a send) | Compares Canvas with the plan; sends nothing. |
| Only ungraded rows | `--ungraded-only` | `ungraded_only` | *Only students Canvas has not graded* | Leaves rows Canvas already graded or excused alone. |
| One student | `--student UID` | `student_id` | Review → **Publish this student…** | Plans and sends one student only. |
| Scores only | `--no-rubric` | `no_rubric` | *Scores only* / **Publish scores only** | Posts totals; never reads, creates, or checks a Canvas rubric. |
| Replace rubric | `--replace-rubric` | `replace_rubric` | *Replace the Canvas rubric* / **Replace the Canvas rubric** | Attaches this rubric in place of a mismatched one (the old one stays in the course). |
| Overwrite hand grades | `--overwrite` | `overwrite` | *Replace grades entered on Canvas by hand* | Also replaces grades someone entered on Canvas. |
| No missing marks | `--no-mark-missing` | `no_mark_missing` | *Mark students missing…* off | Leaves non-submitters as they are. |

`--verify-only` cannot be combined with `--yes`. `--missing-only` still works as another name for
`--ungraded-only`.

### Overall flow

```mermaid
flowchart TD
    S[publish] --> R{Rubric chosen<br/>for the assignment?}
    R -- no --> X1[Refused: no rubric is chosen]
    R -- yes --> G[Collect effective grades:<br/>model verdicts + your edits]
    G --> P[Build the plan: reads Canvas only<br/>see 'Building the plan']
    P --> BL[Blockers: rubric mismatch,<br/>a different rubric than publish.json records,<br/>another front end running]
    BL --> F[Apply filters: --student, then --ungraded-only]
    F --> W{Mode}
    W -- dry run --> D[Report the plan, its plan id,<br/>blockers and notes;<br/>save canvas/plan.json]
    W -- verify only --> VO[Read Canvas, diff against the plan]
    W -- send --> B2{Any blocker?}
    B2 -- yes --> X2[Refused, naming it]
    B2 -- no --> ID{plan id equals<br/>the reviewed one?}
    ID -- no --> X3[Refused: the plan changed since<br/>the dry run, with what changed]
    ID -- yes --> E{Anything to send?}
    E -- no --> Z[Nothing sent, no rubric created,<br/>no manifest]
    E -- yes --> EX[Execute: see 'Sending']
    EX --> MAN[Write canvas/publish.json]
```

**The plan id.** A dry run's id covers every score, criterion point and comment, what Canvas has for
each row, who is marked missing, the rubric, and the options. A send must name it. If anything
moved in between (a grade edited in TATA, someone grading in SpeedGrader, other options), nothing is
sent and the error says what changed. The app then shows the new plan; the CLI's `--yes` always
uses the last saved dry run (from any front end) and must be given the same options.

### Building the plan

Every student lands in exactly one bucket.

```mermaid
flowchart TD
    A[Each student with a current local grade] --> B{On the Canvas roster?}
    B -- no --> S1[Skipped: not in the Canvas roster]
    B -- yes --> C{Excused on Canvas?}
    C -- yes --> S2[Skipped: excused on Canvas]
    C -- no --> D{Submitted on Canvas?}
    D -- no --> S3[Skipped: no submission on Canvas]
    D -- yes --> E{Every rating fits the<br/>Canvas criteria?}
    E -- no --> X[Whole plan refused:<br/>'X' is not a rating of 'Y']
    E -- yes --> H{Canvas has a score that is not<br/>what TATA last posted,<br/>nor what it would post now?}
    H -- "yes, no --overwrite" --> HG[Graded on Canvas by hand: kept]
    H -- "no, or --overwrite" --> P[Planned grade, marked as changing<br/>Canvas or already matching]

    N[Students without a current grade] --> N1[Skipped: the rubric changed after<br/>grading, or submitted but not graded yet]

    R[Each Canvas row never submitted,<br/>not excused, no status a person set] --> R0{--no-mark-missing?}
    R0 -- yes --> NM[Not marked: turned off]
    R0 -- no --> R1{Their own due date<br/>passed?}
    R1 -- yes --> MM[Mark missing]
    R1 -- "no, or no due date" --> NM2[Not marked: not due yet / no due date]

    AR[Rubric attached on Canvas?] -- "yes, not scores only" --> CK{Every local criterion name<br/>and points match it?}
    CK -- yes --> RE[Reuse that rubric]
    CK -- "no, --replace-rubric" --> RP[A new rubric replaces it on send]
    CK -- no --> BLK[Blocker: the mismatch, listed]
    AR -- no --> CR[A rubric will be created on send]
```

Notes on the buckets:

- **Graded by hand.** `canvas/publish.json` remembers the score TATA last posted for each student
  (kept across partial publishes). A Canvas score that is neither that nor the planned one was
  entered by someone else, so it is left alone and listed, until you choose to overwrite.
- **Mark missing** uses each student's own due date on Canvas (extensions included). Students not
  yet due, or on an assignment without a due date, are listed instead.
- **Late deductions** already on Canvas are listed and kept; TATA posts the content score and
  Canvas subtracts the deduction.
- **Notes** that do not stop a send: when Canvas posts grades for the assignment manually,
  students see them only after you post them in the gradebook.

### Sending

```mermaid
sequenceDiagram
    participant T as TATA
    participant C as Canvas
    T->>C: read every submission again
    alt a planned row's score or state changed since the plan
        T-->>T: refuse: "Canvas changed since planning", nothing sent
    end
    opt grades to post and not scores only
        alt the attached rubric matches
            T->>C: read it and map criterion ids
        else none attached, or replacing a mismatched one
            T->>C: POST a new rubric, associated for grading
        end
    end
    loop each planned grade
        alt Canvas already has exactly this score, points, and comments
            T-->>T: unchanged, nothing sent
        else
            T->>C: PUT posted_grade (+ rubric_assessment with every comment)
        end
    end
    loop each student to mark missing
        T->>C: PUT late_policy_status = missing
    end
    T->>C: read every submission back
    T-->>T: verified, or list each difference per student
```

- The rubric is created **once**; later publishes reuse it and must match it. If you change the
  local rubric's names or points afterwards, the dry run lists the differences and offers to
  replace the Canvas rubric or publish scores only.
- `canvas/publish.json` records the rubric id, criterion ids, and every planned score with
  `posted`, `unchanged`, or `skipped`, whether it verified, and the last score TATA posted. A later
  send is blocked if Canvas now carries a different rubric than the one recorded (unless you
  replace it or publish scores only).
- Posting a grade does not change Canvas's grade posting policy (see *Notes* above).

### Partial publishes

```mermaid
flowchart LR
    A[Plan] --> B{--student UID}
    B -- set --> B1[Keep only that student's grade,<br/>missing mark, skip or hand-graded entry;<br/>error if they have none]
    B -- unset --> C
    B1 --> C{--ungraded-only}
    C -- set --> C1[Drop grades Canvas already<br/>graded or excused;<br/>report how many]
    C -- unset --> D[Plan as is]
    C1 --> D
```

The manifest still records every planned score, not only the ones this run touched.

## Requests, retries, and errors

| Request | Retried on 429, 5xx, or a 403 with an exhausted rate limit? |
|---|---|
| GET (lists, reads, downloads) | Yes, with backoff |
| PUT (grades, statuses) | Yes: setting the same value twice is harmless |
| POST (creating a rubric) | **Never**, so a timeout cannot create two rubrics |

Lists follow Canvas's `Link: rel="next"` pages to the end.

| Message | Meaning |
|---|---|
| Canvas rejected the access token | Mistyped, expired, or revoked; save a new one. |
| your Canvas account cannot access this | Your role cannot read or grade it. |
| the Canvas assignment has no points possible | Set points on Canvas first. |
| the rubric attached on Canvas … does not match | See [Sending](#sending). |
| the plan changed since the dry run you reviewed | A grade, Canvas, or an option changed after review; read the new dry run and send again. |
| Canvas changed since planning | Someone graded in SpeedGrader in the seconds before sending; run the dry run again. |
| review a dry run first | A send needs the plan id of a dry run (the CLI uses the last one). |
| Canvas carries rubric A but publish.json records rubric B | The rubric was swapped on Canvas; replace it, publish scores only, or fix `canvas/publish.json`. |

## Which front end can do what

Every operation is in all three front ends, except that secrets, updates, and moving in a v1 folder
are deliberately not offered over MCP.

| Operation | App | CLI | MCP |
|---|---|---|---|
| List Canvas courses / assignments | Setup | `courses`, `assignments` | `list_canvas_courses`, `list_canvas_assignments` |
| Import | Setup | `import` | `import_assignment` |
| Fetch | Run / **F** | `run -s fetch` | `run_stages` |
| Students' Canvas status | Students tab | `submissions` | `list_submissions` |
| Set one status | Student view | `late set` | `set_submission_statuses` |
| Set statuses from a CSV | Students tab → *Statuses from a CSV…* | `late apply` | `set_submission_statuses` (a list) |
| Status change log | Students tab | `log` | `submission_status_log` |
| Publish (every option above) | Publish tab | `publish` | `publish_grades` |
| Rating labels and other settings, at any level | Settings forms | `config show/set/reset` | `get_settings`, `set_setting` |
| Canvas token | Setup / Settings | `secret set canvas` | — (never) |
