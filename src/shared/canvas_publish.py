"""Publish local TATA scores to Canvas as grades + rubric assessments.

Local rubric points (0-100) are rescaled to the assignment's ``points_possible``.
The Canvas rubric carries criterion NAMES only (no criterion detail text, no
long_description) and generic rating labels, so nothing about the prompt,
reference answer, or grading rationale leaks to students.

One rubric per assignment: the manifest at ``<assignment>/canvas/publish.json``
remembers its id, and an assignment that already carries an unknown rubric is
an error rather than a second rubric.
"""

from __future__ import annotations

import json
import math
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from canvasapi.assignment import Assignment
from canvasapi.course import Course
from canvasapi.submission import Submission

from .assignment_config import (
    config_root,
    load_assignment_file,
    resolve_assignment_paths,
)
from .canvas_fetch import load_env, make_canvas_client
from .rubric import (
    RATING_ENUM_MAP,
    RubricDefinition,
    get_rubric_definition,
    slugify_criterion_name,
)
from .scoring import calculate_criterion_score

EPS = 1e-6
TRUNCATED_NAME_MIN = 20
# "261875_LATE_0.json" -> 261875 (same suffix rule as the fetch prune).
_LATE_SUFFIX = re.compile(r"_(?:LATE_)?\d+$")
_BINARY_RATINGS = 2


@dataclass(frozen=True)
class CanvasCriterion:
    """One rubric criterion as it will exist on Canvas."""

    name: str
    points: float
    # (local rating value, generic label, canvas points), best rating first
    ratings: tuple[tuple[str, str, float], ...]

    def points_for(self, rating: str) -> float:
        for value, _, pts in self.ratings:
            if value == rating.strip().lower():
                return pts
        msg = f"Rating {rating!r} is not on the scale for criterion {self.name!r}"
        raise ValueError(msg)


def _num(value: float) -> str:
    """Compact fixed-precision number for form payloads (3.0 -> '3')."""
    return f"{round(value, 2):g}"


def _labels(count: int, labels: tuple[str, str, str]) -> list[str]:
    """Rating labels, best first. Course convention, no answer leak.

    Coding assignments use Correct / Partial / Incorrect; short essays use
    Perfect / Flawed / Invalid (the labels every pre-existing Canvas rubric in
    this course uses). A 5-point likert repeats the middle label.

    ponytail: 5-level wording repeats "Partial"/"Flawed"; add per-level wording
    only if a likert rubric actually gets published.
    """
    top, middle, bottom = labels
    if count == _BINARY_RATINGS:
        return [top, bottom]
    return [top, *[middle] * max(count - 2, 0), bottom]


def _snap_half(points: list[float], total: float) -> list[float]:
    """Round criterion points to the 0.5 grid, keeping the sum at ``total``."""
    snapped = [math.floor(p * 2 + 0.5) / 2 for p in points]
    diff = round(total - sum(snapped), 2)
    if diff:
        largest = max(range(len(snapped)), key=snapped.__getitem__)
        snapped[largest] = round(snapped[largest] + diff, 2)
    return snapped


def rating_labels(system_prompt: str | list[str]) -> tuple[str, str, str]:
    """Pick the rating vocabulary used by this course for the assignment type."""
    paths = [system_prompt] if isinstance(system_prompt, str) else system_prompt
    coding = any(Path(path).stem == "lab" for path in paths)
    return (
        ("Correct", "Partial", "Incorrect")
        if coding
        else ("Perfect", "Flawed", "Invalid")
    )


def build_criteria(
    rubric: RubricDefinition,
    points_possible: float,
    labels: tuple[str, str, str] = ("Perfect", "Flawed", "Invalid"),
) -> list[CanvasCriterion]:
    """Rescale each criterion to Canvas points and enumerate its rating points.

    Every non-custom criterion is scored with ``half up`` so no rating step is
    smaller than 0.5, and criterion points are snapped to the same grid.
    """
    local_total = sum(c.pts for c in rubric.criterion)
    if local_total <= 0:
        msg = "Rubric criteria sum to zero points; cannot rescale to Canvas."
        raise ValueError(msg)
    scale = points_possible / local_total
    points = _snap_half(
        [criterion.pts * scale for criterion in rubric.criterion], points_possible
    )
    out = []
    for criterion, pts in zip(rubric.criterion, points, strict=True):
        enum_cls = RATING_ENUM_MAP[criterion.rating]
        custom = (
            [round(v * scale, 2) for v in criterion.custom_scale]
            if criterion.custom_scale
            else None
        )
        scheme = criterion.grading if criterion.grading == "custom" else "half up"
        ratings = tuple(
            (
                member.value,
                label,
                round(
                    calculate_criterion_score(
                        pts, member.value, scheme, custom, criterion.rating
                    ),
                    2,
                ),
            )
            for member, label in zip(
                enum_cls, _labels(len(enum_cls), labels), strict=True
            )
        )
        out.append(CanvasCriterion(criterion.name, pts, ratings))
    return out


def rubric_payload(
    criteria: list[CanvasCriterion], assignment_id: int, title: str
) -> list[tuple[str, str]]:
    """Flattened form fields for POST /courses/:id/rubrics.

    canvasapi's ``combine_kwargs`` cannot express a per-criterion ratings list
    (it flattens every ``[]`` into one shared array), so the exact indexed
    ``rubric[criteria][i][ratings][j][*]`` keys are built here and sent as
    ``_kwargs``. ``use_for_grading`` must be the STRING "1": Canvas compares
    params to 1 and Python's True serialises as "true", which silently creates
    a non-grading rubric.
    """
    payload = [
        ("rubric[title]", title),
        ("rubric[free_form_criterion_comments]", "false"),
    ]
    for i, criterion in enumerate(criteria):
        prefix = f"rubric[criteria][{i}]"
        payload += [
            (f"{prefix}[description]", criterion.name),
            (f"{prefix}[points]", _num(criterion.points)),
        ]
        for j, (_, label, pts) in enumerate(criterion.ratings):
            rating_prefix = f"{prefix}[ratings][{j}]"
            payload += [
                (f"{rating_prefix}[description]", label),
                (f"{rating_prefix}[points]", _num(pts)),
            ]
    payload += [
        ("rubric_association[association_id]", str(assignment_id)),
        ("rubric_association[association_type]", "Assignment"),
        ("rubric_association[use_for_grading]", "1"),
        ("rubric_association[purpose]", "grading"),
    ]
    return payload


def submission_payload(
    score: float,
    per_criterion: dict[str, float],
    feedback_by_name: dict[str, str],
    ids_by_name: dict[str, str],
) -> dict[str, Any]:
    """PUT body for one submission: posted grade, per-criterion points, comments."""
    assessment: dict[str, dict[str, str]] = {}
    for name, pts in per_criterion.items():
        entry = {"points": _num(pts)}
        text = (feedback_by_name.get(name) or "").strip()
        if text:
            entry["comments"] = text
        assessment[str(ids_by_name[name])] = entry
    return {
        "submission": {"posted_grade": _num(score)},
        "rubric_assessment": assessment,
    }


def load_ratings(graded_dir: Path) -> dict[int, dict[str, dict[str, str | None]]]:
    """uid -> {slugified criterion field: {rating, feedback}} from graded/*.json."""
    ratings: dict[int, dict[str, dict[str, str | None]]] = {}
    for path in sorted(graded_dir.glob("*.json")):
        uid = int(_LATE_SUFFIX.sub("", path.stem))
        data = json.loads(path.read_text(encoding="utf-8"))
        ratings[uid] = {
            key: value
            for key, value in data.items()
            if isinstance(value, dict) and "rating" in value
        }
    return ratings


def expected_rows(
    rubric: RubricDefinition,
    criteria: list[CanvasCriterion],
    ratings_by_uid: dict[int, dict[str, dict[str, str | None]]],
) -> dict[int, tuple[float, dict[str, float], dict[str, str]]]:
    """uid -> (total canvas score, {criterion name: canvas points}, feedback)."""
    fields = [slugify_criterion_name(c.name) for c in rubric.criterion]
    rows: dict[int, tuple[float, dict[str, float], dict[str, str]]] = {}
    for uid, ratings in ratings_by_uid.items():
        per: dict[str, float] = {}
        feedback: dict[str, str] = {}
        for criterion, field in zip(criteria, fields, strict=True):
            entry = ratings.get(field)
            if entry is None:
                msg = f"uid {uid}: missing local rating for {criterion.name!r}"
                raise ValueError(msg)
            per[criterion.name] = criterion.points_for(str(entry["rating"]))
            feedback[criterion.name] = entry.get("feedback") or ""
        rows[uid] = (round(sum(per.values()), 2), per, feedback)
    return rows


def manifest_path(config_path: Path) -> Path:
    return config_path.resolve().parent / "canvas" / "publish.json"


def _rubric_request(
    course: Course,
    method: str,
    endpoint: str,
    payload: list[tuple[str, str]] | None = None,
) -> dict:
    # Course._requester is the raw handle canvasapi exposes; create_rubric's
    # kwargs flattening cannot express a per-criterion ratings list.
    response = course._requester.request(method, endpoint, _kwargs=list(payload or []))
    body = response.json()
    # POST and GET /rubrics wrap the rubric; accept a bare rubric too.
    return body.get("rubric", body)


def _read_rubric(course: Course, rubric_id: int) -> dict:
    return _rubric_request(course, "GET", f"courses/{course.id}/rubrics/{rubric_id}")


def _criterion_ids(
    rubric_json: dict, criteria: list[CanvasCriterion]
) -> dict[str, str]:
    """Map criterion name -> server id, validating the rubric we will post to.

    Canvas returns the criteria under ``data`` with string ids (``_4367``);
    those same ids key ``rubric_assessment`` on a submission.
    """
    rows = rubric_json.get("data") or rubric_json.get("criteria") or []
    by_name = {c.get("description"): c for c in rows}
    ids: dict[str, str] = {}
    for criterion in criteria:
        match = by_name.get(criterion.name)
        if match is None:
            # Canvas truncates long criterion names (30 chars at creation).
            # Accept a unique prefix so locally full names still map.
            candidates = [
                row
                for name, row in by_name.items()
                if name
                and criterion.name.startswith(name)
                and len(name) >= TRUNCATED_NAME_MIN
            ]
            if len(candidates) == 1:
                match = candidates[0]
        if match is None:
            msg = (
                f"Rubric {rubric_json.get('id')} has no criterion "
                f"{criterion.name!r}; refusing to post mismatched assessments."
            )
            raise ValueError(msg)
        if abs(float(match.get("points", 0)) - criterion.points) > EPS:
            msg = (
                f"Rubric criterion {criterion.name!r} is {match.get('points')} pts "
                f"on Canvas but {criterion.points} pts locally; refusing to post."
            )
            raise ValueError(msg)
        ids[criterion.name] = str(match["id"])
    return ids


def _row_mismatches(
    submission: Submission,
    score: float,
    per_criterion: dict[str, float],
    feedback: dict[str, str],
    ids_by_name: dict[str, str],
) -> list[str]:
    """Differences between one Canvas submission row and its expected grade."""
    uid = submission.user_id
    found: list[str] = []
    if submission.workflow_state != "graded":
        found.append(f"uid {uid}: workflow_state={submission.workflow_state}")
    entered = submission.entered_score
    if entered is None or abs(float(entered) - score) > EPS:
        found.append(f"uid {uid}: entered_score={entered} expected={score:g}")
    assessment = getattr(submission, "rubric_assessment", None) or {}
    for name, pts in per_criterion.items():
        entry = assessment.get(str(ids_by_name[name])) or {}
        got = entry.get("points")
        if got is None or abs(float(got) - pts) > EPS:
            found.append(f"uid {uid}: {name} points={got} expected={pts:g}")
        want_comment = (feedback.get(name) or "").strip()
        got_comment = (entry.get("comments") or "").strip()
        if want_comment != got_comment:
            found.append(
                f"uid {uid}: {name} comment differs "
                f"(canvas={got_comment[:60]!r}, expected={want_comment[:60]!r})"
            )
    return found


def _distribution(
    rows: dict[int, tuple[float, dict[str, float], dict[str, str]]],
) -> str:
    counts: dict[float, int] = {}
    for score, *_ in rows.values():
        counts[score] = counts.get(score, 0) + 1
    return ", ".join(
        f"{score:g}: {count}" for score, count in sorted(counts.items(), reverse=True)
    )


def _print_rubric_payload(payload: list[tuple[str, str]]) -> None:
    print(f"[publish] RUBRIC PAYLOAD ({len(payload)} fields)")
    for key, value in payload:
        print(f"  {key} = {value}")


def publish_assignment(  # ruff: ignore[too-many-locals, too-many-branches, too-many-statements]
    config_path: Path,
    *,
    dry_run: bool = False,
    verify_only: bool = False,
    missing_only: bool = False,
) -> dict:
    """Publish (or dry-run, or re-verify) one assignment's grades."""
    cfg = load_assignment_file(config_path)
    course_id = cfg.fetch.course_id if cfg.fetch else None
    if course_id is None:
        msg = f"No [fetch].course_id in config (or its course config): {config_path}"
        raise ValueError(msg)
    try:
        assignment_id = int(config_path.resolve().parent.name)
    except ValueError:
        msg = (
            "Assignment id must be the config's directory name "
            f"(data/<course>/<id>/config.toml): {config_path}"
        )
        raise ValueError(msg) from None

    base_url, token = load_env()
    canvas = make_canvas_client(base_url, token)
    course = canvas.get_course(course_id)
    assignment = course.get_assignment(assignment_id)

    rubric = get_rubric_definition(
        (config_root(config_path) / cfg.grading.rubric).resolve()
    )
    criteria = build_criteria(
        rubric,
        float(assignment.points_possible),
        rating_labels(cfg.grading.system_prompt),
    )
    graded_dir = resolve_assignment_paths(cfg, config_path.parent).graded_dir
    expected = expected_rows(rubric, criteria, load_ratings(graded_dir))
    distribution = _distribution(expected)

    submissions = {
        s.user_id: s
        for s in assignment.get_submissions(include=["user", "rubric_assessment"])
    }
    penalized = sorted(
        uid
        for uid, s in submissions.items()
        if float(getattr(s, "points_deducted", None) or 0) > 0
    )
    if penalized:
        # Canvas applies its late policy at grade time; a re-post keeps the
        # student's existing deduction. Warn instead of blocking so a regrade
        # can be published before the manual penalty cleanup is done.
        print(
            f"[publish] warning: {len(penalized)} submission(s) already carry a "
            f"late deduction (points_deducted > 0): {penalized}"
        )

    skipped = {
        str(uid): "no Canvas submission"
        for uid, s in submissions.items()
        if uid in expected and getattr(s, "submitted_at", None) is None
    }
    skipped.update({
        str(uid): "no Canvas submission row"
        for uid in expected
        if uid not in submissions
    })
    # A student who never submitted must stay ungraded: Canvas's missing policy
    # then awards the 0. Posting a 0 ourselves would mark the submission graded
    # and bypass that policy.
    non_submitters = sorted(
        uid
        for uid, s in submissions.items()
        if getattr(s, "submitted_at", None) is None
    )
    if non_submitters:
        print(
            f"[publish] {len(non_submitters)} non-submitter(s) left ungraded for the "
            f"Canvas missing policy: {non_submitters}"
        )
        if not (dry_run or verify_only):
            for uid in non_submitters:
                submission = submissions[uid]
                if getattr(submission, "excused", False):
                    print(f"[publish] uid {uid}: excused, left as is")
                    continue
                # The SpeedGrader status dropdown is late_policy_status:
                # missing = 未交, late = 迟交, none = 无, excused = 已免除.
                # "missing" is what makes Canvas award the 0 for a non-submitter.
                if getattr(submission, "late_policy_status", None) != "missing":
                    submission.edit(submission={"late_policy_status": "missing"})
                print(
                    f"[publish] uid {uid}: status={submission.late_policy_status}, "
                    f"score={submission.score}"
                )
    targets = {
        uid: (submissions[uid], score, per, feedback)
        for uid, (score, per, feedback) in expected.items()
        if uid not in {int(u) for u in skipped}
    }
    if missing_only:
        targets = {
            uid: target
            for uid, target in targets.items()
            if submissions[uid].entered_score is None
            or getattr(submissions[uid], "workflow_state", None) != "graded"
        }

    mpath = manifest_path(config_path)
    manifest = json.loads(mpath.read_text(encoding="utf-8")) if mpath.is_file() else {}

    if verify_only:
        rubric_id = int(manifest.get("rubric_id") or 0)
        if not rubric_id:
            msg = f"--verify-only needs a manifest with a rubric id: {mpath}"
            raise ValueError(msg)
        ids_by_name = _criterion_ids(_read_rubric(course, rubric_id), criteria)
        return _verify(
            assignment,
            expected,
            ids_by_name,
            rubric_id=rubric_id,
            base_url=base_url,
            course_id=course_id,
            distribution=distribution,
            skipped=skipped,
        )

    settings = getattr(assignment, "rubric_settings", None)
    existing_id = settings.get("id") if isinstance(settings, dict) else None
    ids_by_name: dict[str, str]
    rubric_id: int = 0  # only the dry-run path leaves this unused
    if existing_id is not None:
        rubric_id = int(existing_id)
        if manifest.get("rubric_id") not in {None, rubric_id}:
            msg = (
                f"assignment {assignment_id} carries rubric {rubric_id} but {mpath} "
                f"records {manifest['rubric_id']}; refusing to guess which to use"
            )
            raise ValueError(msg)
        # Validates names + points; a partial previous run (rubric created,
        # grades not posted) is adopted instead of creating a second rubric.
        ids_by_name = _criterion_ids(_read_rubric(course, rubric_id), criteria)
        print(f"[publish] reusing rubric {rubric_id}")
    else:
        payload = rubric_payload(criteria, assignment_id, assignment.name)
        if dry_run:
            ids_by_name = {c.name: f"<criterion_id:{c.name}>" for c in criteria}
            _print_rubric_payload(payload)
        else:
            rubric_id = int(
                _rubric_request(
                    course, "POST", f"courses/{course.id}/rubrics", payload
                )["id"]
            )
            ids_by_name = _criterion_ids(_read_rubric(course, rubric_id), criteria)
            print(f"[publish] created rubric {rubric_id}")

    if dry_run:
        print(
            f"[publish] DRY RUN: {len(targets)} submission payload(s), nothing written"
        )
        for uid in sorted(targets):
            _, score, per, feedback = targets[uid]
            print(
                f"[publish]   {uid}: "
                + json.dumps(submission_payload(score, per, feedback, ids_by_name))
            )
        return {
            "stage": "publish",
            "dry_run": True,
            "payload_count": len(targets),
            "skipped": skipped,
            "distribution": distribution,
        }

    posted = 0
    already = 0
    for uid in sorted(targets):
        submission, score, per, feedback = targets[uid]
        if not _row_mismatches(submission, score, per, feedback, ids_by_name):
            already += 1
            continue
        submission.edit(**submission_payload(score, per, feedback, ids_by_name))
        posted += 1
        print(f"[publish] {uid}: {score:g}")

    summary = _verify(
        assignment,
        expected if not missing_only else {uid: expected[uid] for uid in targets},
        ids_by_name,
        rubric_id=rubric_id,
        base_url=base_url,
        course_id=course_id,
        distribution=distribution,
        skipped=(
            skipped
            if not missing_only
            else {u: r for u, r in skipped.items() if int(u) in targets}
        ),
    )
    summary["posted"] = posted
    summary["already_correct"] = already
    summary["stage"] = "publish"
    _write_manifest(
        mpath,
        assignment_id=assignment_id,
        course_id=course_id,
        rubric_id=rubric_id,
        base_url=base_url,
        criteria=criteria,
        ids_by_name=ids_by_name,
        expected=expected,
        bad_uids=set(summary["bad_uids"]),
        skipped=skipped,
    )
    return summary


def _verify(  # ruff: ignore[too-many-arguments]
    assignment: Assignment,
    expected: dict[int, tuple[float, dict[str, float], dict[str, str]]],
    ids_by_name: dict[str, str],
    *,
    rubric_id: int,
    base_url: str,
    course_id: int,
    distribution: str,
    skipped: dict[str, str],
) -> dict:
    """Re-read every submission row and diff it against the expected grade."""
    subs = {
        s.user_id: s
        for s in assignment.get_submissions(include=["user", "rubric_assessment"])
    }
    mismatches: list[str] = []
    bad: set[int] = set()
    checked = len(expected) - len(skipped)
    for uid, (score, per, feedback) in expected.items():
        if str(uid) in skipped:
            continue
        submission = subs.get(uid)
        row = (
            [f"uid {uid}: no submission row on read-back"]
            if submission is None
            else _row_mismatches(submission, score, per, feedback, ids_by_name)
        )
        if row:
            bad.add(uid)
            mismatches += row
    verified = checked - len(bad)
    late = {
        uid: float(getattr(s, "points_deducted", None) or 0)
        for uid, s in subs.items()
        if float(getattr(s, "points_deducted", None) or 0) > 0
    }
    print(
        f"[publish] verified {verified}/{checked} rows, {len(mismatches)} mismatch(es)"
    )
    for line in mismatches:
        print(f"[publish] MISMATCH {line}")
    if late:
        print(f"[publish] late policy deducted from {len(late)} row(s): {late}")
    return {
        "stage": "verify",
        "success": verified,
        "errors": len(mismatches),
        "total": checked,
        "success_rate": (verified / checked * 100) if checked else 0.0,
        "rubric_id": rubric_id,
        "rubric_url": f"{base_url.rstrip('/')}/courses/{course_id}/rubrics/{rubric_id}",
        "late_adjusted": late,
        "bad_uids": sorted(bad),
        "mismatches": mismatches,
        "skipped": skipped,
        "distribution": distribution,
    }


def _write_manifest(  # ruff: ignore[too-many-arguments]
    path: Path,
    *,
    assignment_id: int,
    course_id: int,
    rubric_id: int,
    base_url: str,
    criteria: list[CanvasCriterion],
    ids_by_name: dict[str, str],
    expected: dict[int, tuple[float, dict[str, float]]],
    bad_uids: set[int],
    skipped: dict[str, str],
) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps(
            {
                "assignment_id": assignment_id,
                "rubric_id": rubric_id,
                "rubric_url": f"{base_url.rstrip('/')}/courses/{course_id}/rubrics/{rubric_id}",
                "criteria": [
                    {
                        "name": c.name,
                        "points": c.points,
                        "criterion_id": ids_by_name[c.name],
                    }
                    for c in criteria
                ],
                "submissions": {
                    str(uid): {
                        "score": score,
                        "criterion_points": per,
                        "verified": uid not in bad_uids,
                    }
                    for uid, (score, per, _) in sorted(expected.items())
                },
                "skipped": skipped,
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    print(f"[publish] manifest -> {path}")
