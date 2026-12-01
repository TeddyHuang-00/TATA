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
        W2[Publish, confirmed:<br/>create rubric, post grades,<br/>mark non-submitters missing]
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
    F --> G{Criterion's grading rule}
    G -- custom --> H[Custom points, scaled]
    G -- "standard / strict / round up / half up" --> I[Half up on Canvas]
    H & I --> J{Grading prompts<br/>include 'lab'?}
    J -- yes --> K[Labels: Correct / Partial / Incorrect]
    J -- no --> L[Labels: Perfect / Flawed / Invalid]
```

What is sent and what is not:

| On Canvas | Never sent |
|---|---|
| Rubric title (the Canvas assignment name), criterion **names**, points, rating labels and their points | Criterion descriptions, prompts, model reasoning |
| Per student: total score, each criterion's points and **feedback** (your edit when there is one) | Model's original feedback when you replaced it |

Things to know:

- A scale with more than three levels repeats the middle label (Likert: Correct, Partial,
  Partial, Partial, Incorrect).
- Only **custom** keeps its own points; every other grading rule is published as *half up*. A
  *strict* criterion therefore earns partial credit on Canvas that it does not earn in TATA's local
  report. The students table and the publish plan both show Canvas's numbers.
- Canvas cuts long criterion names; a Canvas name of 20 or more characters that is a prefix of
  exactly one local name still matches.

## Publishing grades

### The options

| Option | CLI | MCP | App | What it does |
|---|---|---|---|---|
| Dry run | default | `confirm: false` (default) | Publish tab opens with it | Reads Canvas, sends nothing, shows the plan. |
| Send | `--yes` | `confirm: true` | **Send to Canvas…** → **Confirm** | Plans again, sends, verifies. |
| Verify only | `--verify-only` | — | — | Compares Canvas with the plan; sends nothing. Needs a rubric already attached (unless scores only). |
| Only ungraded rows | `--missing-only` | — | — | Leaves students Canvas already graded or excused alone. |
| One student | `--student UID` | — | — | Plans and sends one student only. |
| Scores only | `--no-rubric` | — | — | Posts totals; never reads, creates, or checks a Canvas rubric. |

`--verify-only` cannot be combined with `--yes` or `--missing-only`.

### Overall flow

```mermaid
flowchart TD
    S[publish] --> V{verify-only<br/>and confirm?}
    V -- yes --> X0[Refused]
    V -- no --> R{Rubric chosen<br/>for the assignment?}
    R -- no --> X1[Refused: no rubric is chosen]
    R -- yes --> G[Collect effective grades:<br/>model verdicts + your edits<br/>grades stale against the rubric are left out]
    G --> P[Build the plan: reads Canvas only<br/>see 'Building the plan']
    P --> M{confirm and<br/>not scores only?}
    M -- yes --> MF{canvas/publish.json records<br/>a different rubric id than<br/>the one attached now?}
    MF -- yes --> X2[Refused: refusing to guess which rubric]
    MF -- no --> F
    M -- no --> F[Apply filters:<br/>--student, then --missing-only]
    F --> E{confirm and nothing<br/>to grade or mark?}
    E -- yes --> Z[Report: nothing sent,<br/>no rubric created, no manifest]
    E -- no --> W{Mode}
    W -- dry run --> D[Report the plan]
    W -- verify only --> VO[Read Canvas, diff against the plan]
    W -- send --> L{Another front end is<br/>running this assignment?}
    L -- yes --> X3[Refused: run lock held]
    L -- no --> EX[Execute<br/>see 'Sending']
    EX --> MAN[Write canvas/publish.json]
```

### Building the plan

Every local grade is sorted into exactly one bucket; Canvas rows with no local grade only matter
for *mark missing*.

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
    E -- yes --> P[Planned grade:<br/>score + per-criterion points and feedback<br/>+ what Canvas has now]

    R[Each Canvas row] --> R1{Never submitted, not excused,<br/>and no manual status?}
    R1 -- yes --> MM[Mark missing]
    R --> R2{Canvas already<br/>deducted late points?}
    R2 -- yes --> LD[Listed: late deduction kept]

    AR[Rubric attached on Canvas?] -- "yes, and not scores only" --> CK{Every local criterion name<br/>and points match it?}
    CK -- no --> X2[Whole plan refused, listing every difference]
    CK -- yes --> RE[Reuse that rubric]
    AR -- no --> CR[A rubric will be created on send]
```

Notes on the buckets:

- **Mark missing** is decided from Canvas alone: anyone who has not submitted, is not excused, and
  has no status a person set. Canvas's missing policy then applies to them.
- **Late deductions** already on Canvas are listed and kept; TATA posts the content score and
  Canvas subtracts the deduction.
- A grade whose ratings no longer fit the rubric (the rubric changed after grading) is left out
  of the plan; `tata status` and the Students tab say to grade again.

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
        alt a rubric is attached
            T->>C: read it and map criterion ids
        else none attached
            T->>C: POST a new rubric, associated for grading
        end
    end
    loop each planned grade
        alt Canvas already has exactly this score, points, and comments
            T-->>T: unchanged, nothing sent
        else
            T->>C: PUT posted_grade (+ rubric_assessment)
        end
    end
    loop each student to mark missing
        T->>C: PUT late_policy_status = missing
    end
    T->>C: read every submission back
    T-->>T: verified, or list each difference per student
```

- The rubric is created **once**; later publishes reuse it and must match it.
- If you change the local rubric's names or points after publishing, the next publish refuses.
  Align the rubric on Canvas, remove it from the assignment so TATA creates a new one, change the
  local rubric back, or publish scores only.
- `canvas/publish.json` records the rubric id, criterion ids, and every planned score with
  `posted`, `unchanged`, or `skipped` and whether it verified. A later confirmed publish refuses if
  Canvas now carries a different rubric than the one recorded.
- An empty feedback is not sent as a comment.
- Posting a grade does not change Canvas's **grade posting policy**: when the assignment posts
  grades manually, students see them only after you post them in the Canvas gradebook.

### Partial publishes

```mermaid
flowchart LR
    A[Plan] --> B{--student UID}
    B -- set --> B1[Keep only that student's<br/>grade, missing mark, skip reason<br/>error if they have none]
    B -- unset --> C
    B1 --> C{--missing-only}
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
| Canvas changed since planning | Someone graded in SpeedGrader meanwhile; run the dry run again. |
| Canvas carries rubric A but publish.json records rubric B | The rubric was swapped on Canvas; decide which to keep and fix or remove `canvas/publish.json`. |

## Which front end can do what

| Operation | App | CLI | MCP |
|---|---|---|---|
| List Canvas courses / assignments | Setup | `courses`, `assignments` | `list_canvas_courses`, `list_canvas_assignments` |
| Import | Setup | `import` | `import_assignment` |
| Fetch | Run / **F** | `run -s fetch` | `run_stages` |
| Students' Canvas status | Students tab | `submissions` | — |
| Set one status | Student view | `late set` | — |
| Set statuses from a CSV | — | `late apply` | — |
| Status change log | Student view | `log` | — |
| Publish dry run / send | Publish tab | `publish` / `--yes` | `publish_grades` |
| Verify only, only ungraded, one student, scores only | — | `--verify-only`, `--missing-only`, `--student`, `--no-rubric` | — |
