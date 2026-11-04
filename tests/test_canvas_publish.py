"""Tests for the Canvas publisher: scaling, payload shape, verification."""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path

import pytest
from src.shared.canvas_publish import (
    _row_mismatches,
    build_criteria,
    expected_rows,
    load_ratings,
    rating_labels,
    rubric_payload,
    submission_payload,
)
from src.shared.cli_options import TataCli, parse_cli_args
from src.shared.rubric import Criterion, RubricDefinition

RUBRIC = RubricDefinition(
    criterion=[
        Criterion(
            name="Neural network concept identified and understood",
            desc="SECRET DETAIL TEXT that must never reach Canvas",
            rating="ternary",
            grading="standard",
            pts=30,
        ),
        Criterion(
            name="Neural network application described",
            desc="SECRET DETAIL TEXT that must never reach Canvas",
            rating="ternary",
            grading="standard",
            pts=35,
        ),
        Criterion(
            name="Limitation identified",
            desc="SECRET DETAIL TEXT that must never reach Canvas",
            rating="ternary",
            grading="standard",
            pts=35,
        ),
    ]
)


@dataclass
class FakeSubmission:
    user_id: int = 1
    entered_score: float | None = 4.5
    rubric_assessment: dict | None = field(default=None)
    workflow_state: str = "graded"


def test_build_criteria_rescales_and_enumerates_ratings() -> None:
    criteria = build_criteria(RUBRIC, 10.0)

    assert [c.points for c in criteria] == [3.0, 3.5, 3.5]
    assert criteria[0].points_for("correct") == pytest.approx(3.0)
    assert criteria[0].points_for("partial") == pytest.approx(1.5)
    assert criteria[0].points_for("incorrect") == pytest.approx(0.0)
    # half up: 3.5 * 0.5 = 1.75 rounds up to 2.0, never a 0.25 step.
    assert criteria[1].points_for("partial") == pytest.approx(2.0)
    assert [label for _, label, _ in criteria[0].ratings] == [
        "Perfect",
        "Flawed",
        "Invalid",
    ]


def test_rating_labels_follow_assignment_type() -> None:
    assert rating_labels(["prompt/system.md", "prompt/lab.md"]) == (
        "Correct",
        "Partial",
        "Incorrect",
    )
    assert rating_labels("prompt/system.md") == ("Perfect", "Flawed", "Invalid")


def test_build_criteria_snaps_to_half_points_and_keeps_total() -> None:
    rubric = RubricDefinition(
        criterion=[
            Criterion(name="a", desc="", rating="ternary", grading="standard", pts=33),
            Criterion(name="b", desc="", rating="ternary", grading="standard", pts=33),
            Criterion(name="c", desc="", rating="ternary", grading="standard", pts=34),
        ]
    )
    criteria = build_criteria(rubric, 10.0)

    assert sum(c.points for c in criteria) == pytest.approx(10.0)
    assert all(abs(c.points * 2 - round(c.points * 2)) < 1e-9 for c in criteria)
    for criterion in criteria:
        for _, _, pts in criterion.ratings:
            assert abs(pts * 2 - round(pts * 2)) < 1e-9


def test_rubric_payload_carries_names_only() -> None:
    payload = dict(rubric_payload(build_criteria(RUBRIC, 10.0), 3062526, "9.12"))

    assert payload["rubric[criteria][1][points]"] == "3.5"
    assert payload["rubric[criteria][1][ratings][1][points]"] == "2"
    assert payload["rubric_association[use_for_grading]"] == "1"
    assert payload["rubric_association[association_id]"] == "3062526"
    # Criterion detail text and any long_description key must stay local.
    assert not any("long_description" in key for key in payload)
    assert "SECRET DETAIL" not in " ".join(payload.values())
    assert {
        payload[f"rubric[criteria][0][ratings][{j}][description]"] for j in range(3)
    } == {"Perfect", "Flawed", "Invalid"}


def test_load_ratings_and_expected_rows(tmp_path: Path) -> None:
    graded = tmp_path / "graded"
    graded.mkdir()
    body = {
        "neural_network_concept_identified_and_understood": {
            "rating": "correct",
            "feedback": None,
        },
        "neural_network_application_described": {
            "rating": "partial",
            "feedback": "Name a concrete application.",
        },
        "limitation_identified": {
            "rating": "incorrect",
            "feedback": "No limitation stated.",
        },
    }
    (graded / "101.json").write_text(json.dumps(body), encoding="utf-8")
    (graded / "202_LATE_0.json").write_text(json.dumps(body), encoding="utf-8")

    ratings = load_ratings(graded)
    rows = expected_rows(RUBRIC, build_criteria(RUBRIC, 10.0), ratings)

    assert sorted(ratings) == [101, 202]
    # 3.0 + half-up partial 2.0 + 0.0
    assert rows[101][0] == pytest.approx(5.0)
    assert rows[101][1] == {
        "Neural network concept identified and understood": 3.0,
        "Neural network application described": 2.0,
        "Limitation identified": 0.0,
    }
    assert rows[101][2]["Neural network application described"] == (
        "Name a concrete application."
    )


def test_submission_payload_carries_feedback() -> None:
    payload = submission_payload(
        4.0,
        {"Neural network concept identified and understood": 3.0},
        {"Neural network concept identified and understood": "  Be specific.  "},
        {"Neural network concept identified and understood": "987"},
    )

    assert payload == {
        "submission": {"posted_grade": "4"},
        "rubric_assessment": {"987": {"points": "3", "comments": "Be specific."}},
    }


def test_row_mismatches_flags_grade_criterion_and_comment_drift() -> None:
    ids = {"c1": "11", "c2": "22"}
    per = {"c1": 3.0, "c2": 2.0}
    feedback = {"c1": "", "c2": "Name a concrete application."}
    good = FakeSubmission(
        entered_score=5.0,
        rubric_assessment={
            "11": {"points": 3.0},
            "22": {"points": 2.0, "comments": "Name a concrete application."},
        },
    )

    assert _row_mismatches(good, 5.0, per, feedback, ids) == []

    drifted = FakeSubmission(
        entered_score=4.5,
        rubric_assessment={
            "11": {"points": 3.0},
            "22": {"points": 1.5, "comments": "wrong"},
        },
    )
    found = _row_mismatches(drifted, 5.0, per, feedback, ids)
    assert any("entered_score" in line for line in found)
    assert any("c2" in line and "points" in line for line in found)
    assert any("c2" in line and "comment" in line for line in found)


def test_cli_accepts_dry_run_and_verify_only_flags(tmp_path: Path) -> None:
    cfg = tmp_path / "config.toml"
    cfg.write_text(
        '[grading]\nrubric = "r.toml"\nsystem_prompt = "p.md"\nprovider = "ollama"\n',
        encoding="utf-8",
    )
    parsed = parse_cli_args(TataCli, argv=["publish", "-c", str(cfg), "--dry-run"])

    assert parsed.publish is not None
    assert parsed.publish.dry_run is True
    assert parsed.publish.verify_only is False

    with pytest.raises(SystemExit):  # mutually exclusive
        parse_cli_args(
            TataCli,
            argv=["publish", "-c", str(cfg), "--dry-run", "--verify-only"],
        )
