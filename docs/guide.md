# TATA user guide

This guide covers everything you do in the desktop app, in the order you meet it. For installing,
see the [README](../README.md#-install); for the command line and MCP, see
[agents.md](agents.md); for exactly what TATA reads from and writes to Canvas, see
[canvas.md](canvas.md).

- [Concepts](#concepts)
- [Setting up](#setting-up)
- [Rubrics and prompts](#rubrics-and-prompts)
- [Models](#models)
- [Grading an assignment](#grading-an-assignment)
- [Reviewing grades](#reviewing-grades)
- [Similarity and academic integrity](#similarity-and-academic-integrity)
- [Publishing to Canvas](#publishing-to-canvas)
- [Settings](#settings)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Your workspace on disk](#your-workspace-on-disk)
- [Hooks](#hooks)
- [Troubleshooting](#troubleshooting)

## Concepts

| Word | Meaning |
|---|---|
| **Workspace** | One folder (default `~/TATA`) holding your courses, library, settings, and grades. |
| **Library** | Rubrics and prompts shared by every assignment. Models (language-model connections) live in Settings → Models. |
| **Rubric** | The criteria an assignment is graded on: what earns credit, how many points, and the rating scale. |
| **Prompt** | Plain instructions sent to the model before every submission (house style, tone of feedback). |
| **Stages** | Fetch (download from Canvas) → Convert (to text) → Grade (the model rates each criterion) → Score (ratings to points and a report). |
| **Edit** | A change you (or the CLI, or an agent) make to a rating or feedback. Edits survive later runs and are labeled with where they came from. |

Settings apply in layers: **workspace → course → assignment**. Set the model once for a course and
pick only the rubric per assignment; a field that follows a level above can be reset to it.

## Setting up

The first time TATA opens, Setup asks for three things:

1. **Canvas.** Your Canvas address and an access token (Canvas → Account → Settings → *New
   Access Token*). The token is kept in your system keyring, never in a file.
2. **A grading model.** A running [Ollama](https://ollama.com) is found automatically; pick one of
   its models, or choose a cloud provider and paste its key.
3. **Assignments.** Your teaching courses are listed; import the assignments you grade.

Open Setup again any time with **Import assignments** in the sidebar (or **C**). Coming from TATA
v1? Setup's last card moves a v1 data folder in, after showing what would move.

## Rubrics and prompts

Open the **Library** (**L**). Rubrics are edited as cards, one per criterion:

- **Name** and **points**.
- **What earns credit**: written for the model. Say what a full answer contains and what a partial
  one misses.
- **Rating scale**:

  | Scale | Levels (best first) |
  |---|---|
  | Binary | correct, incorrect |
  | Ternary | correct, partial, incorrect |
  | Likert | completely correct, somewhat correct, neutral, somewhat incorrect, completely incorrect |

- **Grading rule** (how a level becomes points):

  | Rule | Points |
  |---|---|
  | Standard | A fixed share of the points (ternary: 1, ½, 0; Likert: 1, ¾, ¼, 0, 0). |
  | Strict | Only the top level earns points. |
  | Round up | Standard, rounded up to a whole point. |
  | Half up | Standard, rounded up to a half point. |
  | Custom | Your own points per level, listed from the lowest level to the highest. |

The model is told that **cosmetic** differences (variable names, formatting, equivalent calls,
statement order) never lower a rating; **functional** differences (wrong operations or arguments)
and **missing** work do.

A criterion can also have **its own levels** (rating scale *levels*): a label and points per
level, and optional guidance for the model. When the assignment already has a rubric on Canvas,
the grading card offers **Grade with it**: TATA imports it exactly (criteria, level names,
points), and the model writes private notes for criteria Canvas leaves without a description.
When the rubric on Canvas and yours drift apart, a strip on the Students tab shows what changed
and offers **Use Canvas's version** or **Send mine to Canvas…**. Your notes stay private unless
*Show descriptions to students on Canvas* is on. Details: [canvas.md](canvas.md#rubrics-on-canvas-import-link-sync).

**Rate one by one** grades several items of a kind separately, such as each reply in a discussion
or each figure in a report. Name the item (*reply to a classmate*), then pick how the ratings
combine: **Mean** (the level nearest their average; a tie goes up), **Best**, or **Weakest**. With
**Best how many** set, only that many of the best count, and each missing one rates at the lowest
level, so "two replies" asked for and one written earns half. The review screen lists each item's
rating under the criterion. In the rubric file this is:

```toml
[criterion.each]
item = "reply to a classmate"
combine = "mean"   # mean | best | worst
count = 2          # optional
```

**Draft with AI** (next to the rubric picker on an assignment) has the assignment's model write a
rubric from the instructions. It is saved under a new name and chosen for the assignment; review
it in the Library before grading. Values the instructions leave open (a dataset, a threshold) are
listed so you can decide how strict to be.

In the Library you can rename an item (type a new name in the field at the top; every setting that
uses it follows) or delete it (refused while an assignment still uses it). Opening another item
with unsaved changes asks whether to save them first.

## Models

Settings → **Models** lists the language models TATA can use.

- **Add a model**: pick a provider from the list (its address is filled in), paste the key if it
  needs one (kept in the keyring), choose a model from what the provider offers, and **Test**.
- **Your Claude or ChatGPT plan**: pick **Claude Code** or **Codex** as the provider. TATA runs
  that tool on this computer (install it and sign in once by running `claude` or `codex` in a
  terminal), with its shell, files, web, and plugins turned off, so text in a submission cannot
  make it do anything but answer. No key is needed; grading counts against the plan's usage
  limits, so keep **Students graded at once** modest. Model `default` lets the tool choose.
  Coding plans that come with an API key (Z.AI, Kimi, Alibaba, Volcengine, …) are ordinary
  providers in the list.
- **Make default** sets the workspace default; courses and assignments can choose another.
- Local models are free and private but slow on large rubrics. Keep **Students graded at once** low
  (1–2) for a local server; raise it for cloud services.
- Vision models can also see page images and figures when **Page images** is on (assignment
  Settings tab).

## Grading an assignment

Click an assignment in the sidebar. At the top, choose the **rubric** and **model** (the card is
amber until both are set). Then press **Run all** (**Ctrl+Enter**). Its arrow opens a menu to run
one step on its own (**F**, **P**, **G**, **S**) or to grade everyone again; **Stop**
(**X**) finishes the students in progress and stops.

Running again only redoes what changed: a new submission, a different rubric, prompt, or model.
Students that failed are retried.

Before grading 10 or more students at once, or grading everyone again (in the **Run all** menu),
TATA asks first: it says how many model requests that is and with which model, so you can back
out before a paid provider bills them or a local model ties up the machine. Sending question
scores to a classic quiz asks first too.

The **Students** tab shows each student's submission (on time, late, missing), conversion and
grading state, and score. Hover a warning to see what conversion noticed; hover an error for the
full message. **Statuses from a CSV…** sets late, missing, extended, or excused for many students
at once from lines of `uid,status[,days]`: each row is shown next to Canvas first, and nothing is
sent until you press Set. **Export** (header) writes `grades.csv` (for a spreadsheet) and every grade as JSON to `export/`, and the class
report to `logs/`. **Class results** show the mean, median, range, and grade bands; **Show criteria** adds how each criterion
went.

Above the table, type a name to find a student (press **/**), or list only those **To review**,
**Not graded**, **Failed**, **Edited**, or **Not submitted**. Click **Student**, **Submitted**, **Content**, or
**Final** to sort by it; click again to reverse, and once more for the usual order.

## Reviewing grades

Click a student to open the review. The submission is on the left; figures appear where they
were, each marked *sent to the model* or *not sent* (with page images off, the model sees only a
placeholder). Rendered pages of PDFs and documents follow the text.

Each criterion on the right has:

- **Rating**: green, amber, and red from best to worst; the chosen one is filled. A robot marks
  the model's choice when you picked another. Click a level to change it; click the model's level
  to go back.
- **Feedback to the student**: edit it and **Save feedback**, **Discard** your typing, or **Use the
  model's feedback** to go back. What you typed is saved when you move on.
- **Model's reasoning**: the differences it found (each marked met, cosmetic, functional, or
  missing), and why it chose the rating. Open by default where points were lost.

**Mark reviewed** (**M**) notes that you have looked at a grade; the table marks it with an eye and
counts it, and **To review** lists the rest. Grading the student again, or an edit by the CLI or an
agent, undoes the mark. Nothing is sent to Canvas.

Saved edits survive later runs. **Grade again** asks the model again for this student even if
nothing changed (your edits are kept); **Grade everyone again** in the **Run all** menu does the same for everyone. Move
between students with **←/→** (or **[ / ]**), in the order the Students tab lists them; drag the edge
between the two panes to resize them.

## Grading discussions

A **graded discussion** is detected when you import its assignment: its subtitle says
*Discussion*, and fetching reads each student's posts and replies instead of handed-in files. Each
student's submission lists their entries in order, each reply with the post it answers quoted as
context, so feedback can say "your reply to Alan". The quoted posts are never graded, and
similarity leaves them out. Group discussions are read from every group.

- **An assignment that collects nothing itself** (graded from a discussion elsewhere): on its
  Settings tab, under *What is graded*, choose the topic in **Grade from a discussion**, then
  fetch again. **Grade handed-in work instead** undoes it.
- **An ungraded topic**: Setup lists the course's **Ungraded discussions**; import one to see who
  took part and draft feedback. No Canvas assignment grades it, so nothing is published.

Importing or linking adds the bundled **discussion** prompt, and the Library has a **discussion**
rubric to start from: one post that answers the prompt, and replies rated one by one (see *Rate one
by one* above).

The Settings tab's **Discussions** section says what is asked of each student: **Posts asked for**,
**Replies asked for**, and **Words to count** (shorter entries do not count). The students' table
then shows **Took part**: posts + replies, in red when short of what is asked; its tooltip adds
words, late entries, and replies from classmates. In review, **Whole thread** shows the
conversation with the student's entries marked.

## Grading quizzes

A **quiz** (classic or New Quizzes) is detected when you import its assignment. A **classic quiz**'s
questions and each student's latest attempt are read from Canvas by fetch, like any submission,
the course's Test Student included. Canvas has no such API for **New Quizzes**: download the quiz's
**Student Analysis** report (*Build → Reports*) and press **Import quiz report…** on the Students
tab (`tata quiz import`); a classic quiz's report imports the same way. Questions drawn from a bank
become *versions* of one question (Q1, Q2, …), and each student's submission lists their answer
under each question. Fetching or importing again replaces every answer.

- **Grade one question at a time.** **One criterion per question** (next to the rubric on the
  Students tab; `tata rubric draft`) makes a rubric with a criterion for each question, worth its
  points on Canvas. Otherwise set a criterion's **Quiz question** in the Library's rubric editor
  (`question = "Q3"`, or a name like `Q3.1 …`). Each answer is then graded on its own, against
  that question's criteria only. A blank answer gets the lowest level without asking the model, and
  a changed answer regrades only its question. Criteria without a question grade the whole quiz.
- **Reference answers.** On the **Questions** tab, write each question's **Reference answer**
  under its prompt and press **Save** (`tata quiz answer T Q1 "…"`). It applies to every version;
  pick a version to add an answer for students who got that one (`--version`). Changed answers
  regrade on the next run. A question without one is graded from the rubric alone. They are
  kept in `quiz/key.toml` (`tata quiz key` writes it with every question blank, and lists gaps).
- **Check consistency.** The **Questions** tab shows one question across the class: its prompt
  (pick a version to compare only those answers), how each criterion was rated, and every answer
  with its ratings, which you can change in place. Filter to *Lost points* or *Not reviewed*;
  **Open** goes to the student's full review.
- **Send it to Canvas.** Canvas scores a quiz from its questions, so a total sent to a quiz is
  replaced when a question is graded there. A quiz's **Publish** tab therefore leads with its
  question scores, and keeps *Post one total per student instead…* folded away:
  - **Classic quizzes:** **Send question scores** (`tata quiz publish`) writes each graded
    question's score and comment to the student's attempt, scaled to the question's points on
    Canvas. The tab checks what would be sent first; Canvas then totals the attempt.
  - **New Quizzes** have no API for this: **Export question scores** writes
    `export/quiz-questions.csv`, one row per student and question with the points and comment,
    to enter in the quiz's grader.

v1 exams come over with `tata migrate` as quizzes, with their answer keys.

## Similarity and academic integrity

The **Similarity** tab compares every pair of submissions for shared code and prose.

- Text from the assignment's instructions never counts, nor do passages that most of the class
  shares.
- Give the **starter template** (the notebook, script, or handout students started from; any
  format TATA reads) so its text does not count either.
- **Check** compares the class (seconds). Pairs above the threshold (Settings → Similarity) are
  red; click a pair to see both submissions with the shared passages highlighted.

A **course page** (click the course name in the sidebar) has three tabs. **Assignments** shows how
far each one has come and what it needs next. **Academic integrity** looks across assignments: **Check all assignments** checks every one in the background with
progress. Pairs who overlap more than chance explains, again and again, are flagged (at a 1 %
false-discovery rate), as are students whose best match is repeatedly unusual. Each chip is one
assignment and its overlap; click it to open that pair, or that assignment's Similarity tab.
**Settings** holds the course's defaults.

A flag is a reason to look, not a verdict: open the pairs and read them.

## Publishing to Canvas

The **Publish** tab always starts with a dry run that sends nothing: the rubric to attach, every
grade that will change on Canvas, students to mark missing, and anyone left out with the reason.
**Send to Canvas…** then **Confirm** sends exactly that plan; if anything changed since you looked
(an edit, someone grading in SpeedGrader), nothing is sent and the page shows the new plan with
what changed. Canvas is read back afterwards to verify.

- **Options** (each re-checks at once): mark students missing after their due date (on by default;
  students not due yet are left alone), only students Canvas has not graded, scores only without
  a rubric.
- **Grades entered on Canvas by hand** are kept and listed; turn on *Replace grades entered on
  Canvas by hand* to send TATA's instead.
- **A rubric on Canvas that does not match** is listed under *Cannot send yet*, with **Replace the
  Canvas rubric** and **Publish scores only**.
- **One student:** in the review, **Publish this student…** opens the tab for just them.
- **Visibility:** the tab says whether students would see the grades. If Canvas posts them
  automatically, press **Hold grades until I release them** (`tata grades hold`); if some
  students can already see a grade that will change, **Hide grades from students**
  (`tata grades hide`). A visible assignment cannot be sent (unless you turn on *Send even though
  students will see the grades immediately*). After a send, TATA checks Canvas released none of
  the grades; once you have reviewed them, **Release grades to students** (`tata grades
  release`). No trip to the Canvas gradebook is needed. See
  [canvas.md](canvas.md#keep-grades-hidden-until-they-are-reviewed).

Grades include your edits and feedback. Every rule and case is in [canvas.md](canvas.md#publishing-grades).

## Settings

Settings (press **,**) has Appearance (theme, interface size, density), Canvas, Models, grading and
similarity defaults (including the rating labels students see on Canvas), and About (version,
updates, and the workspace folder: **Use another…** switches to a different one). Course and assignment pages have the same
grading and similarity fields as forms; **Reset to …** returns a field to the level above.

At the bottom of a course's or assignment's Settings, **Remove** takes it out of TATA. Nothing
changes on Canvas, and importing it again brings it back with its grades and edits. Its files wait
in `.tata/removed` in the workspace; delete that folder to be rid of them for good.

## Keyboard shortcuts

Press **?** in the app for this list, or **Ctrl+K** (⌘K on macOS) to find any command by name and
run it. Letter keys work when no text field has focus.

| Keys | Action |
|---|---|
| ? | Show shortcuts |
| Ctrl+K | Find any command |
| Esc / Backspace | Back up one level (in a text field, Esc leaves the field) |
| , | Settings |
| L | Library |
| C | Import assignments |
| R | Reload the workspace |
| A / F2 | Rename the open course or assignment |
| J / K, Alt+↓ / Alt+↑ | Next or previous assignment |
| Ctrl+B | Show or hide the sidebar |
| Ctrl+Enter | Run all stages |
| F / P / G / S | Fetch, convert, grade, or score only |
| X | Stop the run |
| / | Find a student |
| M | Mark the open student reviewed, or not |
| 1 – 4 | Students, Similarity, Publish, Settings (on a course: 1 assignments, 2 integrity, 3 settings) |
| → / ], ← / [ | Next or previous student while reviewing |

On macOS, Ctrl is ⌘.

## Your workspace on disk

```text
tata.toml                       workspace settings and the Canvas address
library/rubrics/*.toml          rubrics
library/prompts/*.md            prompts
library/providers/*.toml        models
hooks/                          hook scripts (optional)
courses/<course>/course.toml    course settings
courses/<course>/<assignment>/
  assignment.toml               assignment settings
  description.html              the instructions from Canvas
  template/                     the similarity starter template
  raw/<student>/                downloaded files
  processed/<student>.md        converted text
  screenshots/<student>/        figures and page images
  scored/<student>.<ext>        score reports (Markdown, plain text, or HTML)
.tata/state.db                  grades, edits, progress, similarity
```

Everything a person writes is TOML or Markdown and can be kept in version control; `.tata/` is
machine state. The app never asks you to edit these files, but you may.

## Hooks

Hooks let a script inspect or adjust the pipeline. Put scripts in `hooks/` and mount them in a
settings file:

```toml
[hooks.mounts]
after_preprocess_file = "strip_names.py"
before_grade_submission = ["add_context.sh", "trim.py"]
```

A hook receives a JSON object on stdin and may print a replacement object on stdout (no output
keeps it unchanged); a non-zero exit fails that step. Every payload carries `assignment_id`. Scripts
in a list run in order. `.py` files run with Python; anything else is executed directly, from the
workspace root with `TATA_HOOK_MOUNT_POINT` and `TATA_HOOK_PROJECT_ROOT` set. Hooks time out after
10 minutes.

| Point | Payload |
|---|---|
| `before_preprocess` | `students` (the count) |
| `after_preprocess_file` | `student_id`, `markdown` (return a changed `markdown`) |
| `after_preprocess` | `converted`, `failed`, `cancelled` |
| `before_grade` | `students` |
| `before_grade_submission` | `student_id`, `student_text`, `reference_text`, `system_prompt` |
| `after_grade_submission` | `student_id`, `result` (the model's reply) |
| `after_grade` | `graded`, `failed`, `cancelled` |
| `before_score` | `graded` |
| `after_score` | `scored`, `failed`, `cancelled` |

Only `after_preprocess_file`, `before_grade_submission`, and `after_grade_submission` change what
runs next; the others observe a step or stop it. Changing one of those three scripts redoes the
students it touches, like any other input.

## Troubleshooting

- **A local model times out.** Lower *Students graded at once* to 1–2; local servers answer one
  request at a time.
- **"Running in CLI/MCP".** Another front end holds the assignment's run lock; it is released when
  that run ends (or 90 seconds after a crash).
- **A figure shows "image not found".** Convert the assignment again.
- **Publishing refuses with a rubric mismatch.** Align the rubric on Canvas, remove it so TATA can
  create one, or change the local rubric.
- **macOS says TATA cannot be opened.** See the README's install section.
- **Exams.** Exam mode is not in TATA 2 yet. The v1 Python app is at the `prototype` tag
  (`git checkout prototype`); its own instructions are `docs/README-python.md` there.
