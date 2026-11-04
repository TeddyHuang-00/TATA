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
    assert criteria[1].points_for("partial") == pytest.approx(1.75)
    assert [label for _, label, _ in criteria[0].ratings] == [
        "Full credit",
        "Partial credit",
        "No credit",
    ]


def test_rubric_payload_carries_names_only() -> None:
    payload = dict(rubric_payload(build_criteria(RUBRIC, 10.0), 3062526, "9.12"))

    assert payload["rubric[criteria][1][points]"] == "3.5"
    assert payload["rubric[criteria][1][ratings][1][points]"] == "1.75"
    assert payload["rubric_association[use_for_grading]"] == "1"
    assert payload["rubric_association[association_id]"] == "3062526"
    # Criterion detail text and any long_description key must stay local.
    assert not any("long_description" in key for key in payload)
    assert "SECRET DETAIL" not in " ".join(payload.values())
    assert {
        payload[f"rubric[criteria][0][ratings][{j}][description]"] for j in range(3)
    } == {"Full credit", "Partial credit", "No credit"}


def test_load_ratings_and_expected_rows(tmp_path: Path) -> None:
    graded = tmp_path / "graded"
    graded.mkdir()
    body = {
        "neural_network_concept_identified_and_understood": {"rating": "correct"},
        "neural_network_application_described": {"rating": "partial"},
        "limitation_identified": {"rating": "incorrect"},
    }
    (graded / "101.json").write_text(json.dumps(body), encoding="utf-8")
    (graded / "202_LATE_0.json").write_text(json.dumps(body), encoding="utf-8")

    ratings = load_ratings(graded)
    rows = expected_rows(RUBRIC, build_criteria(RUBRIC, 10.0), ratings)

    assert sorted(ratings) == [101, 202]
    assert rows[101][0] == pytest.approx(4.75)
    assert rows[101][1] == {
        "Neural network concept identified and understood": 3.0,
        "Neural network application described": 1.75,
        "Limitation identified": 0.0,
    }


def test_submission_payload_uses_server_criterion_ids() -> None:
    payload = submission_payload(
        4.75,
        {"Neural network concept identified and understood": 3.0},
        {"Neural network concept identified and understood": 987},
    )

    assert payload == {
        "submission": {"posted_grade": "4.75"},
        "rubric_assessment": {"987": {"points": "3"}},
    }


def test_row_mismatches_flags_grade_and_criterion_drift() -> None:
    ids = {"c1": 11, "c2": 22}
    per = {"c1": 3.0, "c2": 1.75}
    good = FakeSubmission(
        entered_score=4.75,
        rubric_assessment={"11": {"points": 3.0}, "22": {"points": 1.75}},
    )

    assert _row_mismatches(good, 4.75, per, ids) == []

    drifted = FakeSubmission(
        entered_score=4.5,
        rubric_assessment={"11": {"points": 3.0}, "22": {"points": 1.5}},
    )
    found = _row_mismatches(drifted, 4.75, per, ids)
    assert any("entered_score" in line for line in found)
    assert any("c2" in line for line in found)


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
