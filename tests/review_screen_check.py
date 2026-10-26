"""Runnable headless check for ScoreReviewScreen reuse (T5).

Follows tests/preview_check.py: App.run_test() + Pilot on temporary fixture
data. Verifies the platform integration contract:
- ScoreReviewScreen can be pushed on an arbitrary App (push_screen)
- the screen renders (students loaded, criteria list populated)
- prev/next bindings still work inside the pushed screen
- escape pops back to the underlying screen
- Viewer is now a thin shell that composes ScoreReviewScreen
- criterion rows: number = copy key (both read the visible/filtered list),
  name background = rating color, no rating text
- ``v``: one merged paste-ready question comment per row (copy with 1-9, 0=10)

Run: uv run tests/review_screen_check.py
"""

from __future__ import annotations

import asyncio
import json
import re
import tempfile
from math import isclose
from pathlib import Path

try:  # script run: tests/ is sys.path[0]; pytest: imported as tests.<this>
    from e2e_common import write_aliases, write_graded  # isort: skip - seeds repo-root sys.path before src imports
except ModuleNotFoundError:
    from tests.e2e_common import write_aliases, write_graded  # isort: skip
from rich.style import Style
from src.shared.cli_options import ScoreReviewCliOptions
from src.shared.scoring import NOT_ANSWERED_FEEDBACK
from src.tui.score_review import (
    ScoreReviewScreen,
    Viewer,
    _filter_label,
    _load_students,
    _question_totals,
    _rubric_criteria,
    find_raw_file,
)
from textual import events
from textual.app import App, ComposeResult
from textual.color import Color
from textual.geometry import Size
from textual.pilot import Pilot
from textual.screen import Screen
from textual.widget import Widget
from textual.widgets import Button, Select, Static


class _Harness(App):
    """Stand-in platform shell: a home screen to push onto."""

    def compose(self) -> ComposeResult:
        yield Static("home", id="home")


async def main() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        graded = _write_fixture(Path(tmp))

        # 1. platform contract: push -> render -> esc pops back
        app = _Harness()
        async with app.run_test(size=(120, 40)) as pilot:
            await pilot.pause()
            home = app.query_one("#home", Static)
            assert home.display
            assert len(app.screen_stack) == 1

            app.push_screen(ScoreReviewScreen(graded, pop_on_escape=True))
            await pilot.pause()
            assert isinstance(app.screen, ScoreReviewScreen), type(app.screen)
            review = app.screen
            assert [s["student"] for s in review.students] == [
                "100001",
                "333333_LATE_0",
                "100002",
                "100003",
            ]
            assert [s["sortable_name"] for s in review.students] == [
                "Doe, A",
                "Doe, Jane",
                "Zed, Z",
                "Zulu, Z",
            ]
            # _LATE_N stem resolves to the base-uid alias, shown raw in the id
            late = next(s for s in review.students if s["student"] == "333333_LATE_0")
            assert late["sortable_name"] == "Doe, Jane", late
            select = review.query_one("#student-select", Select)
            prompts = [str(prompt) for prompt, _ in select._options]  # type: ignore[attr-defined]
            assert "Doe, Jane (333333_LATE_0)" in prompts, """
                alias must render with the RAW stem in the id part
            """
            listing = review.query_one("#criteria-list", Static)
            assert "good work" in str(listing.content), str(listing.content)

            # D9 framing: both columns are single round $primary panels in the
            # wide and in the stacked (narrow) layout (shared score_review.tcss)
            await _check_panel_frames(app, review, pilot)

            # numbered criteria: number = copy key, name bg = rating color
            await _check_criteria_rendering(app, review, pilot)

            # filter buttons work for every rating (empty / illegal-id chars)
            await _check_filter_buttons(review, pilot)

            # bindings still live inside the pushed screen (next student)
            await pilot.press("right")
            assert review.index == 1, review.index

            # a fully blank question (sentinel on every criterion) is one row
            await _check_blank_question(review, pilot)

            # esc pops back to the underlying screen
            await pilot.press("escape")
            await pilot.pause()
            assert not isinstance(app.screen, ScoreReviewScreen)
            assert len(app.screen_stack) == 1
            assert app.query_one("#home", Static).display

        # 2. CLI shell: Viewer pushes ScoreReviewScreen full-screen on mount
        viewer = Viewer(ScoreReviewCliOptions(score_dir=graded))
        async with viewer.run_test(size=(120, 40)) as pilot:
            await pilot.pause()
            assert isinstance(viewer.screen, ScoreReviewScreen), type(viewer.screen)
            assert len(viewer.screen.students) == 4
            listing = viewer.screen.query_one("#criteria-list", Static)
            assert "good work" in str(listing.content)
            # the CLI viewer path gets the same framed criteria panel
            _assert_round_primary_frame(
                viewer.screen.query_one("#criteria-scroll"),
                Color.parse(viewer.get_css_variables()["primary"]),
                "cli-criteria",
            )

            # esc is a no-op in the CLI shell: the stack below is the App's own
            # default Screen, not a platform screen to pop back to.
            stack_before = len(viewer.screen_stack)
            await pilot.press("escape")
            await pilot.pause()
            assert isinstance(viewer.screen, ScoreReviewScreen), type(viewer.screen)
            assert len(viewer.screen_stack) == stack_before

        # 3. find_raw_file: folder members resolve by exact stem (body) or
        # by base-uid match (attachment members <uid>_N / <uid>_LATE_N).
        _check_find_raw_file(Path(tmp))

        # 4. rubric breakdown: row names + earned/points, per-question subtotals
        await _check_score_breakdown(Path(tmp))

        # 5. v: by-question mode — one merged comment per row, one key to copy
        await _check_question_mode(Path(tmp))

    print("review screen check OK")


def _assert_round_primary_frame(panel: Widget, primary: Color, name: str) -> None:
    """All four panel edges are a single ``round $primary`` border (D9)."""
    edges = (
        panel.styles.border_top,
        panel.styles.border_right,
        panel.styles.border_bottom,
        panel.styles.border_left,
    )
    for edge in edges:
        assert edge[0] == "round", (name, edges)
        assert edge[1] == primary, (name, edges)


async def _check_panel_frames(app: App, review: Screen, pilot: Pilot) -> None:
    """Both columns are identical round ``$primary`` frames, in the wide and
    in the stacked (narrow) layout — no edge may be dropped."""
    primary = Color.parse(app.get_css_variables()["primary"])
    criteria = review.query_one("#criteria-scroll")
    _assert_round_primary_frame(criteria, primary, "criteria")
    _assert_round_primary_frame(review.query_one("#preview-panel"), primary, "preview")
    # narrow drops nothing: the old border-right:none override is gone
    review.on_resize(events.Resize(size=Size(80, 40), virtual_size=Size(80, 40)))
    await pilot.pause()
    content_h = review.query_one("#content-horizontal")
    assert content_h.has_class("narrow"), "narrow class not applied"
    assert criteria.styles.border_right[0] == "round", criteria.styles.border_right
    review.on_resize(events.Resize(size=Size(120, 40), virtual_size=Size(120, 40)))
    await pilot.pause()
    assert not content_h.has_class("narrow"), "wide class not restored"


def _write_fixture(tmp: Path) -> Path:
    """graded/ fixture: four students, the first with five criteria (see
    ``_add_multi_criteria``) and the last with a fully blank question;
    alias.toml at the assignment root supplies names."""
    graded = tmp / "graded"
    graded.mkdir()
    write_graded(graded, "100001", "correct", "good work")
    _add_multi_criteria(graded / "100001.json")
    write_graded(graded, "100002", "partial", "meh")
    # whole blank question (exam sentinel on every criterion) + a normal one
    write_graded(graded, "100003", "correct", "good work")
    _add_blank_question(graded / "100003.json")
    # late submission: fetch suffixes the stem (_LATE_0); the alias key is the
    # base uid ("333333").
    write_graded(graded, "333333_LATE_0", "partial", "late")
    write_aliases(
        tmp / "alias.toml",
        students={
            "100001": "Doe, A",
            "100002": "Zed, Z",
            "100003": "Zulu, Z",
            "333333": "Doe, Jane",
        },
    )
    return graded


def _add_blank_question(path: Path) -> None:
    """Add Q2 criteria that all carry the blank-answer sentinel: the review
    listing must collapse them into a single ``Q2`` row."""
    payload = json.loads(path.read_text(encoding="utf-8"))
    for name in ("q2_1_first", "q2_2_second"):
        payload[name] = {"rating": "incorrect", "feedback": NOT_ANSWERED_FEEDBACK}
    path.write_text(json.dumps(payload), encoding="utf-8")


def _add_multi_criteria(path: Path) -> None:
    """Add partial/incorrect/empty/bracket-rating/markup-rating criteria to a
    graded record: row numbers and their background colors must follow the
    visible (filtered) list and the rating -> color map. The empty rating and
    ``correct]`` both crashed ``compose()`` when the filter button id was built
    from the rating text (illegal Textual id characters); ``[red]boom[/red]``
    renders as a styled chip when the label is not escaped — regression
    coverage for all three."""
    payload = json.loads(path.read_text(encoding="utf-8"))
    payload["task2"] = {"rating": "partial", "feedback": "half right"}
    payload["task3"] = {"rating": "incorrect", "feedback": "wrong"}
    # empty rating -> the "(empty)" filter bucket
    payload["task4"] = {"rating": "", "feedback": "no rating"}
    # "correct]" is not a Textual id character: id=f"filter-correct]" crashed
    payload["task5"] = {"rating": "correct]", "feedback": "weird rating"}
    # markup-shaped rating: the chip label must show it literally, unstyled
    payload["task6"] = {"rating": "[red]boom[/red]", "feedback": "markup rating"}
    path.write_text(json.dumps(payload), encoding="utf-8")


def _rendered_rows(listing: Static) -> dict[int, str]:
    """Content-row index -> rendered text (``render_line`` is content-relative)."""
    return {y: listing.render_line(y).text.rstrip() for y in range(listing.size.height)}


def _rgb(color: object) -> str:
    """Opaque RGB hex string (no '#', lowercase). ``get_style_at`` hands back
    *rich* Colors (never equal to a textual ``Color``), and textual's ``.hex``
    appends alpha — so compare the RGB triple only."""
    triplet = getattr(color, "triplet", None)
    if triplet is not None:
        return str(triplet.hex).lstrip("#").lower()
    red, green, blue = color[:3]  # type: ignore[index]
    return f"{red:02x}{green:02x}{blue:02x}"


def _expected_bg(css: dict[str, str], css_var: str) -> str:
    """Rendered background for a CSS color variable. Translucent tokens (e.g.
    ``$foreground-muted``, 60% alpha) are composited over the screen
    background, so compare against that blend rather than the raw token."""
    token = Color.parse(css[css_var])
    # an opaque token has blend factor 0, which returns the token itself
    return _rgb(token.blend(Color.parse(css["background"]), 1.0 - token.a))


def _name_styles(listing: Static, y: int, width: int) -> list[Style]:
    """Styles across a name span: ``get_style_at`` is region-relative, so
    content rows are offset by the widget's padding."""
    padding = listing.styles.padding
    pad_left = int(getattr(padding.left, "value", padding.left))
    pad_top = int(getattr(padding.top, "value", padding.top))
    return [
        listing.get_style_at(x, y + pad_top) for x in range(pad_left, pad_left + width)
    ]


async def _check_criteria_rendering(app: App, review: Screen, pilot: Pilot) -> None:
    """Feedback #4: criterion rows are numbered ``1..n`` in the *visible* list
    order (the same list the copy keys read), the name's background is the
    rating color, and no rating text is rendered."""
    listing = review.query_one("#criteria-list", Static)
    css = app.get_css_variables()

    expected = [
        ("1. task1", "good work", "success"),
        ("2. task2", "half right", "warning"),
        ("3. task3", "wrong", "error"),
        # empty / unmapped ratings: neutral fallback background, never a crash
        ("4. task4", "no rating", "foreground-muted"),
        ("5. task5", "weird rating", "foreground-muted"),
        ("6. task6", "markup rating", "foreground-muted"),
    ]
    rows = _rendered_rows(listing)
    for prefix, comment, css_var in expected:
        y = next((y for y, text in rows.items() if text.startswith(prefix)), None)
        assert y is not None, (prefix, rows)
        assert comment in rows[y], (prefix, rows[y])
        styles = _name_styles(listing, y, len(prefix))
        assert {_rgb(style.bgcolor) for style in styles} == {
            _expected_bg(css, css_var)
        }, (
            prefix,
            {_rgb(style.bgcolor) for style in styles},
            css_var,
        )
        # no [reverse]: it flips the name back to a foreground color, i.e. the
        # rating color would no longer be the *background*
        assert not any(style.reverse for style in styles), (prefix, styles)
        # the inline "auto" foreground resolves to pure black/white; without it
        # the default foreground on $success/$warning is ~1.5:1 contrast
        assert {_rgb(style.color) for style in styles} <= {"000000", "ffffff"}, prefix
    assert "rating:" not in str(listing.content), str(listing.content)

    # number <-> copy key read the same list: pressing "1" copies the comment
    # of the row labelled "1." (before and after filtering)
    await pilot.press("1")
    assert app.clipboard == "good work", app.clipboard
    await pilot.press("4")
    assert app.clipboard == "no rating", app.clipboard
    await pilot.press("5")
    assert app.clipboard == "weird rating", app.clipboard
    await pilot.press("6")
    assert app.clipboard == "markup rating", app.clipboard
    # a number past the visible rows is a no-op, never an IndexError
    await pilot.press("7")
    assert app.clipboard == "markup rating", app.clipboard

    review.rating_on["correct"] = False
    review._sync_filters()
    review._render_review()
    await pilot.pause()
    assert {text for text in _rendered_rows(listing).values() if text} == {
        "1. task2  half right",
        "2. task3  wrong",
        "3. task4  no rating",
        "4. task5  weird rating",
        "5. task6  markup rating",
    }, _rendered_rows(listing)
    await pilot.press("1")
    assert app.clipboard == "half right", app.clipboard
    await pilot.press("3")
    assert app.clipboard == "no rating", app.clipboard

    review.rating_on["correct"] = True
    review._sync_filters()
    review._render_review()
    await pilot.pause()


def _filter_button(review: Screen, label: str) -> Button:
    """The filter button showing ``label`` (the rating text is the label)."""
    return next(
        button
        for button in review.query("#filters Button")
        if str(button.label) == label
    )


async def _click_filter(pilot: Pilot, button: Button) -> None:
    """Click a filter button, waiting out the press-animation debounce: a
    second click while the 0.2 s ``-active`` animation runs is ignored."""
    await pilot.click(button)
    for _ in range(20):
        await pilot.pause()
        if not button.has_class("-active"):
            return
        await asyncio.sleep(0.05)


async def _check_blank_question(review: Screen, pilot: Pilot) -> None:
    """Exam sentinel: a question whose every criterion carries it is one row."""
    review.index = next(
        i for i, s in enumerate(review.students) if s["student"] == "100003"
    )
    review._render_review()
    await pilot.pause()
    listing = review.query_one("#criteria-list", Static)
    rows = [text for text in _rendered_rows(listing).values() if text]
    assert rows == [
        "1. task1  good work",
        "2. Q2  No answer submitted.",
    ], rows


async def _check_filter_buttons(review: Screen, pilot: Pilot) -> None:
    """Regression: an empty rating, a bracket rating (``correct]``) and a
    markup rating (``[red]boom[/red]``) all hit the two rating-shaped chips.
    ``filter-(empty)`` / ``filter-correct]`` are invalid Textual ids (ids are
    now positional and map back to the rating), and an unescaped markup rating
    renders as a style instead of literal text. Every chip must show readable
    literal text, and toggling it must update the visible list."""
    buttons = list(review.query("#filters Button"))
    labels = {str(button.label) for button in buttons}
    assert {"(empty)", "correct]", "[red]boom[/red]"} <= labels, labels
    # no chip may be blank: a whitespace-only rating falls back to "(empty)"
    assert all(str(button.label).strip() for button in buttons), labels
    assert _filter_label("   ") == "(empty)"
    listing = review.query_one("#criteria-list", Static)

    def rows() -> set[str]:
        return {text for text in _rendered_rows(listing).values() if text}

    # "(empty)" toggles the empty-rating row out and back in
    empty_btn = _filter_button(review, "(empty)")
    await _click_filter(pilot, empty_btn)
    assert review.rating_on["(empty)"] is False
    assert empty_btn.has_class("off"), empty_btn.classes
    assert not any("no rating" in text for text in rows()), rows()
    await _click_filter(pilot, empty_btn)
    assert review.rating_on["(empty)"] is True
    assert not empty_btn.has_class("off"), empty_btn.classes
    assert any("no rating" in text for text in rows()), rows()

    # "correct]": the id -> rating reverse mapping survives the toggle
    bracket_btn = _filter_button(review, "correct]")
    await _click_filter(pilot, bracket_btn)
    assert review.rating_on["correct]"] is False
    assert not any("weird rating" in text for text in rows()), rows()
    await _click_filter(pilot, bracket_btn)
    assert review.rating_on["correct]"] is True
    assert any("weird rating" in text for text in rows()), rows()

    # "[red]boom[/red]": markup-shaped rating stays literal text on the chip
    markup_btn = _filter_button(review, "[red]boom[/red]")
    await _click_filter(pilot, markup_btn)
    assert review.rating_on["[red]boom[/red]"] is False
    assert not any("markup rating" in text for text in rows()), rows()
    await _click_filter(pilot, markup_btn)
    assert review.rating_on["[red]boom[/red]"] is True
    assert any("markup rating" in text for text in rows()), rows()


_BREAKDOWN_CONFIG = (
    '[grading]\nrubric = "rubrics/x.toml"\n'
    'system_prompt = "prompt/system.md"\nprovider = "ollama"\n'
)
# Q1 = 5 pts (2 + 3), Q2 = 5 pts. Q1.2 is full credit with no feedback: no row,
# but its points still belong to the Q1 subtotal.
_BREAKDOWN_RUBRIC = (
    '[[criterion]]\nname = "Q1.1 alpha"\ndesc = "d"\nrating = "ternary"\npts = 2\n\n'
    '[[criterion]]\nname = "Q1.2 beta"\ndesc = "d"\nrating = "binary"\npts = 3\n\n'
    '[[criterion]]\nname = "Q2.1 gamma"\ndesc = "d"\nrating = "binary"\npts = 5\n'
)


def _write_breakdown_fixture(tmp: Path) -> tuple[Path, Path]:
    """Nested ``data/<course>/<assignment>/`` config + rubric, plus a bare
    ``graded/`` dir with no config beside it (slug labels must survive)."""
    tree = tmp / "breakdown"
    graded = tree / "data" / "271218" / "3058432" / "graded"
    graded.mkdir(parents=True)
    (graded.parent / "config.toml").write_text(_BREAKDOWN_CONFIG, encoding="utf-8")
    rubric = tree / "data" / "rubrics" / "x.toml"
    rubric.parent.mkdir(parents=True)
    rubric.write_text(_BREAKDOWN_RUBRIC, encoding="utf-8")
    bare = tmp / "bare" / "graded"
    payloads = {
        "100001": {
            "q1_1_alpha": {"rating": "partial", "feedback": "half right"},
            "q1_2_beta": {"rating": "correct", "feedback": ""},
            "q2_1_gamma": {"rating": "incorrect", "feedback": "wrong"},
        },
        # every criterion carries the blank sentinel: each question collapses
        # to ONE row that still carries the question's weight
        "100002": {
            slug: {"rating": "incorrect", "feedback": NOT_ANSWERED_FEEDBACK}
            for slug in ("q1_1_alpha", "q1_2_beta", "q2_1_gamma")
        },
    }
    for target in (graded, bare):
        target.mkdir(parents=True, exist_ok=True)
        for uid, payload in payloads.items():
            (target / f"{uid}.json").write_text(json.dumps(payload), encoding="utf-8")
    return graded, bare


async def _check_score_breakdown(tmp: Path) -> None:
    """Rubric name + earned/points per row and a per-question ``#score-summary``;
    a folder without config.toml keeps today's slug labels and empty summary."""
    graded, bare = _write_breakdown_fixture(tmp)

    rubric = _rubric_criteria(graded)
    assert sorted(rubric) == ["q1_1_alpha", "q1_2_beta", "q2_1_gamma"], rubric
    students = _load_students(graded)
    student = students[0]
    rows = {row["criterion"]: row for row in student["criteria"]}
    # the rubric name replaces the slug; points/earned come from the rubric
    assert set(rows) == {"Q1.1 alpha", "Q2.1 gamma"}, rows
    assert rows["Q1.1 alpha"]["points"] == 2, rows["Q1.1 alpha"]
    assert isclose(rows["Q1.1 alpha"]["earned"], 1.0), rows["Q1.1 alpha"]
    assert rows["Q2.1 gamma"]["points"] == 5, rows["Q2.1 gamma"]
    assert isclose(rows["Q2.1 gamma"]["earned"], 0.0), rows["Q2.1 gamma"]
    assert _question_totals(student["json"], rubric) == [
        (1, 4.0, 5.0),
        (2, 0.0, 5.0),
    ], _question_totals(student["json"], rubric)

    # blank answer: one row per question, still carrying the summed weight
    collapsed = students[1]["criteria"]
    assert [row["criterion"] for row in collapsed] == ["Q1", "Q2"], collapsed
    assert [row["points"] for row in collapsed] == [5, 5], collapsed
    assert [row["earned"] for row in collapsed] == [0, 0], collapsed

    # no config.toml beside the graded dir: slug labels, no points, no summary
    assert _rubric_criteria(bare) == {}
    plain = _load_students(bare)[0]
    assert [row["criterion"] for row in plain["criteria"]] == [
        "q1_1_alpha",
        "q2_1_gamma",
    ], plain["criteria"]
    assert all("points" not in row for row in plain["criteria"]), plain["criteria"]

    app = _Harness()
    async with app.run_test(size=(120, 40)) as pilot:
        app.push_screen(ScoreReviewScreen(graded))
        await pilot.pause()
        summary = app.screen.query_one("#score-summary", Static)
        assert str(summary.content) == "Q1 4/5 · Q2 0/5 · Total 4/10", summary.content
        # directly above the criteria panel, in the same grid column
        scroll = app.screen.query_one("#criteria-scroll")
        assert summary.region.y < scroll.region.y, (summary.region, scroll.region)
        assert summary.region.x == scroll.region.x, (summary.region, scroll.region)
        listing = app.screen.query_one("#criteria-list", Static)
        rows = {text for text in _rendered_rows(listing).values() if text}
        assert rows == {
            "1. Q1.1 alpha — 1/2 pts  half right",
            "2. Q2.1 gamma — 0/5 pts  wrong",
        }, rows

        # blank student: collapsed rows render their weight and a 0 subtotal
        app.screen.index = 1
        app.screen._render_review()
        await pilot.pause()
        summary = app.screen.query_one("#score-summary", Static)
        assert str(summary.content) == "Q1 0/5 · Q2 0/5 · Total 0/10", summary.content
        rows = {text for text in _rendered_rows(listing).values() if text}
        assert rows == {
            f"1. Q1 — 0/5 pts  {NOT_ANSWERED_FEEDBACK}",
            f"2. Q2 — 0/5 pts  {NOT_ANSWERED_FEEDBACK}",
        }, rows

    app = _Harness()
    async with app.run_test(size=(120, 40)) as pilot:
        app.push_screen(ScoreReviewScreen(bare))
        await pilot.pause()
        summary = app.screen.query_one("#score-summary", Static)
        assert str(summary.content) == "", summary.content
        listing = app.screen.query_one("#criteria-list", Static)
        rows = {text for text in _rendered_rows(listing).values() if text}
        assert rows == {
            "1. q1_1_alpha  half right",
            "2. q2_1_gamma  wrong",
        }, rows


_QUESTION_RUBRIC = "".join(
    f'[[criterion]]\nname = "Q{n}.1 part"\ndesc = "d"\nrating = "ternary"\npts = 2\n\n'
    for n in range(1, 11)
)


def _write_question_fixture(tmp: Path) -> Path:
    """Ten single-criterion questions: Q1..Q10 rows, each 1/2 pts + feedback.

    A second student answers none of them (the blank sentinel on every
    criterion): those rows carry the score and an empty comment.
    """
    tree = tmp / "questions"
    graded = tree / "data" / "271218" / "3058432" / "graded"
    graded.mkdir(parents=True)
    (graded.parent / "config.toml").write_text(_BREAKDOWN_CONFIG, encoding="utf-8")
    rubric = tree / "data" / "rubrics" / "x.toml"
    rubric.parent.mkdir(parents=True)
    rubric.write_text(_QUESTION_RUBRIC, encoding="utf-8")
    payload = {
        f"q{n}_1_part": {"rating": "partial", "feedback": f"note {n}"}
        for n in range(1, 11)
    }
    (graded / "100001.json").write_text(json.dumps(payload), encoding="utf-8")
    (graded / "100002.json").write_text(
        json.dumps({
            f"q{n}_1_part": {"rating": "incorrect", "feedback": NOT_ANSWERED_FEEDBACK}
            for n in range(1, 11)
        }),
        encoding="utf-8",
    )
    return graded


def _question_labels(listing: Static) -> list[str]:
    """Rendered rows that are question blocks (``1. Q1 — 1/2  ...``)."""
    return [
        text
        for text in _rendered_rows(listing).values()
        if re.match(r"\d+\. Q\d+ — ", text)
    ]


def _check_question_rows(graded: Path) -> list[dict]:
    """Load time: one merged ``Q1``..``Q10`` block per student, no rating,
    the score in the row label, the feedback alone in ``comment``."""
    students = _load_students(graded)
    questions = students[0]["questions"]
    assert [q["criterion"] for q in questions] == [
        f"Q{i} — 1/2" for i in range(1, 11)
    ], questions
    assert all(q["rating"] == "" for q in questions), questions
    # body only: the score must not ride along in the copied text
    assert questions[0]["comment"] == "note 1 (-1 pts)", questions[0]
    # blank answers: nothing to paste, the label still carries the score
    blank = students[1]["questions"]
    assert [q["comment"] for q in blank] == [""] * 10, blank
    assert [q["criterion"] for q in blank] == [f"Q{i} — 0/2" for i in range(1, 11)], (
        blank
    )
    return questions


async def _check_question_mode(tmp: Path) -> None:
    """``v``: one row per rubric question with the merged paste-ready comment.

    Criterion mode must survive the round trip untouched, the rating filters
    must not apply to question rows, and ``3``/``0`` must copy Q3/Q10 exactly.
    """
    graded = _write_question_fixture(tmp)
    questions = _check_question_rows(graded)
    expected_labels = [f"{i}. Q{i} — 1/2  note {i} (-1 pts)" for i in range(1, 11)]

    app = _Harness()
    async with app.run_test(size=(120, 40)) as pilot:
        app.push_screen(ScoreReviewScreen(graded))
        await pilot.pause()
        review = app.screen
        listing = review.query_one("#criteria-list", Static)
        summary = review.query_one("#score-summary", Static)
        hint = review.query_one("#mode-hint", Static)

        # criterion mode today: rubric names, one row per criterion
        baseline_summary = str(summary.content)
        assert str(hint.content) == "v: by question · 3 copies Q3", hint.content
        assert _question_labels(listing) == [], _rendered_rows(listing)
        assert "1. Q1.1 part — 1/2 pts  note 1" in _rendered_rows(listing).values()

        await pilot.press("v")
        await pilot.pause()
        assert review.by_question is True
        rows = _rendered_rows(listing)
        assert _question_labels(listing) == expected_labels, rows
        # the whole question's merged comment, not one criterion's feedback
        assert "note 1" in "\n".join(rows.values()), rows
        assert all("Q1.1 part" not in text for text in rows.values()), rows
        # per-question totals stay visible; the hint names the active mode
        assert str(summary.content) == baseline_summary, summary.content
        assert str(hint.content).startswith("by question"), hint.content

        # one keystroke copies the whole question block: the body only, never
        # the row label's score
        await pilot.press("3")
        assert app.clipboard == questions[2]["comment"], app.clipboard
        assert app.clipboard == "note 3 (-1 pts)", app.clipboard
        # 0 is position 10
        await pilot.press("0")
        assert app.clipboard == questions[9]["comment"], app.clipboard
        assert app.clipboard == "note 10 (-1 pts)", app.clipboard

        # blank answers: label carries the score, comment empty (see helper)
        await _check_blank_question_rows(review, pilot, listing)

        # rating filters do not apply to question rows
        review.rating_on["partial"] = False
        review._sync_filters()
        review._render_review()
        await pilot.pause()
        assert _question_labels(listing) == expected_labels, _rendered_rows(listing)
        review.rating_on["partial"] = True
        review._sync_filters()
        review._render_review()
        await pilot.pause()

        # v again: criterion mode restored unchanged
        await pilot.press("v")
        await pilot.pause()
        assert review.by_question is False
        rows = _rendered_rows(listing)
        assert "1. Q1.1 part — 1/2 pts  note 1" in rows.values(), rows
        assert _question_labels(listing) == [], rows
        assert str(hint.content) == "v: by question · 3 copies Q3", hint.content
        await pilot.press("1")
        assert app.clipboard == "note 1", app.clipboard


async def _check_blank_question_rows(
    review: Screen, pilot: Pilot, listing: Static
) -> None:
    """Blank answers: the row label carries the score, the comment is empty and
    no placeholder text ("No answer submitted." / "Not answered.") shows."""
    review.index = 1
    review._render_review()
    await pilot.pause()
    rows = _rendered_rows(listing)
    assert _question_labels(listing) == [f"{i}. Q{i} — 0/2" for i in range(1, 11)], rows
    shown = "\n".join(rows.values())
    assert NOT_ANSWERED_FEEDBACK not in shown, rows
    assert "Not answered." not in shown, rows
    review.index = 0
    review._render_review()
    await pilot.pause()


def _check_find_raw_file(tmp: Path) -> None:
    """Folder members resolve by exact stem (body) or by base-uid match."""
    raw = tmp / "raw"
    (raw / "20").mkdir(parents=True)
    (raw / "20" / "20_0.ipynb").write_bytes(b"nb")
    (raw / "20" / "20_1.docx").write_bytes(b"doc")
    (raw / "30").mkdir(parents=True)
    (raw / "30" / "30_LATE_0.html").write_bytes(b"<p>late</p>")
    (raw / "30" / "30_0.ipynb").write_bytes(b"nb")
    hit = find_raw_file(tmp, "20")
    assert hit is not None
    assert hit.name == "20_0.ipynb"
    hit = find_raw_file(tmp, "30")
    assert hit is not None
    assert hit.name == "30_0.ipynb"
    # a suffixed student id resolves to the late body by exact stem
    hit = find_raw_file(tmp, "30_LATE_0")
    assert hit is not None
    assert hit.name == "30_LATE_0.html"


if __name__ == "__main__":
    asyncio.run(main())
