from __future__ import annotations

import json
import math
import re
import threading
from html import escape
from pathlib import Path
from typing import Any

from .assignment_config import (
    config_root,
    ensure_assignment_dirs,
    load_assignment_file,
    resolve_assignment_paths,
)
from .cli_options import ConfigFileCliOptions, parse_cli_args
from .hooks_runtime import HookRuntime
from .rubric import (
    RATING_ENUM_MAP,
    Criterion,
    Rating,
    RubricDefinition,
    get_rubric_definition,
    slugify_criterion_name,
)

# Sentinel exam mode writes for a blank answer (feedback == chain_of_thought).
# Sentinel contract: a question whose criteria ALL carry it renders as ONE row.
NOT_ANSWERED_FEEDBACK = "No answer submitted."

_QUESTION_PREFIX = re.compile(r"^Q(\d+)\.")


class ScoringCliOptions(ConfigFileCliOptions):
    pass


def calculate_criterion_score(  # ruff: ignore[too-many-return-statements, too-many-branches]
    criterion_pts: int | float,
    rating: str,
    grading_scheme: str | None,
    custom_scale: list[float] | None = None,
    rating_scale: str | None = None,
) -> float:
    """Calculate score for a single criterion based on rating and grading scheme.

    For the ``custom`` scheme, ``rating_scale`` (the criterion's ``rating``:
    binary/ternary/likert) selects the ``custom_scale`` entry by the rating's
    position in its scale (lowest -> highest). Without it the rating cannot be
    mapped and a ValueError is raised instead of guessing a score.
    """
    if grading_scheme == "custom":
        if custom_scale is None:
            msg = "Custom grading scheme requires custom_scale, but none provided"
            raise ValueError(msg)

        # Map rating to index in custom scale (lowest -> highest)
        scale_index = _custom_scale_index(rating, rating_scale)
        if scale_index < len(custom_scale):
            return custom_scale[scale_index]
        return custom_scale[-1]  # out of range (impossible with a validated rubric)

    # Standard grading schemes
    if grading_scheme in {"standard", None}:
        if rating.lower() == "completely correct":
            return float(criterion_pts)
        if rating.lower() == "correct":
            return float(criterion_pts)
        if rating.lower() == "partial":
            return float(criterion_pts) * 0.5
        if rating.lower() == "somewhat correct":
            return float(criterion_pts) * 0.75
        if rating.lower() == "neutral":
            return float(criterion_pts) * 0.25
        # incorrect, somewhat incorrect, completely incorrect
        return 0.0

    if grading_scheme == "strict":
        if rating.lower() == "correct":
            return float(criterion_pts)
        return 0.0

    if grading_scheme == "round up":
        standard_score = calculate_criterion_score(
            criterion_pts, rating, "standard", custom_scale
        )
        # Round up to the next whole number (0.5 -> 1 per the documented
        # example); the epsilon keeps float noise from lifting exact integers.
        return float(math.ceil(standard_score - 1e-9))

    if grading_scheme == "half up":
        standard_score = calculate_criterion_score(
            criterion_pts, rating, "standard", custom_scale
        )
        # Round up to the next half point (= ceil(pts) / 2 for a partial), so
        # fractional criteria keep half their value instead of a whole point.
        return math.ceil(standard_score * 2 - 1e-9) / 2

    msg = f"Unknown grading scheme: {grading_scheme}"
    raise ValueError(msg)


def _custom_scale_index(rating: str, rating_scale: str | None) -> int:
    """Index of ``rating`` within its scale, lowest correctness first.

    The rating enums are declared highest -> lowest while ``custom_scale`` is
    ordered lowest -> highest, so the enum position is mirrored. Unknown
    ratings raise: silently scoring them would fabricate a grade.
    """
    enum_cls = None
    if rating_scale is not None:
        try:
            enum_cls = RATING_ENUM_MAP[Rating(rating_scale)]
        except ValueError:
            enum_cls = None
    if enum_cls is not None:
        try:
            value = enum_cls(rating.lower())
        except ValueError:
            pass
        else:
            members = list(enum_cls)
            return len(members) - 1 - members.index(value)
    msg = f"Unknown rating {rating!r} for custom grading scale"
    raise ValueError(msg)


def _generate_criterion_feedback(
    criterion_name: str,
    criterion_pts: int | float,
    rating: str,
    feedback: str | None,
    score: float,
) -> str:
    """Generate markdown feedback for a single criterion."""
    feedback_text = feedback or "No additional feedback."
    return f"""### {criterion_name} ({score:.1f}/{criterion_pts} pts)
**Rating**: {rating.upper()}
**Feedback**: {feedback_text}
"""


def _generate_criterion_feedback_plain(
    criterion_name: str,
    criterion_pts: int | float,
    rating: str,
    feedback: str | None,
    score: float,
) -> str:
    """Generate plain-text feedback for a single criterion."""
    feedback_text = feedback or "No additional feedback."
    return "\n".join([
        f"- {criterion_name} ({score:.1f}/{criterion_pts} pts)",
        f"  - Rating: {rating.upper()}",
        f"  - Feedback: {feedback_text}",
    ])


def _generate_criterion_feedback_html(
    criterion_name: str,
    criterion_pts: int | float,
    rating: str,
    feedback: str | None,
    score: float,
) -> str:
    """Generate HTML feedback for a single criterion."""
    feedback_text = feedback or "No additional feedback."
    return (
        f'<section class="criterion">'
        f"<h3>{escape(criterion_name)} ({score:.1f}/{criterion_pts} pts)</h3>"
        f"<p><strong>Rating:</strong> {escape(rating.upper())}</p>"
        f"<p><strong>Feedback:</strong> {escape(feedback_text)}</p>"
        f"</section>"
    )


def _summary_suffix_for_style(output_style: str) -> str:
    if output_style == "html":
        return ".html"
    if output_style == "plain":
        return ".txt"
    return ".md"


def _summary_subdir_for_style(output_style: str) -> str:
    if output_style == "html":
        return "html"
    if output_style == "plain":
        return "txt"
    return "md"


def _blank_question_groups(
    rubric_def: RubricDefinition,
    grading_response: dict[str, Any],
) -> dict[int, list[Criterion]]:
    """Question number -> its criteria, for questions whose criteria ALL carry
    ``NOT_ANSWERED_FEEDBACK`` (blank answers exist only in exam mode).

    Detection uses safe ``.get``: a missing entry must not crash here — the
    scoring loop still raises its ValueError for it.
    """
    groups: dict[int, list[Criterion]] = {}
    for criterion in rubric_def.criterion:
        prefix = _QUESTION_PREFIX.match(criterion.name.strip())
        if prefix is not None:
            groups.setdefault(int(prefix.group(1)), []).append(criterion)
    return {
        number: criteria
        for number, criteria in groups.items()
        if all(
            str(
                grading_response.get(slugify_criterion_name(c.name), {}).get(
                    "feedback", ""
                )
            ).strip()
            == NOT_ANSWERED_FEEDBACK
            for c in criteria
        )
    }


def score_submission(  # ruff: ignore[too-many-branches, too-many-locals, too-many-statements]
    rubric_def_path: Path,
    grading_response: dict[str, Any],
    report_detail: str = "full",
    output_style: str = "markdown",
) -> tuple[float, str]:
    """Score a single submission and generate summary.

    Args:
        rubric_def_path: Path to the rubric TOML file
        grading_response: The grading response dict from LLM

    Returns:
        Tuple of (total_score, summary)
    """
    rubric_def = get_rubric_definition(rubric_def_path)

    # Display-only collapse: the arithmetic below still visits every criterion;
    # a fully blank question renders as ONE row instead of one per criterion.
    blank_questions = _blank_question_groups(rubric_def, grading_response)
    rendered_questions: set[int] = set()

    total_score = 0.0
    criterion_feedbacks = []

    for criterion in rubric_def.criterion:
        # Get the slugified field name
        field_name = slugify_criterion_name(criterion.name)

        if field_name not in grading_response:
            msg = f"Criterion '{criterion.name}' (field '{field_name}') not found in grading response"
            raise ValueError(msg)

        criterion_result = grading_response[field_name]
        rating = criterion_result["rating"]
        feedback = criterion_result["feedback"]

        # Calculate score
        score = calculate_criterion_score(
            criterion.pts,
            rating,
            criterion.grading,
            criterion.custom_scale,
            criterion.rating,
        )
        total_score += score

        is_full_mark = score >= float(criterion.pts)
        if report_detail == "slim" and is_full_mark:
            continue

        display_name = criterion.name
        display_pts = criterion.pts
        question = _QUESTION_PREFIX.match(criterion.name.strip())
        if question is not None and int(question.group(1)) in blank_questions:
            number = int(question.group(1))
            if number in rendered_questions:
                continue
            rendered_questions.add(number)
            display_name = f"Q{number}"
            display_pts = sum(c.pts for c in blank_questions[number])
            feedback = NOT_ANSWERED_FEEDBACK
            score = 0.0

        if output_style == "plain":
            criterion_feedbacks.append(
                _generate_criterion_feedback_plain(
                    display_name,
                    display_pts,
                    rating,
                    feedback,
                    score,
                )
            )
        elif output_style == "html":
            criterion_feedbacks.append(
                _generate_criterion_feedback_html(
                    display_name,
                    display_pts,
                    rating,
                    feedback,
                    score,
                )
            )
        else:
            criterion_feedbacks.append(
                _generate_criterion_feedback(
                    display_name,
                    display_pts,
                    rating,
                    feedback,
                    score,
                )
            )

    max_score = sum(c.pts for c in rubric_def.criterion)
    submission_name = Path(grading_response.get("_filename", "submission")).stem

    if output_style == "plain":
        summary_lines = [f"Grading Summary: {submission_name}"]
        if report_detail == "slim" and not criterion_feedbacks:
            summary_lines.append("- All criteria received full marks.")
        else:
            summary_lines.extend(criterion_feedbacks)
        summary_lines.append(f"Total Score: {total_score:.1f}/{max_score:.1f}")
    elif output_style == "html":
        summary_lines = [
            "<!doctype html>",
            '<html lang="en">',
            "<head>",
            '<meta charset="utf-8">',
            "<title>Grading Summary</title>",
            "<style>body{font-family:Arial,sans-serif;max-width:900px;margin:2rem auto;padding:0 1rem;line-height:1.5}h1,h2,h3{margin:0.6rem 0}section.criterion{border:1px solid #ddd;border-radius:8px;padding:0.8rem 1rem;margin:0.8rem 0}footer{margin-top:1.5rem;font-weight:700}</style>",
            "</head>",
            "<body>",
            f"<h1>Grading Summary: {escape(submission_name)}</h1>",
        ]
        if report_detail == "slim" and not criterion_feedbacks:
            summary_lines.append("<p>All criteria received full marks.</p>")
        else:
            summary_lines.extend(criterion_feedbacks)
        summary_lines.append(
            f"<footer>Total Score: {total_score:.1f}/{max_score:.1f}</footer>"
        )
        summary_lines.append("</body>")
        summary_lines.append("</html>")
    else:
        summary_lines = [f"## Grading Summary: {submission_name}\n"]
        if report_detail == "slim" and not criterion_feedbacks:
            summary_lines.append("- All criteria received full marks.")
        else:
            summary_lines.extend(criterion_feedbacks)
        summary_lines.append(f"### Total Score: {total_score:.1f}/{max_score:.1f}")

    return total_score, "\n".join(summary_lines)


def score_assignment(  # ruff: ignore[too-many-locals]
    assignment_config_path: Path,
    *,
    cancel_event: threading.Event | None = None,
) -> dict | None:
    """Score all graded submissions for an assignment.

    ``cancel_event`` (TUI jobs): checked at each file boundary — on a set
    event the loop stops before the next submission; finished summaries
    are already written.
    """
    cfg = load_assignment_file(assignment_config_path)
    grading = cfg.grading
    scoring = cfg.scoring
    hook_runtime = HookRuntime.from_config(
        cfg,
        assignment_config_path=assignment_config_path,
    )
    paths = resolve_assignment_paths(cfg, assignment_config_path.parent)
    ensure_assignment_dirs(paths)

    # Determine paths
    graded_dir = paths.graded_dir
    scored_base_dir = (assignment_config_path.parent / "scored").resolve()
    scored_style_dir = scored_base_dir / _summary_subdir_for_style(scoring.output_style)
    scored_style_dir.mkdir(parents=True, exist_ok=True)
    rubric_file = (config_root(assignment_config_path) / grading.rubric).resolve()

    if not rubric_file.exists():
        msg = (
            f"Rubric file not found: {rubric_file}\n"
            "Set [grading.rubric] to an existing TOML file, e.g. rubrics/example_rubric.toml."
        )
        raise FileNotFoundError(msg)

    # Process each graded JSON file
    graded_files = sorted(graded_dir.glob("*.json"))
    if not graded_files:
        print(
            f"No graded files found in: {graded_dir}\n"
            "Run grade stage first so graded/*.json is generated."
        )
        return {
            "stage": "score",
            "success": 0,
            "errors": 0,
            "total": 0,
            "success_rate": 0,
        }

    if hook_runtime is not None:
        hook_runtime.run(
            "before_score",
            {
                "assignment_config": str(assignment_config_path),
                "graded_dir": str(graded_dir),
                "graded_count": len(graded_files),
            },
        )

    scored_count = 0
    error_count = 0

    for graded_file in graded_files:
        if cancel_event is not None and cancel_event.is_set():
            print("[cancelled] score stopped — remaining submissions skipped")
            break
        try:  # ruff: ignore[too-many-statements-in-try-clause]
            # Load grading response
            grading_data = json.loads(graded_file.read_text(encoding="utf-8"))

            # Add filename to response for summary
            grading_data["_filename"] = graded_file.name

            # Score the submission
            total_score, summary = score_submission(
                rubric_file,
                grading_data,
                report_detail=scoring.report_detail,
                output_style=scoring.output_style,
            )

            summary_file = scored_style_dir / (
                graded_file.stem + _summary_suffix_for_style(scoring.output_style)
            )
            summary_file.write_text(summary, encoding="utf-8")

            print(
                f"[scored] {graded_file.name} -> {summary_file.name} (Score: {total_score:.1f})"
            )
            scored_count += 1

        except Exception as exc:
            print(f"[error] Failed to score {graded_file.name}: {exc}")
            error_count += 1

    if hook_runtime is not None:
        hook_runtime.run(
            "after_score",
            {
                "assignment_config": str(assignment_config_path),
                "graded_dir": str(graded_dir),
                "scored_count": scored_count,
                "error_count": error_count,
                "cancelled": cancel_event is not None and cancel_event.is_set(),
            },
        )

    total = scored_count + error_count
    success_rate = (scored_count / total * 100) if total > 0 else 0
    return {
        "stage": "score",
        "success": scored_count,
        "errors": error_count,
        "total": total,
        "success_rate": success_rate,
    }


# Backward compatibility for older imports.
_calculate_criterion_score = calculate_criterion_score


def main() -> None:
    args = parse_cli_args(ScoringCliOptions)

    score_assignment(args.config)


if __name__ == "__main__":
    main()
