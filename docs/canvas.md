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
        W2[Publish, confirmed:<br/>create or attach a rubric, post grades,<br/>mark non-submitters<br/>past due missing]
        W3[Push a rubric:<br/>edit wording in place, or<br/>a new rubric for its structure]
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

## Rubrics on Canvas: import, link, sync

An assignment's rubric can come from either side:

- **From Canvas** (the instructor built it there): TATA imports it and grades with exactly its
  criteria, rating labels, and points.
- **From TATA** (a library rubric): publishing puts it on Canvas.

Either way, TATA keeps a **link** for the assignment (`canvas/rubric-link.json`). It records which
Canvas criterion each local criterion is, by id. It also keeps a snapshot of the Canvas rubric
from when the two last agreed, which is how TATA tells which side changed since then.

### What Canvas does (checked on a sandbox course)

| | Behaviour |
|---|---|
| F1 | One rubric can be attached to several assignments. |
| F2 | An assessment stores whatever `rating_id` it is sent, even when its points disagree. Points with no rating id get the rating with exactly those points, or none (nothing highlighted). A criterion left out of an assessment loses its assessment. |
| F3 | Editing a rubric attached to more than one assignment **copies** it for the assignment named in the request. Criterion and rating ids survive when they are sent. The other assignments keep the original, and so do earlier assessments. |
| F4 | Editing a rubric attached to one assignment changes it **in place**, even after grading. A points change leaves earlier assessments inconsistent. |
| F5 | An edit replaces every criterion field: a description not sent again is erased. |
| F7 | Canvas changed an assignment's points along with a copied rubric, even when told not to. |

So TATA never edits a rubric's structure in place. It always sends every field, and it checks
the assignment's points after each write.

### Getting a rubric

```mermaid
flowchart TD
    A[Assignment imported or fetched] --> B{Rubric attached<br/>on Canvas?}
    B -- no --> N[Choose or draft a library rubric;<br/>publishing puts it on Canvas]
    B -- yes --> C{Linked to the<br/>assignment's rubric?}
    C -- yes --> OK[Nothing to do]
    C -- no --> D{Assignment's rubric has the<br/>same criteria and points?}
    D -- yes --> L[Offer: Link them]
    D -- "no, or none chosen" --> I[Offer: Grade with it]
    I --> I1[Criteria, labels, points as on Canvas:<br/>each criterion gets its own levels]
    I1 --> I2{Criterion has a description<br/>or level descriptions?}
    I2 -- yes --> I3[They become the model's instructions]
    I2 -- no --> I4[The assignment's model writes notes;<br/>if it fails, the rubric is still imported<br/>and the gaps are listed]
    I3 & I4 --> I5[Saved to the library, chosen for the<br/>assignment, linked]
```

- The offer shows in the app's grading card, in `tata status` and `tata setup`, and in
  `get_grading_setup` (`canvas_rubric.suggestion`). It is known from the moment an assignment is
  imported; no fetch is needed.
- Notes the model writes are TATA's private instructions; they never reach Canvas unless you turn
  on description sharing (below).
- Importing a rubric that is already linked updates it (a pull) instead of saving a second copy.

### Keeping the two in step

```mermaid
flowchart TD
    S[Compare: Canvas now, local now,<br/>Canvas at the last sync] --> Q{Which side changed?}
    Q -- neither --> IN[In sync]
    Q -- Canvas --> P[Use Canvas's version]
    Q -- local --> U[Send mine to Canvas]
    Q -- both --> B[Choose one side]
    P --> P1[Criteria, labels, points follow Canvas;<br/>notes written here are kept;<br/>the model writes notes for new criteria;<br/>every assignment using the library rubric follows]
    U --> U1{Only wording changed?}
    U1 -- yes --> U2[Edit the Canvas rubric in place,<br/>every field resent with its id;<br/>shared rubric: Canvas copies it for this assignment]
    U1 -- "no: points, levels, criteria" --> U3[New Canvas rubric for this assignment;<br/>grades already given stay on the old one]
    U2 & U3 --> U4[Assignment points checked and<br/>set back if Canvas changed them]
```

| Where | Compare | Canvas's version | Mine |
|---|---|---|---|
| App | strip on the Students tab when out of step | **Use Canvas's version** | **Send mine to Canvas…** → **Confirm** |
| CLI | `tata rubric sync` | `tata rubric pull` | `tata rubric push` (dry run; `--yes` writes) |
| MCP | `rubric_sync_status` | `pull_canvas_rubric` | `push_rubric_to_canvas` (dry run; `confirm: true` writes) |

A push sends nothing until it is confirmed (`--yes` or `confirm: true`). When something was sent,
the rubric is read back from Canvas to verify what was saved; when Canvas already matches, there is
nothing to read back and the link is simply refreshed.

**If the rubric was deleted on Canvas**, `tata rubric sync` and `tata rubric push` both find out the
same way: they read the linked rubric itself, and a 404 means it is gone — the assignment's
`rubric_settings` may still name it. Sync then reports it as not linked (`canvas_rubric` is `None`).
`tata rubric push --yes` makes a new rubric for the assignment; the old one and the grades
recorded against it are gone with it. The app's strip says *Canvas no longer has this rubric: send
yours to put it back*.

**Descriptions stay private by default.** What earns credit and each level's guidance often give
the answer away, so they are not sent unless `publish.sync_descriptions` is on (Settings → *Show
descriptions to students on Canvas*, or `tata config set publish.sync_descriptions true`). When it
is off, Canvas keeps its own descriptions untouched, and changes to your notes do not count as
differences.

### Reuse across assignments

When an assignment has no rubric on Canvas yet, publishing first looks for another assignment in
the course that grades with the same library rubric and is linked. If that Canvas rubric still
matches, it is attached (F1) rather than copied. The dry run says *attaches #id, which another
assignment uses*.

## How a rubric looks on Canvas

Publishing converts the local rubric so students see names and level labels on Canvas's points,
never the notes.

```mermaid
flowchart TD
    A[Local rubric] --> B{Canvas points_possible > 0?}
    B -- no --> E1[Refused: set points on Canvas first]
    B -- yes --> C{Local total > 0?}
    C -- no --> E2[Refused: criteria add up to zero]
    C -- yes --> D[Scale each criterion:<br/>pts × points_possible ÷ local total]
    D --> F[Snap to half points;<br/>the largest criterion absorbs<br/>the rounding so the total stays exact]
    F --> G[Each level's points by the criterion's<br/>grading rule, or its own levels scaled<br/>with it, on the new scale]
    G --> J{Criterion's scale}
    J -- own levels --> O[Its own labels, as on Canvas]
    J -- built-in --> K{publish.labels}
    K -- coding --> K1[Correct / Partial / Incorrect]
    K -- general --> K2[Perfect / Flawed / Invalid]
    K -- "auto (default)" --> M{Grading prompts<br/>include 'lab'?}
    M -- yes --> K1
    M -- no --> K2
```

What is sent and what is not:

| On Canvas | Never sent (unless descriptions are shared) |
|---|---|
| Rubric title, criterion **names**, points, rating labels and their points | Criterion descriptions and level guidance written in TATA; prompts and model reasoning are never sent |
| Per student: total score, each criterion's points, the matching **rating** (`rating_id`), and **feedback** (your edit when there is one; empty feedback clears an old comment) | Model's original feedback when you replaced it |

Things to know:

- Criteria are matched to Canvas by the linked id first (renames on either side do not break
  it), then by name. Canvas cuts long names: a Canvas name of 20 or more characters that is a
  prefix of exactly one local name still matches.
- A criterion you renamed or rewrote keeps its Canvas id only when all of this holds: the count is
  unchanged, exactly one criterion is unmatched on each side, the rating labels and their points at
  that position are unchanged, and the old and new names share a word of three or more characters
  (a plural ending is ignored: *Plots* and *Plot* share one). The push then says *'new' takes the
  place of Canvas's 'old'*. Your local notes do not matter here: they often differ from Canvas's
  description (an import fills the empty ones in), and with descriptions private they are never
  sent. Anything else counts as a structural change and makes a new rubric; grades already recorded
  stay on the old one.
- The rating id sent is the one whose points equal the points posted, so Canvas highlights the
  right rating. When none has those points, no rating id is sent (F2).
- An attached rubric that totals differently from the assignment's points is used at its own total,
  with a note in the dry run.
- Every grading rule (standard, strict, round up, half up, custom) is kept, applied to the scaled
  points, so a student's Canvas score is exactly what TATA reports on Canvas's scale.
- Built-in five-level (Likert) scales get Correct / Mostly correct / Partial / Mostly incorrect /
  Incorrect, or Perfect / Good / Fair / Poor / Invalid. Choose the set with `publish.labels` at
  the workspace, a course, or an assignment.

## Publishing grades

### Keep grades hidden until they are reviewed

Course rule: no grade TATA posts may be visible to students before the professor has reviewed it.

1. **Hold the assignment's grades first**: **Hold grades until I release them** on the Publish
   tab, or `tata grades hold <target>` (MCP `set_grade_access`, `access: "hold"`). This sets its
   grade posting policy to Manual through Canvas's GraphQL API (`setAssignmentPostPolicy`), the
   same as Gradebook → the assignment's menu → Grade Posting Policy → Manually.
   - The policy, not the `muted` flag, decides what students see. Canvas reports `muted: true`
     for an assignment that posts automatically for as long as none of its grades is posted.
     The first grade sent there posts at once, and `muted` turns false (checked 2026-12-05).
     TATA reads `post_manually`, and falls back to `muted` only when Canvas gives no policy.
   - A grade the student can already see (`posted_at` set) shows a change at once, even under
     Manual posting. Hide those first (**Hide grades from students**, or `tata grades hide`), or
     leave those students out with `--student`.
2. **Publish.** Every dry run, plan and `tata status <target>` prints one line:
   `visibility: held (…)` or `visibility: VISIBLE — grades post automatically …`. A dry
   run lists an automatic assignment, or a change to an already posted grade, under *Cannot send
   yet*. `--yes` refuses either one (exit 1, naming the fix, or "pass --allow-unmuted").
   `--verify-only` only reports it.
3. **Check what reached students.** After the grade PUTs TATA re-reads every posted row and
   requires `posted_at` to be null. A row that comes back with a `posted_at` was released to the
   student: the send fails loudly with the affected students (the grades are still recorded in
   `canvas/publish.json`). `posted_at` is the only proof a grade reached a student; the assignment
   flag says what *will* happen, `posted_at` what *did*.
4. **Review, then release** the held grades: **Release grades to students** on the Publish tab
   (it asks first), or `tata grades release <target>` (`postAssignmentGrades`, graded students
   only). The send's summary says how many rows were posted and how many are held.

`--allow-unmuted` (MCP `allow_unmuted`; app: *Send even though students will see the grades
immediately*) sends into an automatic assignment, or changes posted grades, anyway. It is for a deliberate exception only;
grades then reach students at once and the summary lists them as visible.

### The options

| Option | CLI | MCP `publish_grades` | App (Publish tab) | What it does |
|---|---|---|---|---|
| Dry run | default | `confirm: false` (default) | opens with it; **Check again** | Reads Canvas, sends nothing, saves the plan. |
| Send | `--yes` (sends the dry run with the same options) | `confirm: true` + `plan_id` | **Send to Canvas…** → **Confirm** | Sends exactly the reviewed plan, then verifies. |
| Verify only | `--verify-only` | `verify_only` | (re-check after a send) | Compares Canvas with the plan; sends nothing. |
| Only ungraded rows | `--ungraded-only` | `ungraded_only` | *Only students Canvas has not graded* | Leaves rows Canvas already graded or excused alone. |
| One student | `--student UID` | `student_id` | Review → **Publish this student…** | Plans and sends one student only. |
| Scores only | `--no-rubric` | `no_rubric` | *Scores only* / **Publish scores only** | Posts totals; never reads, creates, or checks a Canvas rubric. |
| Replace rubric | `--replace-rubric` | `replace_rubric` | *Replace the Canvas rubric* / **Replace the Canvas rubric** | Attaches this rubric in place of a mismatched one (the old one stays in the course). |
| Overwrite hand grades | `--overwrite` | `overwrite` | *Replace grades entered on Canvas by hand* | Also replaces grades someone entered on Canvas. |
| No missing marks | `--no-mark-missing` | `no_mark_missing` | *Mark students missing…* off | Leaves non-submitters as they are. |
| Send while visible | `--allow-unmuted` | `allow_unmuted` | *Send even though students will see the grades immediately* | Sends into an assignment that is not muted (refused otherwise). Not part of the plan: a dry run without it can be sent with it. |

`--verify-only` cannot be combined with `--yes`. `--missing-only` still works as another name for
`--ungraded-only`.

### Overall flow

```mermaid
flowchart TD
    S[publish] --> R{Rubric chosen<br/>for the assignment?}
    R -- no --> X1[Refused: no rubric is chosen]
    R -- yes --> G[Collect effective grades:<br/>model verdicts + your edits]
    G --> P[Build the plan: reads Canvas only<br/>see 'Building the plan']
    P --> BL[Blockers: rubric mismatch,<br/>a different rubric than publish.json records,<br/>another front end running,<br/>grades post automatically, or a changing grade<br/>is already posted, without --allow-unmuted]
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
sent and the error says what changed. The app then shows the new plan. `canvas/plan.json` keeps the
last dry run for each set of options (from any front end), so the CLI's `--yes` sends the dry run
made with the same options: several plans (one per `--student`, say) can be reviewed first and then
each sent.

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
    H -- "yes, no --overwrite" --> H1{Canvas counts it<br/>as graded?}
    H1 -- yes --> HG[Graded on Canvas by hand: kept]
    H1 -- no --> PH[Placeholder score: kept]
    H -- "no, or --overwrite" --> P[Planned grade, marked as changing<br/>Canvas or already matching]

    N[Students without a current grade] --> N1[Skipped: the rubric changed after<br/>grading, or submitted but not graded yet]

    U[Each Canvas submitter without<br/>a local grade, not excused] --> U1[Listed as ungraded: a class send<br/>is refused]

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
- **Placeholder score.** Canvas shows a score, often 0, for a submission it does not count as graded
  (never graded, or resubmitted since). It is kept like a hand grade, but listed apart because
  nobody graded this attempt; `--overwrite --student <uid>` replaces it.
- **Submitted, no local grade.** Read from Canvas when planning, so a submission TATA never fetched
  shows up. A send is refused until those students are fetched and graded; `--student` still sends
  one graded student.
- **Mark missing** uses each student's own due date on Canvas (extensions included). Students not
  yet due, or on an assignment without a due date, are listed instead.
- **Late deductions** already on Canvas are listed and kept; TATA posts the content score and
  Canvas subtracts the deduction.
- **Notes** do not stop a send: for example, that a rubric is attached rather than created.
  Whether grades stay hidden is the visibility line, not a note.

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
    alt a posted row has posted_at set (without --allow-unmuted)
        T-->>T: fail: these students can see their grades
    end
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
| The rubric on Canvas, and what to do with it | grading card | `rubric canvas`, `status`, `setup` | `get_canvas_rubric`, `get_grading_setup` |
| Import it / link it / write missing notes | grading card | `rubric import`, `rubric link`, `rubric fill` | `import_canvas_rubric`, `link_canvas_rubric`, `fill_rubric_notes` |
| Compare / pull / push | Students tab strip | `rubric sync`, `rubric pull`, `rubric push` (dry run; `--yes` writes) | `rubric_sync_status`, `pull_canvas_rubric`, `push_rubric_to_canvas` (`confirm: true` writes) |
| Canvas token | Setup / Settings | `secret set canvas` | — (never) |
