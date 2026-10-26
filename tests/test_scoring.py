"""Regression tests for criterion score calculation.

See plans/2026-09-14-code-audit.md: the custom scheme's label map was looked
up with the grading scheme ("custom") as key, so it always missed and likert
ratings fell through to a fallback that returned the scale maximum.
"""

from __future__ import annotations

from pathlib import Path

import pytest
from src.shared.rubric import Criterion, Grading, Rating
from src.shared.scoring import (
    NOT_ANSWERED_FEEDBACK,
    calculate_criterion_score,
    score_submission,
)

BLANK_RUBRIC = (
    '[[criterion]]\nname = "Q1.1 first"\ndesc = "d"\nrating = "ternary"\npts = 10\n\n'
    '[[criterion]]\nname = "Q1.2 second"\ndesc = "d"\nrating = "binary"\npts = 10\n\n'
    '[[criterion]]\nname = "Q2.1 third"\ndesc = "d"\nrating = "ternary"\npts = 15\n\n'
    '[[criterion]]\nname = "Q2.2 fourth"\ndesc = "d"\nrating = "binary"\npts = 5\n'
)


class TestCustomScaleMapping:
    def test_likert_ratings_map_in_order(self) -> None:
        scale = [0.0, 2.0, 4.0, 6.0, 8.0]
        expected = {
            "completely incorrect": 0.0,
            "somewhat incorrect": 2.0,
            "neutral": 4.0,
            "somewhat correct": 6.0,
            "completely correct": 8.0,
        }
        for rating, want in expected.items():
            assert (
                calculate_criterion_score(8, rating, "custom", scale, "likert") == want
            ), rating

    def test_ternary_ratings_map_in_order(self) -> None:
        scale = [0.0, 3.0, 6.0]
        assert calculate_criterion_score(
            6, "incorrect", "custom", scale, "ternary"
        ) == pytest.approx(0.0)
        assert calculate_criterion_score(
            6, "partial", "custom", scale, "ternary"
        ) == pytest.approx(3.0)
        assert calculate_criterion_score(
            6, "correct", "custom", scale, "ternary"
        ) == pytest.approx(6.0)

    def test_binary_penalty_criterion(self) -> None:
        # Shape of the bundled penalty rubric: pts = 0, scale [-2, 0].
        assert calculate_criterion_score(
            0, "correct", "custom", [-2.0, 0.0], "binary"
        ) == pytest.approx(0.0)
        assert calculate_criterion_score(
            0, "incorrect", "custom", [-2.0, 0.0], "binary"
        ) == pytest.approx(-2.0)

    def test_rating_lookup_is_case_insensitive(self) -> None:
        assert calculate_criterion_score(
            8, "NEUTRAL", "custom", [0.0, 2.0, 4.0, 6.0, 8.0], "likert"
        ) == pytest.approx(4.0)

    def test_unknown_rating_raises(self) -> None:
        with pytest.raises(ValueError, match="Unknown rating"):
            calculate_criterion_score(8, "maybe", "custom", [0.0, 1.0, 2.0], "ternary")

    def test_custom_without_rating_scale_raises(self) -> None:
        # Without the criterion's rating scale the rating cannot be mapped:
        # fail loudly instead of fabricating a score.
        with pytest.raises(ValueError, match="Unknown rating"):
            calculate_criterion_score(8, "neutral", "custom", [0.0, 1.0, 2.0, 3.0, 4.0])


class TestRoundUp:
    def test_partial_rounds_up(self) -> None:
        # Documented example: ternary partial = 0.5 of pts, rounded up to 1.
        assert calculate_criterion_score(1, "partial", "round up") == pytest.approx(1.0)

    def test_exact_integer_not_lifted(self) -> None:
        assert calculate_criterion_score(4, "correct", "round up") == pytest.approx(4.0)

    def test_zero_stays_zero(self) -> None:
        assert calculate_criterion_score(2, "incorrect", "round up") == pytest.approx(
            0.0
        )


class TestHalfUp:
    """Instructor rule: partial earns ceil(pts) / 2 — the next half point up."""

    @pytest.mark.parametrize(
        ("pts", "want"),
        [(0.5, 0.5), (1, 0.5), (1.5, 1.0), (2, 1.0), (2.5, 1.5), (3, 1.5)],
    )
    def test_partial_rounds_up_to_next_half(self, pts: float, want: float) -> None:
        assert calculate_criterion_score(pts, "partial", "half up") == pytest.approx(
            want
        )

    @pytest.mark.parametrize("pts", [0.5, 1, 1.5, 2, 2.5, 3])
    def test_correct_earns_full_pts(self, pts: float) -> None:
        assert calculate_criterion_score(pts, "correct", "half up") == pytest.approx(
            pts
        )

    @pytest.mark.parametrize("pts", [0.5, 1, 1.5, 2, 2.5, 3])
    def test_incorrect_earns_zero(self, pts: float) -> None:
        assert calculate_criterion_score(pts, "incorrect", "half up") == pytest.approx(
            0.0
        )

    def test_standard_ternary_partial_still_half(self) -> None:
        assert calculate_criterion_score(1, "partial", "standard") == pytest.approx(0.5)


class TestStandardSchemes:
    def test_likert_standard_fractions(self) -> None:
        assert calculate_criterion_score(
            8, "completely correct", "standard"
        ) == pytest.approx(8.0)
        assert calculate_criterion_score(
            8, "somewhat correct", "standard"
        ) == pytest.approx(6.0)
        assert calculate_criterion_score(8, "neutral", "standard") == pytest.approx(2.0)
        assert calculate_criterion_score(
            8, "somewhat incorrect", "standard"
        ) == pytest.approx(0.0)
        assert calculate_criterion_score(
            8, "completely incorrect", "standard"
        ) == pytest.approx(0.0)

    def test_none_scheme_is_standard(self) -> None:
        assert calculate_criterion_score(4, "partial", None) == pytest.approx(2.0)


class TestCriterionValidation:
    def test_negative_pts_rejected(self) -> None:
        with pytest.raises(ValueError, match="greater than or equal to 0"):
            Criterion(name="X", desc="d", rating=Rating.TERNARY, pts=-1)

    def test_custom_scale_above_pts_rejected(self) -> None:
        with pytest.raises(ValueError, match="must not exceed pts"):
            Criterion(
                name="X",
                desc="d",
                rating=Rating.TERNARY,
                grading=Grading.CUSTOM,
                custom_scale=[0.0, 3.0, 6.0],
                pts=5,
            )

    def test_penalty_scale_below_zero_allowed(self) -> None:
        c = Criterion(
            name="Penalty",
            desc="d",
            rating=Rating.BINARY,
            grading=Grading.CUSTOM,
            custom_scale=[-2.0, 0.0],
            pts=0,
        )
        assert c.pts == 0

    def test_grading_defaults_to_none(self) -> None:
        c = Criterion(name="X", desc="d", rating=Rating.BINARY, pts=1)
        assert c.grading is None


def _response(q2_feedback: tuple[str, str]) -> dict[str, dict[str, str]]:
    """Q1 normal (10 pts), Q2 all ``incorrect`` (0 pts) with given feedback."""
    return {
        "q1_1_first": {"rating": "correct", "feedback": "ok"},
        "q1_2_second": {"rating": "incorrect", "feedback": "no"},
        "q2_1_third": {"rating": "incorrect", "feedback": q2_feedback[0]},
        "q2_2_fourth": {"rating": "incorrect", "feedback": q2_feedback[1]},
    }


class TestBlankQuestionCollapse:
    """A fully blank question renders one row; the score arithmetic is
    unchanged (display-only collapse)."""

    def test_fully_blank_question_renders_one_row(self, tmp_path: Path) -> None:
        rubric = tmp_path / "rubric.toml"
        rubric.write_text(BLANK_RUBRIC, encoding="utf-8")
        total, summary = score_submission(
            rubric, _response((NOT_ANSWERED_FEEDBACK, NOT_ANSWERED_FEEDBACK))
        )
        assert total == pytest.approx(10.0)
        assert "### Q1.1 first (10.0/10 pts)" in summary
        assert "### Q1.2 second (0.0/10 pts)" in summary
        assert "### Q2 (0.0/20 pts)" in summary
        assert "Q2.1" not in summary
        assert "Q2.2" not in summary
        assert "### Total Score: 10.0/40.0" in summary

    def test_partial_sentinel_does_not_collapse(self, tmp_path: Path) -> None:
        rubric = tmp_path / "rubric.toml"
        rubric.write_text(BLANK_RUBRIC, encoding="utf-8")
        total, summary = score_submission(
            rubric, _response((NOT_ANSWERED_FEEDBACK, "marked wrong"))
        )
        assert total == pytest.approx(10.0)
        assert "### Q2.1 third (0.0/15 pts)" in summary
        assert "### Q2.2 fourth (0.0/5 pts)" in summary
        assert "### Q2 (" not in summary
        # non-blank control: same total, so the collapse is display-only
        control_total, control = score_submission(rubric, _response(("wrong", "wrong")))
        assert control_total == pytest.approx(total)
        assert "### Q2.1 third (0.0/15 pts)" in control
