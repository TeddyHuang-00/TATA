# Score Review viewer — Textual TUI, web via textual-serve (--web).
# Usage: uv run cli view <score_dir> [--web]
from __future__ import annotations

import contextlib
import json
import re
import shlex
import sys
from pathlib import Path
from typing import Any, ClassVar

from pydantic import ValidationError
from pydantic_settings import CliApp
from rich.markup import escape
from textual import events
from textual.app import App, ComposeResult
from textual.binding import Binding
from textual.containers import Container, Horizontal, Vertical, VerticalScroll
from textual.dom import NoMatches
from textual.screen import Screen
from textual.widgets import (
    Button,
    Footer,
    Header,
    HelpPanel,
    Markdown,
    ProgressBar,
    Select,
    Static,
)

from src.shared.aliases import student_display_name
from src.shared.assignment_config import config_root, load_assignment_file
from src.shared.cli_options import ScoreReviewCliOptions
from src.shared.exam import _question_comment
from src.shared.plagiarism_display import (
    base_uid,
    convert_preview,  # ruff: ignore[unused-import] - re-exported: tests/preview_check.py imports it here
    find_raw_file,
    preview_content,
)
from src.shared.rubric import Criterion, get_rubric_definition, slugify_criterion_name
from src.shared.scoring import NOT_ANSWERED_FEEDBACK, calculate_criterion_score

# Layout threshold: stack the panels below this width (Textual has no media
# queries; same threshold as the discussion TUI viewer).
NARROW_WIDTH = 100

# Grouping key on the extracted rows: exam slugs start with q<n>_ and the
# rubric's human names with Q<n>. (enrichment replaces the slug before collapse).
_QUESTION_ROW = re.compile(r"(?i)^q(\d+)[._]")
# Rubric criterion names are Q<n>.-prefixed in exam rubrics.
_RUBRIC_QUESTION = re.compile(r"(?i)^q(\d+)\.")


def _extract_criterion_feedback(payload: object, prefix: str = "") -> list[dict]:
    rows: list[dict] = []
    if isinstance(payload, dict):
        feedback = payload.get("feedback")
        if isinstance(feedback, str) and feedback.strip():
            rows.append({
                "criterion": prefix or "criterion",
                "rating": str(payload.get("rating") or ""),
                "comment": feedback.strip(),
            })
        for key, value in payload.items():
            if key == "feedback":
                continue
            next_prefix = f"{prefix}.{key}" if prefix else str(key)
            rows.extend(_extract_criterion_feedback(value, next_prefix))
    elif isinstance(payload, list):
        for i, value in enumerate(payload):
            next_prefix = f"{prefix}[{i}]" if prefix else f"[{i}]"
            rows.extend(_extract_criterion_feedback(value, next_prefix))
    return rows


def _rubric_criteria(score_dir: Path) -> dict[str, Criterion]:
    """Rubric slug -> criterion, read from the config beside ``graded/``.

    {} when the folder has no config (fixture dirs) or it does not parse: the
    viewer must keep working, it only loses the point breakdown.
    """
    try:
        config_path = score_dir.parent / "config.toml"
        if not config_path.is_file():
            return {}
        # Same resolution as the grading stage, minus load_assignment_config
        # (that one creates the assignment directories).
        cfg = load_assignment_file(config_path)
        rubric = get_rubric_definition(
            (config_root(config_path) / cfg.grading.rubric).resolve()
        )
        return {slugify_criterion_name(c.name): c for c in rubric.criterion}
    except Exception:
        return {}


def _earned_points(criterion: Criterion, rating: str) -> float:
    """Criterion score for a rating string; raises on a rejected rating."""
    return calculate_criterion_score(
        criterion.pts,
        rating,
        criterion.grading,
        criterion.custom_scale,
        criterion.rating,
    )


def _apply_rubric(rows: list[dict], rubric: dict[str, Criterion]) -> None:
    """Swap matching slugs for the rubric name and add its points."""
    for row in rows:
        criterion = rubric.get(row["criterion"])
        if criterion is None:
            continue
        row["criterion"] = criterion.name
        row["points"] = criterion.pts
        # unknown rating: show the weight, not a made-up score
        with contextlib.suppress(Exception):
            row["earned"] = _earned_points(criterion, str(row["rating"]))


def _question_totals(
    payload: dict, rubric: dict[str, Criterion]
) -> list[tuple[int, float, float]]:
    """``(question, earned, possible)`` per rubric question, from the rubric.

    Built from every criterion, not from the visible rows: a full-credit
    criterion with empty feedback has no row but still carries points. A
    criterion with no (or an unrateable) JSON entry earns 0 of its points.
    """
    totals: dict[int, list[float]] = {}
    for slug, criterion in rubric.items():
        match = _RUBRIC_QUESTION.match(criterion.name.strip())
        if match is None:
            continue
        question = int(match.group(1))
        earned, possible = totals.get(question, [0.0, 0.0])
        possible += criterion.pts
        entry = payload.get(slug)
        rating = str(entry.get("rating", "")) if isinstance(entry, dict) else ""
        with contextlib.suppress(Exception):
            earned += _earned_points(criterion, rating)
        totals[question] = [earned, possible]
    return [(q, earned, possible) for q, (earned, possible) in sorted(totals.items())]


def _score_summary(payload: dict, rubric: dict[str, Criterion]) -> str:
    """``Q1 3/5 · Q2 5/8 · Total 47/100``; empty string without an exam rubric."""
    totals = _question_totals(payload, rubric)
    if not totals:
        return ""
    parts = [f"Q{q} {earned:g}/{possible:g}" for q, earned, possible in totals]
    earned_total = sum(earned for _q, earned, _p in totals)
    possible_total = sum(possible for _q, _e, possible in totals)
    parts.append(f"Total {earned_total:g}/{possible_total:g}")
    return " · ".join(parts)


def _row_label(item: dict) -> str:
    """Escaped row label: ``<name> — <earned>/<points> pts`` when weighted."""
    name = escape(item["criterion"])
    earned = item.get("earned")
    if "points" not in item or earned is None:
        return name
    return f"{name} — {earned:g}/{item['points']:g} pts"


def _collapse_blank_questions(rows: list[dict]) -> list[dict]:
    """One row for a question whose every criterion is the blank-answer
    sentinel (exam mode synthesizes one blank entry per criterion)."""
    groups: dict[int, list[int]] = {}
    for i, row in enumerate(rows):
        match = _QUESTION_ROW.match(row["criterion"])
        if match is not None:
            groups.setdefault(int(match.group(1)), []).append(i)
    collapsed: dict[int, dict] = {}
    dropped: set[int] = set()
    for number, indexes in groups.items():
        if all(rows[i]["comment"] == NOT_ANSWERED_FEEDBACK for i in indexes):
            row = {
                "criterion": f"Q{number}",
                "rating": rows[indexes[0]]["rating"],
                "comment": NOT_ANSWERED_FEEDBACK,
            }
            if all("points" in rows[i] for i in indexes):
                row["points"] = sum(rows[i]["points"] for i in indexes)
                row["earned"] = 0.0  # blank: nothing earned, full weight shown
            collapsed[indexes[0]] = row
            dropped.update(indexes[1:])
    return [collapsed.get(i, row) for i, row in enumerate(rows) if i not in dropped]


def _question_rows(payload: dict, rubric: dict[str, Criterion]) -> list[dict]:
    """One merged paste-ready comment per rubric question.

    SpeedGrader has a single comment box per question, so the criterion-by-
    criterion rows are useless there: reuse the exam exporter's builder.
    ``comment`` is the body only (what the copy keys put on the clipboard);
    the score rides in the row label instead. A question the builder cannot
    score (missing/unrateable rating) is skipped.
    """
    groups: dict[int, list[Criterion]] = {}
    for criterion in rubric.values():
        match = _RUBRIC_QUESTION.match(criterion.name.strip())
        if match is not None:
            groups.setdefault(int(match.group(1)), []).append(criterion)
    totals = {
        q: (earned, possible)
        for q, earned, possible in _question_totals(payload, rubric)
    }
    rows = []
    for number in sorted(groups):
        try:
            comment = _question_comment(groups[number], payload)
        except (KeyError, ValueError):
            continue
        earned, possible = totals[number]
        rows.append({
            "criterion": f"Q{number} — {earned:g}/{possible:g}",
            "rating": "",
            "comment": comment,
        })
    return rows


def _load_students(score_dir: Path) -> list[dict]:
    rubric = _rubric_criteria(score_dir)
    students = []
    for file in sorted(score_dir.glob("*.json"), key=lambda f: f.name.lower()):
        try:
            payload = json.loads(file.read_text(encoding="utf-8"))
        except Exception:
            continue
        if isinstance(payload, dict):
            rows = _extract_criterion_feedback(payload)
            _apply_rubric(rows, rubric)
            students.append({
                "student": file.stem,
                "criteria": _collapse_blank_questions(rows),
                "questions": _question_rows(payload, rubric),
                "json": payload,
                "raw_file": find_raw_file(score_dir, file.stem),
                "processed_file": _find_processed_file(score_dir, file.stem),
            })
    return students


def _find_processed_file(score_dir: Path, student_id: str) -> Path | None:
    """Locate the preprocess output for a student in a sibling processed/ dir."""
    for md_dir in (score_dir.parent / "processed", score_dir / "processed"):
        candidate = md_dir / f"{student_id}.md"
        if candidate.exists():
            return candidate
    return None


# Display order and color classes for rating filters.
RATING_ORDER = ["correct", "partial", "incorrect"]
RATING_CLASS = {
    "incorrect": "rating-incorrect",
    "completely incorrect": "rating-incorrect",
    "partial": "rating-partial",
    "somewhat incorrect": "rating-partial",
    "correct": "rating-correct",
    "somewhat correct": "rating-correct",
    "completely correct": "rating-correct",
}
# Background color per criterion name (feedback: the rating must be readable at
# a glance from the name alone). Rich markup resolves inline styles only —
# a CSS *class* like [rating-correct] parses but renders nothing — so the color
# has to be inlined as a CSS variable. Values come from this fixed map, never
# from the rating string itself (that would inject markup). The inline "auto"
# foreground keeps the contrast (default text on $success/$warning is ~1.5:1).
RATING_BG = {
    "rating-correct": "$success",
    "rating-partial": "$warning",
    "rating-incorrect": "$error",
}
# neutral background for "(empty)"/unmapped ratings
RATING_BG_NEUTRAL = "$foreground-muted"


def _rating_sort_key(rating: str) -> tuple[int, str]:
    lowered = rating.lower()
    rank = next(
        (i for i, base in enumerate(RATING_ORDER) if base in lowered.split()),
        len(RATING_ORDER),
    )
    return (rank, lowered)


def _filter_label(rating: str) -> str:
    """Filter-chip label: the escaped rating (markup stays literal), and
    "(empty)" for a rating with no visible content — the same bucket name
    ``visible_criteria`` falls back to."""
    return escape(rating) if rating.strip() else "(empty)"


class ScoreReviewScreen(Screen):
    """Reusable score-review screen (shared by CLI Viewer and the platform).

    Carries the full viewer UI/state — students, preview cache, bindings —
    so the platform can ``push_screen(ScoreReviewScreen(score_dir))`` while
    the CLI entry point keeps the original full-screen ``Viewer(App)`` shell.
    """

    CSS_PATH = "styles/score_review.tcss"
    BINDINGS: ClassVar = [
        ("left", "prev", "Prev"),
        ("right", "next", "Next"),
        ("up", "prev", "Prev"),
        ("down", "next", "Next"),
        ("j", "toggle_json", "Toggle raw JSON"),
        # v: one merged per-question comment per row (SpeedGrader has one box
        # per question); q is left alone for quit.
        ("v", "toggle_question_mode", "By question"),
        ("1", "copy_criterion('1')", "Copy comment 1"),
        ("2", "copy_criterion('2')", "Copy comment 2"),
        ("3", "copy_criterion('3')", "Copy comment 3"),
        ("4", "copy_criterion('4')", "Copy comment 4"),
        ("5", "copy_criterion('5')", "Copy comment 5"),
        ("6", "copy_criterion('6')", "Copy comment 6"),
        ("7", "copy_criterion('7')", "Copy comment 7"),
        ("8", "copy_criterion('8')", "Copy comment 8"),
        ("9", "copy_criterion('9')", "Copy comment 9"),
        ("0", "copy_criterion('10')", "Copy comment 10"),
        ("escape", "close", "Back"),
    ]

    def __init__(self, score_dir: Path, pop_on_escape: bool = False) -> None:
        super().__init__()
        # pop_on_escape: True when pushed on a platform screen (esc pops back);
        # False in the CLI Viewer, where the screen below is the App's own empty
        # default Screen — esc is a no-op there (crossing that boundary removed
        # the review screen with no way back, see design/03 §3.3).
        self.pop_on_escape = pop_on_escape
        self.rubric = _rubric_criteria(score_dir)
        self.students = _load_students(score_dir)
        # Display names come from the alias.toml chain; the assignment root is
        # score_dir.parent, so the chain candidates are assignment root /
        # parent / parent.parent alias.toml files (see src.shared.aliases).
        assignment_root = score_dir.parent
        assignments_dir = assignment_root.parent.parent
        course_dir_name = assignment_root.parent.name
        assignment_dir_name = assignment_root.name
        for s in self.students:
            s["sortable_name"] = student_display_name(
                assignments_dir,
                course_dir_name,
                assignment_dir_name,
                base_uid(s["student"]),
            )
        # deterministic order: sortable name, then user id
        self.students.sort(key=lambda s: (s["sortable_name"].lower(), s["student"]))
        self.index = 0
        self.show_json = False
        # False: one row per criterion (rating filters); True: one row per
        # rubric question with the merged paste-ready comment (filters off).
        self.by_question = False
        # student id -> (kind, content); rebuilt lazily per student.
        self.preview_cache: dict[str, tuple[str, str]] = {}
        self.preview_pending: set[str] = set()
        # rating -> bool; default all on (web version pre-selects everything)
        ratings: set[str] = {
            c["rating"] or "(empty)" for s in self.students for c in s["criteria"]
        }
        self.rating_on = dict.fromkeys(sorted(ratings, key=_rating_sort_key), True)
        # Filter button widget ids are positional, never built from the rating
        # text: a rating can be empty or hold characters Textual rejects in ids
        # ("filter-(empty)"/"filter-correct]" crashed compose()). Reversible
        # mapping id -> rating for _sync_filters/on_button_pressed.
        self._filter_ids = {
            f"filter-{i}": rating for i, rating in enumerate(self.rating_on)
        }

    def compose(self) -> ComposeResult:
        yield Header(show_clock=False)
        with Horizontal(id="toolbar"):
            yield Button("◀ Prev", id="prev-btn", flat=True)
            yield Select(
                [
                    (f"{s['sortable_name']} ({s['student']})", i)
                    for i, s in enumerate(self.students)
                ]
                or [("(none)", -1)],
                id="student-select",
                prompt="",
                allow_blank=False,
            )
            yield Button("Next ▶", id="next-btn", flat=True)
        yield ProgressBar(id="progress", show_percentage=False, show_eta=False)
        with Horizontal(id="filters"):
            for fid, rating in self._filter_ids.items():
                cls = RATING_CLASS.get(rating.lower(), "rating-other")
                yield Button(
                    _filter_label(rating),
                    id=fid,
                    flat=True,
                    classes=f"filter {cls}",
                )
        with Horizontal(id="content-horizontal"):
            with Vertical(id="criteria-column"):
                yield Static(id="score-summary")
                yield Static(id="mode-hint")
                with VerticalScroll(id="criteria-scroll"):
                    yield Static(id="criteria-list")
                    yield Markdown("", id="json-view")
            with (
                Container(id="preview-panel") as panel,
                VerticalScroll(id="preview-scroll"),
            ):
                # ponytail: raw/submission text may contain [brackets] (citations,
                # markdown links) — never parse it as rich markup.
                yield Static("", id="preview-text", markup=False)
                yield Markdown("", id="preview-markdown")
        self.preview_panel = panel
        panel.border_title = "Raw File"
        yield Footer()

    def on_mount(self) -> None:
        progress = self.query_one("#progress", ProgressBar)
        progress.total = len(self.students)
        self._sync_filters()
        self._render_review()

    def on_resize(self, event: events.Resize) -> None:
        content = self.query_one("#content-horizontal")
        content.set_class(event.size.width < NARROW_WIDTH, "narrow")

    # -- helpers ---------------------------------------------------------

    @property
    def current(self) -> dict | None:
        return self.students[self.index] if self.students else None

    def visible_criteria(self, student: dict) -> list[dict]:
        if self.by_question:
            # merged question blocks: rating filters do not apply (a question
            # row has no rating of its own)
            return student.get("questions", [])
        return [
            c
            for c in student["criteria"]
            if self.rating_on.get(c["rating"] or "(empty)", True)
        ]

    def _sync_filters(self) -> None:
        for fid, rating in self._filter_ids.items():
            btn = self.query_one(f"#{fid}", Button)
            btn.set_class(not self.rating_on[rating], "off")

    def _render_review(self) -> None:
        s = self.current
        self._refresh_preview()
        listing = self.query_one("#criteria-list", Static)
        summary = self.query_one("#score-summary", Static)
        hint = self.query_one("#mode-hint", Static)
        json_view = self.query_one("#json-view", Markdown)
        prev = self.query_one("#prev-btn", Button)
        nxt = self.query_one("#next-btn", Button)
        select = self.query_one("#student-select", Select)
        progress = self.query_one("#progress", ProgressBar)

        if not s:
            listing.update("No student data in this folder.")
            summary.update("")
            hint.update("")
            prev.disabled = nxt.disabled = True
            return

        prev.disabled = self.index == 0
        nxt.disabled = self.index == len(self.students) - 1
        progress.update(progress=self.index + 1)
        if select.value != self.index:
            select.value = self.index

        lines = []
        # Numbering and the copy keys (1-9, 0=10) must read the SAME list: both
        # enumerate visible_criteria(), so the number a row shows is the key
        # that copies it even after rating filters change the visible set.
        for i, item in enumerate(self.visible_criteria(s), 1):
            if self.by_question:
                # merged blocks carry no rating: neutral background
                bg = RATING_BG_NEUTRAL
            else:
                rating = item["rating"] or "(empty)"
                cls = RATING_CLASS.get(rating.lower(), "rating-other")
                bg = RATING_BG.get(cls, RATING_BG_NEUTRAL)
            lines.append(
                f"[b][auto on {bg}]{i}. {_row_label(item)}[/][/b]  "
                f"{escape(item['comment'])}\n"
            )
        if lines:
            listing.update("\n".join(lines))
        else:
            listing.update(
                "No rubric questions in this folder."
                if self.by_question
                else "No comments match the selected rating filter."
            )
        # From the rubric, not from the rows: full-credit criteria with empty
        # feedback have no row but still count toward their question. Shown in
        # both modes; the mode hint is a separate line, never a replacement.
        summary.update(_score_summary(s["json"], self.rubric))
        if not self.rubric:
            hint.update("")
        else:
            label = (
                "by question · v: criteria" if self.by_question else "v: by question"
            )
            hint.update(f"{label} · 3 copies Q3")
        json_view.update(
            f"```json\n{json.dumps(s['json'], indent=2)}\n```" if self.show_json else ""
        )

    # -- raw file preview -------------------------------------------------

    def _refresh_preview(self) -> None:
        """Show cached preview or kick off a build worker for the current
        student (content is cached by student id)."""
        s = self.current
        if not s:
            self._show_preview(None, "text", "No student data in this folder.")
            return
        cached = self.preview_cache.get(s["student"])
        if cached is not None:
            self._show_preview(s, *cached)
            return
        raw = s.get("raw_file")
        processed = s.get("processed_file")
        if raw is None and processed is None:
            self._show_preview(s, "text", "No submission file found for this student.")
            return
        if s["student"] in self.preview_pending:
            return
        self.preview_pending.add(s["student"])
        self._show_preview(
            s, "text", f"Converting {raw.name}…" if raw is not None else "Loading…"
        )
        self.run_worker(
            lambda: self._build_preview_sync(raw, processed, s["student"]),
            thread=True,
            group="preview",
            exclusive=True,
        )

    def _show_preview(self, s: dict | None, kind: str, content: str) -> None:
        text_view = self.query_one("#preview-text", Static)
        md_view = self.query_one("#preview-markdown", Markdown)
        submission = s.get("raw_file") or s.get("processed_file") if s else None
        self.preview_panel.border_title = (
            f"Preview: {submission.name}" if submission else "Preview"
        )
        is_markdown = kind == "markdown"
        text_view.display = not is_markdown
        md_view.display = is_markdown
        (md_view if is_markdown else text_view).update(content)

    def _build_preview_sync(
        self, raw: Path | None, processed: Path | None, student: str
    ) -> None:
        try:
            result: tuple[str, str] | None = preview_content(raw, processed)
        except Exception as error:
            result = ("text", f"Preview failed:\n{error}")
        self.app.call_from_thread(self._on_preview_ready, student, result)

    def _on_preview_ready(self, student: str, result: tuple[str, str] | None) -> None:
        self.preview_pending.discard(student)
        if result is not None:
            self.preview_cache[student] = result
        s = self.current
        if s is not None and s["student"] == student:
            self._show_preview(s, *(result or ("text", "No preview available.")))

    # -- actions / handlers ----------------------------------------------

    def action_prev(self) -> None:
        if self.index > 0:
            self.index -= 1
            self._render_review()

    def action_next(self) -> None:
        if self.index < len(self.students) - 1:
            self.index += 1
            self._render_review()

    def action_toggle_json(self) -> None:
        self.show_json = not self.show_json
        self._render_review()

    def action_toggle_question_mode(self) -> None:
        self.by_question = not self.by_question
        self._render_review()

    def action_close(self) -> None:
        """Pop back to the previous screen (platform push); CLI: no-op."""
        if self.pop_on_escape and len(self.app.screen_stack) > 1:
            self.app.pop_screen()

    def action_copy_criterion(self, pos: str) -> None:
        s = self.current
        items = self.visible_criteria(s) if s else []
        idx = int(pos) - 1
        if 0 <= idx < len(items):
            item = items[idx]
            self.app.copy_to_clipboard(item["comment"])
            self.notify(f"Copied comment for {item['criterion']}")

    def on_button_pressed(self, event: Button.Pressed) -> None:
        bid = event.button.id or ""
        if bid == "prev-btn":
            self.action_prev()
        elif bid == "next-btn":
            self.action_next()
        elif bid in self._filter_ids:
            rating = self._filter_ids[bid]
            self.rating_on[rating] = not self.rating_on[rating]
            self._sync_filters()
            self._render_review()

    def on_select_changed(self, event: Select.Changed) -> None:
        # Textual auto-picks options[0] at mount and posts real Changed events
        # for it; blank selects deliver Select.NULL. Only accept in-range indices.
        if (
            event.select.id == "student-select"
            and isinstance(event.value, int)
            and 0 <= event.value < len(self.students)
        ):
            self.index = event.value
            self._render_review()


def open_score_review(app: App[Any], assignment_dir: Path) -> None:
    """Push ScoreReviewScreen for an assignment's graded dir (shared by platform screens)."""
    graded = assignment_dir / "graded"
    if not list(graded.glob("*.json")):
        app.notify("No graded files — run grade first", severity="warning")
        return
    app.push_screen(ScoreReviewScreen(graded, pop_on_escape=True))


class Viewer(App):
    """CLI view: full-screen App hosting ScoreReviewScreen (thin shell).

    All behavior lives on ScoreReviewScreen; ``run()`` starts this App
    exactly as before, so ``main.py view`` / ``uv run cli view`` are
    unchanged.
    """

    TITLE = "Score Review"

    BINDINGS: ClassVar = [Binding("?", "toggle_help", "Keys")]

    def __init__(self, args: ScoreReviewCliOptions) -> None:
        super().__init__()
        self.score_dir = args.score_dir

    def on_mount(self) -> None:
        # ponytail: a Screen composed inline gets zero size in Textual 8.2,
        # so the CLI shell pushes it — the same contract the platform uses.
        self.push_screen(ScoreReviewScreen(self.score_dir))

    def action_toggle_help(self) -> None:
        """Toggle the native keys panel ('?': built-in show/hide wrapped)."""
        try:
            self.screen.query_one(HelpPanel)
        except NoMatches:
            self.action_show_help_panel()
        else:
            self.action_hide_help_panel()


def _serve_web(score_dir: Path) -> None:
    """Run the viewer under textual-serve (http://localhost:8000)."""
    from textual_serve.server import Server  # ruff: ignore[import-outside-top-level]

    command = f"uv run cli view {shlex.quote(str(score_dir))}"
    Server(command).serve()


def run(args: ScoreReviewCliOptions) -> None:
    """Entry shared by `main.py view` and the `cli view` command."""
    if args.web:
        _serve_web(args.score_dir)
    else:
        Viewer(args).run()


def main() -> None:
    try:
        args = CliApp.run(ScoreReviewCliOptions)
    except ValidationError as exc:
        msg = exc.errors()[0]["msg"]
        if msg.startswith("Value error, "):
            msg = msg.removeprefix("Value error, ")
        print(f"error: {msg}", file=sys.stderr)
        raise SystemExit(2) from exc
    run(args)


if __name__ == "__main__":
    main()
