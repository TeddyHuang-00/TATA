"""Exam mode: quiz-analysis CSV -> raw markdown -> per-question grading -> CSV.

The Canvas quiz export carries one five-column block per item: ``ItemID``,
``ItemType``, the full question prompt (as the header cell), ``EarnedPoints``
and ``Status``.  Each student answered exactly one variant per question; the
variant is resolved by Canvas item ID from the key TOML, never by CSV block
position (Canvas does not guarantee the document's letter order).  Import
writes one self-describing ``raw/<uid>.md`` per student so the existing
preprocess layout keeps working, grading is one LLM call per question against
that variant's reference key, and export recomputes points from the graded
JSON for SpeedGrader.
"""

from __future__ import annotations

import csv
import io
import json
import re
import tomllib
from collections.abc import Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from html import unescape
from pathlib import Path
from typing import Any

from instructor.core import IncompleteOutputException

from .aliases import upsert_student_aliases
from .assignment_config import (
    config_root,
    load_assignment_file,
    resolve_assignment_paths,
)
from .caching import (
    atomic_write_text,
    cache_file,
    content_hash,
    file_digest,
    load_cache_file,
    save_cache_file,
)
from .grading import (
    AssignmentConfig,
    _read_system_prompt,
    build_client,
    load_assignment_config,
)
from .provider import get_providers
from .rubric import (
    RATING_ENUM_MAP,
    Criterion,
    RubricDefinition,
    generate_grading_model,
    get_rubric_definition,
    slugify_criterion_name,
)
from .scoring import NOT_ANSWERED_FEEDBACK, calculate_criterion_score

_LEADING = [
    "Name",
    "ID",
    "SectionIDs",
    "SectionNames",
    "Submitted",
    "ElapsedTime",
    "Attempt",
]
_TRAILER = [
    "NumberOfCorrect",
    "NumberOfIncorrect",
    "NoResponse",
    "PointsPossible",
    "OverallScore",
]
_STATUSES = {"Not Graded", "No Answer", "Not Attempted"}
_BLOCK_WIDTH = 5
# Half-open block ranges per question: Q1 0-3, Q2 4-7, ... Q10 60-67.
_QUESTION_RANGES: tuple[tuple[int, int], ...] = (
    (0, 4),
    (4, 8),
    (8, 12),
    (12, 20),
    (20, 28),
    (28, 36),
    (36, 44),
    (44, 52),
    (52, 60),
    (60, 68),
)
_QUESTION_HEADING = re.compile(
    r"^## Q(?P<question>\d+) variant (?P<variant>[A-Z]) "
    r"\(item (?P<item>[^,]+), status (?P<status>.+)\)$"
)
_STUDENT_HEADING = re.compile(r"^# Midterm — (?P<name>.+) \((?P<uid>[^()]+)\)$")
_CRITERION_PREFIX = re.compile(r"^Q(\d+)\.")
# Formula blocks that exist only as images in the source docx.
# ponytail: hardcoded for this exam; move into [exam] config if another exam
# needs appendices. Source images (provenance only, never sent to the LLM):
# data/exams/media/image1.png (Q4), data/exams/media/image2.png (Q6).
QUESTION_APPENDIX: dict[int, str] = {
    4: (
        "Show your calculations. Round decimal answers to three decimal places. "
        "Accuracy = (TP + TN) / (TP + TN + FP + FN); "
        "Precision = TP / (TP + FP); Recall = TP / (TP + FN); "
        "F1 = 2 * (Precision * Recall) / (Precision + Recall). "
        "A numerical answer without the requested interpretation will not "
        "receive full credit."
    ),
    6: (
        "For A*: f(n) = g(n) + h(n), where g(n) is the actual accumulated cost "
        "from the start to node n, h(n) is the estimated remaining cost from n "
        "to the goal, and f(n) is the estimated total solution cost through n. "
        "Show your work. A final path without supporting calculations will not "
        "receive full credit. If two frontier nodes have equal f(n), use "
        "alphabetical order to break the tie."
    ),
}


@dataclass(frozen=True)
class QuestionAnswer:
    """One drawn item: the question, variant and everything needed to grade it."""

    question: int
    variant: str
    item_id: str
    prompt: str
    response: str
    status: str


@dataclass(frozen=True)
class StudentRecord:
    """One CSV row reduced to the student identity and their ten drawn items."""

    uid: str
    name: str
    answers: list[QuestionAnswer]


@dataclass(frozen=True)
class VariantKey:
    """One reference key, identified by the Canvas item ID it belongs to."""

    question: int
    variant: str
    text: str


@dataclass(frozen=True)
class _Grader:
    """Per-run grading context shared by the student workers."""

    client: Any
    model_name: str
    system_prompt: str
    keys: dict[str, VariantKey]
    criteria: dict[int, list[Criterion]]


def _block_offset(block: int) -> int:
    return 7 + block * 5


def _validate_header(
    header: list[str], question_ranges: Sequence[tuple[int, int]]
) -> int:
    """Validate the CSV header shape; return the block count."""
    if header[: len(_LEADING)] != _LEADING:
        msg = f"Unexpected leading CSV columns: {header[: len(_LEADING)]!r}"
        raise ValueError(msg)
    if header[-len(_TRAILER) :] != _TRAILER:
        msg = f"Unexpected trailing CSV columns: {header[-len(_TRAILER) :]!r}"
        raise ValueError(msg)

    middle = len(header) - len(_LEADING) - len(_TRAILER)
    if middle < _BLOCK_WIDTH or middle % _BLOCK_WIDTH:
        msg = (
            f"CSV has {len(header)} columns; expected 7 leading + 5 per item "
            f"+ 5 trailing (the middle is {middle} columns)"
        )
        raise ValueError(msg)
    block_count = middle // _BLOCK_WIDTH

    for block in range(block_count):
        offset = _block_offset(block)
        block_header = header[offset : offset + 5]
        if (
            block_header[0] != "ItemID"
            or block_header[1] != "ItemType"
            or block_header[3] != "EarnedPoints"
            or block_header[4] != "Status"
            or not block_header[2].strip()
        ):
            msg = (
                f"Unexpected item block {block} at columns {offset}-{offset + 4}: "
                f"{block_header[0]!r}, {block_header[1]!r}, <prompt>, "
                f"{block_header[3]!r}, {block_header[4]!r}"
            )
            raise ValueError(msg)

    expected_blocks = question_ranges[-1][1] if question_ranges else 0
    if block_count != expected_blocks:
        msg = (
            f"CSV has {block_count} item blocks but the question ranges cover "
            f"{expected_blocks}; expected ranges ending at block {block_count}"
        )
        raise ValueError(msg)
    previous_end = 0
    for question, (start, end) in enumerate(question_ranges, start=1):
        if start != previous_end or end <= start:
            msg = (
                f"Question ranges must be contiguous and non-empty: Q{question} "
                f"is {start}-{end}, previous end {previous_end}"
            )
            raise ValueError(msg)
        previous_end = end
    return block_count


def _normalize_newlines(text: str) -> str:
    """Canvas exports may carry literal ``\\n`` sequences instead of newlines."""
    return text.replace("\\n", "\n")


def _html_to_markdown(text: str) -> str:
    """Convert one response cell's HTML to markdown (empty stays empty)."""
    raw = _normalize_newlines(text)
    if not raw.strip():
        return ""
    from markitdown import MarkItDown, StreamInfo  # ruff: ignore[import-outside-top-level]

    converted = (
        MarkItDown()
        .convert_stream(
            io.BytesIO(raw.encode("utf-8")), stream_info=StreamInfo(extension=".html")
        )
        .text_content
    )
    converted = converted.replace("\xa0", " ")
    converted = re.sub(r"[ \t]+\n", "\n", converted)
    return re.sub(r"\n{3,}", "\n\n", converted).strip()


def parse_analysis_csv(  # ruff: ignore[too-many-locals, too-many-branches, too-many-statements]
    path: Path,
    *,
    question_ranges: Sequence[tuple[int, int]] = _QUESTION_RANGES,
    item_variants: Mapping[str, str] | None = None,
) -> list[StudentRecord]:
    """Parse a Canvas quiz Student Analysis CSV into one record per student.

    ``item_variants`` maps Canvas item ID to the document's variant letter; it
    is the importer's source of truth.  When omitted (tests and shape-only
    parsing), the variant falls back to block position.  Fails loudly (row or
    column identifier in the message) on a shape mismatch, an unknown item ID,
    or when a student does not have exactly one drawn item per question.
    """
    with path.open(newline="", encoding="utf-8-sig") as handle:
        reader = csv.reader(handle)
        try:
            header = next(reader)
        except StopIteration:
            msg = f"Empty CSV: {path}"
            raise ValueError(msg) from None
        block_count = _validate_header(header, question_ranges)

        students: list[StudentRecord] = []
        seen_uids: set[str] = set()
        for line_no, row in enumerate(reader, start=2):
            if not any(cell.strip() for cell in row):
                continue
            name = row[0].strip() if row else ""
            uid = row[1].strip() if len(row) > 1 else ""
            identifier = f"row {line_no} ({name or '?'} / {uid or '?'})"
            if len(row) != len(header):
                msg = f"{identifier}: expected {len(header)} columns, got {len(row)}"
                raise ValueError(msg)
            if not uid:
                msg = f"{identifier}: missing student ID in column 2"
                raise ValueError(msg)
            if uid in seen_uids:
                msg = f"{identifier}: duplicate student ID {uid}"
                raise ValueError(msg)
            seen_uids.add(uid)

            for block in range(block_count):
                status = row[_block_offset(block) + 4].strip()
                if status not in _STATUSES:
                    msg = (
                        f"{identifier}: unknown status {status!r} at column "
                        f"{_block_offset(block) + 5}"
                    )
                    raise ValueError(msg)

            answers: list[QuestionAnswer] = []
            for question, (start, end) in enumerate(question_ranges, start=1):
                drawn = [
                    block
                    for block in range(start, end)
                    if row[_block_offset(block) + 4].strip() != "Not Attempted"
                ]
                if len(drawn) != 1:
                    msg = (
                        f"{identifier}: question Q{question} has {len(drawn)} drawn "
                        f"items (blocks {start}-{end - 1}); expected exactly one"
                    )
                    raise ValueError(msg)
                block = drawn[0]
                offset = _block_offset(block)
                item_id = row[offset].strip()
                if not item_id:
                    msg = f"{identifier}: Q{question} item ID is empty at column {offset + 1}"
                    raise ValueError(msg)
                prompt = unescape(_normalize_newlines(header[offset + 2])).strip()
                if question in QUESTION_APPENDIX:
                    prompt = f"{prompt}\n\n{QUESTION_APPENDIX[question]}"
                if item_variants is None:
                    variant = chr(ord("A") + block - start)
                else:
                    try:
                        variant = item_variants[item_id]
                    except KeyError:
                        msg = (
                            f"{identifier}: Q{question} item {item_id} has no "
                            "variant key"
                        )
                        raise ValueError(msg) from None
                answers.append(
                    QuestionAnswer(
                        question=question,
                        variant=variant,
                        item_id=item_id,
                        prompt=prompt,
                        response=_html_to_markdown(row[offset + 2]),
                        status=row[offset + 4].strip(),
                    )
                )
            students.append(StudentRecord(uid=uid, name=name, answers=answers))
    return students


def _student_markdown(student: StudentRecord) -> str:
    lines = [f"# Midterm — {student.name} ({student.uid})", ""]
    for answer in student.answers:
        lines += [
            f"## Q{answer.question} variant {answer.variant} "
            f"(item {answer.item_id}, status {answer.status})",
            "",
            "### Question",
            "",
            answer.prompt,
            "",
            "### Response",
            "",
            answer.response,
            "",
        ]
    return "\n".join(lines)


def _exam_keys_path(config_path: Path) -> Path:
    """Resolve ``[exam] keys``; a config without ``[exam]`` is an error."""
    exam = load_assignment_file(config_path).exam
    if exam is None:
        msg = (
            f"{config_path} has no [exam] section; add one with "
            'keys = "exams/<name>-keys.toml".'
        )
        raise ValueError(msg)
    return (config_root(config_path) / exam.keys).resolve()


def import_exam(
    config_path: Path,
    csv_path: Path,
    *,
    question_ranges: Sequence[tuple[int, int]] = _QUESTION_RANGES,
) -> dict:
    """Write one self-describing ``raw/<uid>.md`` per student in the CSV."""
    cfg = load_assignment_file(config_path)
    paths = resolve_assignment_paths(cfg, config_path.parent)
    keys = _load_keys(_exam_keys_path(config_path))
    paths.raw_dir.mkdir(parents=True, exist_ok=True)
    students = parse_analysis_csv(
        csv_path,
        question_ranges=question_ranges,
        item_variants={item_id: key.variant for item_id, key in keys.items()},
    )
    for student in students:
        atomic_write_text(
            paths.raw_dir / f"{student.uid}.md", _student_markdown(student)
        )
    upsert_student_aliases(
        paths.raw_dir.parent, {student.uid: student.name for student in students}
    )
    print(f"[exam] imported {len(students)} students into {paths.raw_dir}")
    return {
        "stage": "exam import",
        "success": len(students),
        "errors": 0,
        "total": len(students),
        "success_rate": 100.0 if students else 0.0,
    }


def _parse_student_md(path: Path) -> tuple[str, dict[int, QuestionAnswer]]:
    """Read the self-describing exam markdown written by :func:`import_exam`."""
    text = path.read_text(encoding="utf-8")
    lines = text.splitlines()
    name = path.stem
    if lines:
        heading = _STUDENT_HEADING.match(lines[0])
        if heading is not None:
            name = heading.group("name").strip()

    answers: dict[int, QuestionAnswer] = {}
    index = 0
    while index < len(lines):
        match = _QUESTION_HEADING.match(lines[index])
        if match is None:
            index += 1
            continue
        question = int(match.group("question"))
        body: list[str] = []
        index += 1
        while index < len(lines) and not _QUESTION_HEADING.match(lines[index]):
            body.append(lines[index])
            index += 1
        section = "\n".join(body)
        question_at = section.find("### Question")
        response_at = section.find("### Response")
        if question_at < 0 or response_at < 0 or response_at < question_at:
            msg = f"{path}: Q{question} is missing its Question/Response sections"
            raise ValueError(msg)
        if question in answers:
            msg = f"{path}: Q{question} appears more than once"
            raise ValueError(msg)
        answers[question] = QuestionAnswer(
            question=question,
            variant=match.group("variant"),
            item_id=match.group("item").strip(),
            prompt=section[question_at + len("### Question") : response_at].strip(),
            response=section[response_at + len("### Response") :].strip(),
            status=match.group("status").strip(),
        )
    if not answers:
        msg = f"{path}: no exam question sections found (run `exam import` first)"
        raise ValueError(msg)
    return name, answers


def _load_keys(path: Path) -> dict[str, VariantKey]:
    """``item_id -> (question, variant, reference text)`` from the key TOML."""
    if not path.is_file():
        msg = f"Exam variant key file not found: {path}"
        raise FileNotFoundError(msg)
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    entries = data.get("variant_key")
    if not isinstance(entries, list) or not entries:
        msg = f"{path}: expected a non-empty [[variant_key]] list"
        raise ValueError(msg)
    keys: dict[str, VariantKey] = {}
    seen_letters: set[tuple[int, str]] = set()
    for index, entry in enumerate(entries):
        try:
            question = int(entry["question"])
            variant = str(entry["variant"]).strip().upper()
            item_id = str(entry["item_id"]).strip()
            key_text = str(entry["text"]).strip()
        except (KeyError, TypeError, ValueError) as exc:
            msg = (
                f"{path}: variant_key #{index} is missing "
                f"question/variant/item_id/text: {exc}"
            )
            raise ValueError(msg) from exc
        if question < 1 or len(variant) != 1 or not item_id or not key_text:
            msg = (
                f"{path}: variant_key #{index} has an invalid "
                "question/variant/item_id/text"
            )
            raise ValueError(msg)
        if (question, variant) in seen_letters:
            msg = f"{path}: duplicate variant key for Q{question} {variant}"
            raise ValueError(msg)
        if item_id in keys:
            msg = f"{path}: duplicate item_id {item_id}"
            raise ValueError(msg)
        seen_letters.add((question, variant))
        keys[item_id] = VariantKey(question=question, variant=variant, text=key_text)
    return keys


def _criteria_by_question(rubric_def: RubricDefinition) -> dict[int, list[Criterion]]:
    grouped: dict[int, list[Criterion]] = {}
    for criterion in rubric_def.criterion:
        match = _CRITERION_PREFIX.match(criterion.name.strip())
        if match is None:
            msg = (
                f"Exam rubric criterion {criterion.name!r} is not prefixed "
                "Q<n>. (e.g. Q1.1)"
            )
            raise ValueError(msg)
        grouped.setdefault(int(match.group(1)), []).append(criterion)
    if not grouped:
        msg = "Exam rubric has no Q<n>. criteria."
        raise ValueError(msg)
    return dict(sorted(grouped.items()))


def _blank_results(criteria: list[Criterion]) -> dict[str, dict[str, str]]:
    """Synthesized lowest rating for every criterion of a blank answer."""
    results: dict[str, dict[str, str]] = {}
    for criterion in criteria:
        lowest = list(RATING_ENUM_MAP[criterion.rating])[-1].value
        results[slugify_criterion_name(criterion.name)] = {
            "chain_of_thought": NOT_ANSWERED_FEEDBACK,
            "feedback": NOT_ANSWERED_FEEDBACK,
            "rating": lowest,
        }
    return results


def _build_exam_messages(
    system_prompt: str,
    variant: str,
    key_text: str,
    prompt: str,
    response: str,
) -> list[dict[str, str]]:
    user = (
        f"Reference Answer (variant {variant}):\n{key_text}\n\n"
        f"Question:\n{prompt}\n\n"
        f"Student Answer:\n{response}"
    )
    return [
        {"role": "system", "content": system_prompt},
        {"role": "user", "content": user},
    ]


def _grade_question(
    grader: _Grader,
    answer: QuestionAnswer,
    criteria: list[Criterion],
) -> dict[str, dict[str, Any]]:
    """Grade one question; ``No Answer`` is zero without spending a call."""
    if answer.status == "No Answer":
        return _blank_results(criteria)
    key = grader.keys.get(answer.item_id)
    if key is None:
        msg = f"no reference key for Q{answer.question} item {answer.item_id}"
        raise ValueError(msg)
    if key.question != answer.question:
        msg = (
            f"item {answer.item_id} is keyed as Q{key.question} variant "
            f"{key.variant}, not Q{answer.question}"
        )
        raise ValueError(msg)

    return _grade_criteria(grader, answer, key, criteria)


def _grade_criteria(
    grader: _Grader,
    answer: QuestionAnswer,
    key: VariantKey,
    criteria: list[Criterion],
) -> dict[str, dict[str, Any]]:
    """Grade a criteria slice; on truncation split it in half and merge."""
    try:
        result = grader.client.chat.completions.create(
            model=grader.model_name,
            response_model=generate_grading_model(RubricDefinition(criterion=criteria)),
            messages=_build_exam_messages(
                grader.system_prompt,
                key.variant,
                key.text,
                answer.prompt,
                answer.response,
            ),
        )
    except IncompleteOutputException:
        # ponytail: halve until a single criterion still truncates -> re-raise.
        middle = len(criteria) // 2
        if not middle:
            raise
        merged = _grade_criteria(grader, answer, key, criteria[:middle])
        merged.update(_grade_criteria(grader, answer, key, criteria[middle:]))
        return merged
    return json.loads(result.model_dump_json())


def _grade_student_answers(
    answers: dict[int, QuestionAnswer], grader: _Grader
) -> dict[str, dict[str, Any]]:
    merged: dict[str, dict[str, Any]] = {}
    for question, criteria in grader.criteria.items():
        if question not in answers:
            msg = f"student markdown is missing Q{question}"
            raise ValueError(msg)
        merged.update(_grade_question(grader, answers[question], criteria))
    return merged


def _grade_student(path: Path, grader: _Grader) -> tuple[str, str, str | None]:
    """Grade every question of one student; no partial JSON on failure."""
    try:
        _name, answers = _parse_student_md(path)
        merged = _grade_student_answers(answers, grader)
        return path.stem, json.dumps(merged, indent=2), None
    except Exception as exc:
        return path.stem, "", f"{type(exc).__name__}: {exc}"


def _shared_parts(cfg: AssignmentConfig, keys_path: Path) -> list[bytes]:
    """Every grading input except the student's own markdown."""
    provider = get_providers()[cfg.provider_name]
    provider_payload = json.dumps(
        {
            "provider": {
                "name": cfg.provider_name,
                "base_url": provider.base_url,
                "model": provider.model,
                "mode": getattr(provider.mode, "value", provider.mode),
                "temperature": provider.temperature,
            }
        },
        sort_keys=True,
    ).encode()
    return [
        file_digest(cfg.rubric_file).encode(),
        file_digest(keys_path).encode(),
        *[file_digest(p).encode() for p in cfg.system_prompt_files],
        provider_payload,
        b"exam-v1",
    ]


def grade_exam(  # ruff: ignore[too-many-statements, too-many-locals, too-many-branches]
    config_path: Path,
    force: bool = False,
    students: Sequence[str] | None = None,
) -> dict:
    """Grade ``processed/*.md`` one LLM call per question and cache per student.

    ``students`` limits grading to those uids (a spot check); the default
    grades every processed submission.
    """
    cfg = load_assignment_config(config_path)
    cfg.graded_dir.mkdir(parents=True, exist_ok=True)
    cfg.logs_dir.mkdir(parents=True, exist_ok=True)

    rubric_def = get_rubric_definition(cfg.rubric_file)
    criteria = _criteria_by_question(rubric_def)
    keys_path = _exam_keys_path(config_path)
    keys = _load_keys(keys_path)
    system_prompt = _read_system_prompt(cfg.system_prompt_files)

    submissions = sorted(cfg.processed_dir.glob("*.md"))
    if students:
        requested = list(dict.fromkeys(students))
        by_stem = {path.stem: path for path in submissions}
        missing = [uid for uid in requested if uid not in by_stem]
        if missing:
            msg = (
                f"No processed submission for requested student(s): "
                f"{', '.join(missing)} in {cfg.processed_dir}"
            )
            raise FileNotFoundError(msg)
        submissions = [by_stem[uid] for uid in requested]
    if not submissions:
        msg = (
            f"No processed submissions found in {cfg.processed_dir}.\n"
            "Run `exam import` then `preprocess` before `exam grade`."
        )
        raise FileNotFoundError(msg)

    # Preflight every student before the first paid LLM call: a key gap must
    # not cost nine good calls and then fail one student.
    missing_keys: dict[str, list[str]] = {}
    for submission in submissions:
        _name, answers = _parse_student_md(submission)
        for answer in answers.values():
            if answer.item_id not in keys:
                missing_keys.setdefault(answer.item_id, []).append(submission.stem)
    if missing_keys:
        detail = ", ".join(
            f"{item_id} ({', '.join(stems)})"
            for item_id, stems in sorted(missing_keys.items())
        )
        msg = (
            f"No exam variant key for {len(missing_keys)} item(s): {detail}. "
            f"Add item_id entries to {keys_path}."
        )
        raise ValueError(msg)

    shared_parts = _shared_parts(cfg, keys_path)

    cache_path = cache_file(cfg.processed_dir.parent, "exam_grading")
    cache = load_cache_file(cache_path)

    def _student_hash(path: Path) -> str:
        return content_hash([file_digest(path).encode(), *shared_parts])

    pending: list[tuple[Path, str]] = []
    for submission in submissions:
        digest = _student_hash(submission)
        entry = cache.get(submission.stem)
        graded_file = cfg.graded_dir / f"{submission.stem}.json"
        if (
            not force
            and isinstance(entry, dict)
            and entry.get("hash") == digest
            and graded_file.is_file()
        ):
            continue
        pending.append((submission, digest))

    if not pending:
        print("All exam students already graded (cache hit).")
        return {
            "stage": "exam grade",
            "success": 0,
            "errors": 0,
            "total": 0,
            "success_rate": 0.0,
        }

    client, model_name = build_client(cfg.provider_name)
    grader = _Grader(
        client=client,
        model_name=model_name,
        system_prompt=system_prompt,
        keys=keys,
        criteria=criteria,
    )
    error_log = cfg.logs_dir / "exam_grading.errors.log"
    done = 0
    failed = 0
    worker_count = min(cfg.max_parallel_tasks, len(pending))
    print(
        f"Grading {len(pending)} exam students with {worker_count} parallel task(s)..."
    )
    with ThreadPoolExecutor(max_workers=worker_count) as executor:
        futures = {
            executor.submit(_grade_student, path, grader): (path, digest)
            for path, digest in pending
        }
        for future, (_path, digest) in futures.items():
            stem, result_json, error = future.result()
            output_file = cfg.graded_dir / f"{stem}.json"
            if error is not None:
                with error_log.open("a", encoding="utf-8") as handle:
                    handle.write(f"{stem}: {error}\n")
                print(f"[error] {stem}: {error}")
                # Fail closed: a stale JSON must never be exported as if the
                # failed regrade had produced it.
                output_file.unlink(missing_ok=True)
                try:
                    fresh = load_cache_file(cache_path)
                    if fresh.pop(stem, None) is not None:
                        save_cache_file(cache_path, fresh)
                except Exception as exc:  # grading must never break on cache
                    print(f"[warn] failed to invalidate exam cache: {exc}")
                failed += 1
                continue
            atomic_write_text(output_file, result_json)
            try:
                fresh = load_cache_file(cache_path)
                fresh[stem] = {"hash": digest}
                save_cache_file(cache_path, fresh)
            except Exception as exc:  # grading must never break on cache
                print(f"[warn] failed to write exam cache: {exc}")
            print(f"[done] {stem}")
            done += 1

    total = done + failed
    return {
        "stage": "exam grade",
        "success": done,
        "errors": failed,
        "total": total,
        "success_rate": (done / total * 100) if total else 0.0,
    }


def _student_name(processed_file: Path, fallback: str) -> str:
    if not processed_file.is_file():
        return fallback
    lines = processed_file.read_text(encoding="utf-8").splitlines()
    if lines:
        heading = _STUDENT_HEADING.match(lines[0])
        if heading is not None:
            return heading.group("name").strip()
    return fallback


def _criterion_score(
    criterion: Criterion, graded: dict[str, Any]
) -> tuple[float, float]:
    """``(earned, lost)`` points for one criterion; raises on a missing rating."""
    field = slugify_criterion_name(criterion.name)
    entry = graded.get(field)
    if not isinstance(entry, dict) or "rating" not in entry:
        msg = f"missing rating for criterion {criterion.name!r} (field {field!r})"
        raise ValueError(msg)
    earned = calculate_criterion_score(
        criterion.pts,
        str(entry["rating"]),
        criterion.grading,
        criterion.custom_scale,
        criterion.rating,
    )
    return earned, criterion.pts - earned


def _question_score(criteria: list[Criterion], graded: dict[str, Any]) -> float:
    return sum(_criterion_score(criterion, graded)[0] for criterion in criteria)


def _question_comment(
    question: int, criteria: list[Criterion], graded: dict[str, Any]
) -> str:
    """One paste-ready Canvas comment for a whole question.

    Criterion names never appear: the rubric must not leak to students.
    """
    scored: list[tuple[float, float, str]] = []  # (lost, possible, feedback)
    earned = 0.0
    for criterion in criteria:
        points, lost = _criterion_score(criterion, graded)
        earned += points
        entry = graded[slugify_criterion_name(criterion.name)]
        scored.append((lost, criterion.pts, str(entry.get("feedback") or "").strip()))
    possible = sum(criterion.pts for criterion in criteria)
    header = f"Q{question} - {earned:g}/{possible:g}"
    if all(feedback == NOT_ANSWERED_FEEDBACK for _lost, _pts, feedback in scored):
        return f"{header}\nNot answered."
    deductions = [item for item in scored if item[0] > 0]
    if not deductions:
        return f"{header}\nNo deductions."
    # ponytail: stable sort on -lost keeps rubric order as the tiebreak.
    deductions.sort(key=lambda item: -item[0])
    bullets = [
        f"- ({criterion_pts - lost:g}/{criterion_pts:g} pts) {feedback or 'no comment'}"
        for lost, criterion_pts, feedback in deductions
    ]
    return "\n".join([header, *bullets])


def export_exam(  # ruff: ignore[too-many-locals, too-many-statements]
    config_path: Path, out: Path | None = None, *, comments: bool = False
) -> dict:
    """Write ``uid,name,Q1..Q10,Total`` CSV from the graded JSON and rubric.

    Every ``processed/*.md`` student must have a graded JSON whose cache hash
    matches the current rubric/keys/prompts/provider digest; otherwise the
    export fails and lists them instead of silently shipping stale or absent
    scores.

    ``comments=True`` additionally writes ``<grades stem>_comments.csv``
    (``exam_grades.csv`` -> ``exam_comments.csv``): one paste-ready Canvas
    comment per (student, question) built from the same graded JSON, no regrade.
    """
    cfg = load_assignment_config(config_path)
    keys_path = _exam_keys_path(config_path)
    shared_parts = _shared_parts(cfg, keys_path)
    rubric_def = get_rubric_definition(cfg.rubric_file)
    criteria = _criteria_by_question(rubric_def)
    questions = sorted(criteria)

    processed_files = sorted(cfg.processed_dir.glob("*.md"))
    if not processed_files:
        msg = (
            f"No processed exam submissions in {cfg.processed_dir}. "
            "Run `exam import` then `preprocess` first."
        )
        raise FileNotFoundError(msg)

    cache = load_cache_file(cache_file(cfg.processed_dir.parent, "exam_grading"))
    stale: list[str] = []
    for processed_file in processed_files:
        graded_file = cfg.graded_dir / f"{processed_file.stem}.json"
        entry = cache.get(processed_file.stem)
        expected = content_hash([
            file_digest(processed_file).encode(),
            *shared_parts,
        ])
        if (
            not graded_file.is_file()
            or not isinstance(entry, dict)
            or entry.get("hash") != expected
        ):
            stale.append(processed_file.stem)
    if stale:
        msg = (
            f"Refusing to export: {len(stale)} of {len(processed_files)} "
            "processed student(s) have no current grade (missing graded JSON "
            f"or stale cache hash): {', '.join(stale)}. Re-run `exam grade`."
        )
        raise ValueError(msg)

    rows: list[list[str]] = []
    comment_rows: list[list[str]] = []
    for processed_file in processed_files:
        graded_file = cfg.graded_dir / f"{processed_file.stem}.json"
        name = _student_name(processed_file, graded_file.stem)
        try:
            graded = json.loads(graded_file.read_text(encoding="utf-8"))
            scores = [
                _question_score(criteria[question], graded) for question in questions
            ]
            if comments:
                comment_rows.append([
                    graded_file.stem,
                    name,
                    *[
                        _question_comment(question, criteria[question], graded)
                        for question in questions
                    ],
                ])
        except (ValueError, json.JSONDecodeError) as exc:
            msg = f"{graded_file.name}: {exc}"
            raise ValueError(msg) from exc
        rows.append([
            graded_file.stem,
            name,
            *[f"{score:g}" for score in scores],
            f"{sum(scores):g}",
        ])
    rows.sort(key=lambda row: (row[1].lower(), row[0]))

    destination = out or (cfg.graded_dir.parent / "scored" / "exam_grades.csv")
    buffer = io.StringIO()
    writer = csv.writer(buffer)
    writer.writerow([
        "uid",
        "name",
        *[f"Q{question}" for question in questions],
        "Total",
    ])
    writer.writerows(rows)
    atomic_write_text(destination, buffer.getvalue())
    print(f"[exam] exported {len(rows)} students to {destination}")
    summary = {
        "stage": "exam export",
        "success": len(rows),
        "errors": 0,
        "total": len(rows),
        "success_rate": 100.0 if rows else 0.0,
    }
    if not comments:
        return summary

    # Same row order as the grades CSV: uids are unique per student.
    by_uid = {row[0]: row for row in comment_rows}
    comment_rows = [by_uid[row[0]] for row in rows]
    # exam_grades.csv -> exam_comments.csv, foo.csv -> foo_comments.csv
    stem = destination.stem.removesuffix("_grades")
    comment_path = destination.with_name(f"{stem}_comments.csv")
    buffer = io.StringIO()
    writer = csv.writer(buffer)
    writer.writerow(["uid", "name", *[f"Q{question}" for question in questions]])
    writer.writerows(comment_rows)
    atomic_write_text(comment_path, buffer.getvalue())
    print(f"[exam] exported {len(comment_rows)} comment rows to {comment_path}")
    summary["comments_path"] = str(comment_path)
    return summary
