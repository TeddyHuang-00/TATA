from __future__ import annotations

import csv
import json
import shutil
import tomllib
from pathlib import Path
from unittest.mock import MagicMock

import pytest
from instructor import Mode
from instructor.core import IncompleteOutputException
from pydantic_settings import get_subcommand
from src.shared.cli_options import ExamCliOptions, TataCli, parse_cli_args
from src.shared.exam import (
    _load_keys,
    export_exam,
    grade_exam,
    import_exam,
    parse_analysis_csv,
)
from src.shared.grading import grade_assignment
from src.shared.provider import ProviderInfo, ProviderList
from src.shared.scoring import NOT_ANSWERED_FEEDBACK

REAL_CSV = Path(
    "/home/teddyhuang/Study/ITCS5153/"
    "Midterm Exam — AI Systems Review Board Student Analysis Report.csv"
)
REAL_KEYS = (
    Path(__file__).resolve().parents[1] / "data/exams/ITCS5153-midterm-keys.toml"
)
RANGES = ((0, 2), (2, 4))

SPLIT_RUBRIC = (
    '[[criterion]]\nname = "Q1.1"\ndesc = "first"\nrating = "ternary"\npts = 25\n\n'
    '[[criterion]]\nname = "Q1.2"\ndesc = "second"\nrating = "binary"\npts = 25\n\n'
    '[[criterion]]\nname = "Q1.3"\ndesc = "third"\nrating = "binary"\npts = 25\n\n'
    '[[criterion]]\nname = "Q1.4"\ndesc = "fourth"\nrating = "ternary"\npts = 25\n\n'
    '[[criterion]]\nname = "Q2.1"\ndesc = "explanation"\nrating = "binary"\npts = 100\n'
)

RUBRIC = (
    '[[criterion]]\nname = "Q1.1"\ndesc = "performance measure"\n'
    'rating = "ternary"\npts = 30\n\n'
    '[[criterion]]\nname = "Q1.2"\ndesc = "environment"\n'
    'rating = "binary"\npts = 20\n\n'
    '[[criterion]]\nname = "Q2.1"\ndesc = "explanation"\n'
    'rating = "binary"\npts = 50\n'
)
# Two questions, Q1 = 8 pts (5 + 3), Q2 = 5 pts (4 + 1): small enough to hand-check.
COMMENTS_RUBRIC = (
    '[[criterion]]\nname = "Q1.1"\ndesc = "cost analysis"\n'
    'rating = "ternary"\npts = 5\n\n'
    '[[criterion]]\nname = "Q1.2"\ndesc = "assumptions"\n'
    'rating = "binary"\npts = 3\n\n'
    '[[criterion]]\nname = "Q2.1"\ndesc = "loss"\n'
    'rating = "binary"\npts = 4\n\n'
    '[[criterion]]\nname = "Q2.2"\ndesc = "regularisation"\n'
    'rating = "binary"\npts = 1\n'
)
KEYS = (
    '[[variant_key]]\nquestion = 1\nvariant = "A"\nitem_id = "11"\n'
    'text = "RouteGuard key A"\n\n'
    '[[variant_key]]\nquestion = 1\nvariant = "B"\nitem_id = "12"\n'
    'text = "RouteGuard key B"\n\n'
    '[[variant_key]]\nquestion = 2\nvariant = "A"\nitem_id = "21"\n'
    'text = "Factory key A"\n\n'
    '[[variant_key]]\nquestion = 2\nvariant = "B"\nitem_id = "22"\n'
    'text = "Factory key B"\n'
)
ROTATED_KEYS = (
    '[[variant_key]]\nquestion = 1\nvariant = "A"\nitem_id = "12"\n'
    'text = "RouteGuard key A"\n\n'
    '[[variant_key]]\nquestion = 1\nvariant = "B"\nitem_id = "11"\n'
    'text = "RouteGuard key B"\n\n'
    '[[variant_key]]\nquestion = 2\nvariant = "A"\nitem_id = "21"\n'
    'text = "Factory key A"\n\n'
    '[[variant_key]]\nquestion = 2\nvariant = "B"\nitem_id = "22"\n'
    'text = "Factory key B"\n'
)


def _setup_exam_env(tmp_path: Path, rubric: str = RUBRIC) -> tuple[Path, Path]:
    data = tmp_path / "data"
    assignment = data / "c1" / "a1"
    (assignment / "processed").mkdir(parents=True)
    (data / "rubrics").mkdir(parents=True)
    (data / "rubrics" / "exam.toml").write_text(rubric, encoding="utf-8")
    (data / "exams").mkdir(parents=True)
    (data / "exams" / "keys.toml").write_text(KEYS, encoding="utf-8")
    (data / "prompt").mkdir(parents=True)
    (data / "prompt" / "exam.md").write_text(
        "You are an exam grader.\n", encoding="utf-8"
    )
    config = assignment / "config.toml"
    config.write_text(
        '[grading]\nrubric = "rubrics/exam.toml"\n'
        'system_prompt = ["prompt/exam.md"]\nprovider = "test"\n\n'
        '[exam]\nkeys = "exams/keys.toml"\n',
        encoding="utf-8",
    )
    return config, assignment


def _header() -> list[str]:
    header = [
        "Name",
        "ID",
        "SectionIDs",
        "SectionNames",
        "Submitted",
        "ElapsedTime",
        "Attempt",
    ]
    for question in (1, 2):
        for _ in ("A", "B"):
            header += [
                "ItemID",
                "ItemType",
                f"Explain Q{question}.",
                "EarnedPoints",
                "Status",
            ]
    return [
        *header,
        "NumberOfCorrect",
        "NumberOfIncorrect",
        "NoResponse",
        "PointsPossible",
        "OverallScore",
    ]


def _row(
    name: str,
    uid: str,
    drawn: dict[int, tuple[str, str, str]],
    *,
    extra_drawn: tuple[int, str] | None = None,
) -> list[str]:
    """One CSV row; ``drawn`` maps question -> (variant, status, response)."""
    row = [name, uid, "", "", "2026-10-19", "10", "1"]
    for question in (1, 2):
        for variant_index, letter in enumerate(("A", "B")):
            variant, status, response = drawn.get(question, ("", "Not Attempted", ""))
            block_status = status
            if extra_drawn == (question, letter):
                block_status = "Not Graded"
            elif variant and variant != letter:
                block_status = "Not Attempted"
            item = f"{question}{variant_index + 1}"
            row += [
                item,
                "essay",
                response if block_status != "Not Attempted" else "",
                "",
                block_status,
            ]
    row += ["", "", "", "100", ""]
    return row


def _write_csv(path: Path, rows: list[list[str]]) -> Path:
    with path.open("w", newline="", encoding="utf-8") as handle:
        csv.writer(handle).writerows([_header(), *rows])
    return path


def _fixture_csv(path: Path) -> Path:
    return _write_csv(
        path,
        [
            _row(
                "Alice",
                "1001",
                {
                    1: ("A", "Not Graded", "<p>alpha answer</p>\\n<p>second line</p>"),
                    2: ("B", "Not Graded", "<p>beta answer</p>"),
                },
            ),
            _row(
                "Bob",
                "1002",
                {
                    1: ("B", "Not Graded", "<p>bob answer</p>"),
                    2: ("A", "No Answer", ""),
                },
            ),
        ],
    )


def _fake_client(calls: list[dict], max_fields: int | None = None) -> MagicMock:
    def create(**kwargs: object) -> object:
        calls.append(kwargs)
        model = kwargs["response_model"]
        if max_fields is not None and len(model.model_fields) > max_fields:
            raise IncompleteOutputException()
        return model(**{
            name: {
                "chain_of_thought": "diff: none. rating: correct.",
                "feedback": f"graded {name}",
                "rating": "correct",
            }
            for name in model.model_fields
        })

    client = MagicMock()
    client.chat.completions.create.side_effect = create
    return client


def _patch_exam_deps(
    monkeypatch: pytest.MonkeyPatch, calls: list[dict], max_fields: int | None = None
) -> None:
    client = _fake_client(calls, max_fields)
    monkeypatch.setattr("src.shared.exam.build_client", lambda name: (client, "m1"))
    monkeypatch.setattr(
        "src.shared.exam.get_providers",
        lambda: ProviderList(
            providers={
                "test": ProviderInfo(
                    base_url="http://test",
                    api_key="k",
                    model="m1",
                    mode=Mode.TOOLS,
                    temperature=0.0,
                )
            }
        ),
    )


def _preprocess(assignment: Path) -> None:
    for raw in (assignment / "raw").glob("*.md"):
        shutil.copy(raw, assignment / "processed" / raw.name)


def test_import_writes_self_describing_markdown(tmp_path: Path) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    csv_path = _fixture_csv(tmp_path / "exam.csv")

    import_exam(config, csv_path, question_ranges=RANGES)

    students = parse_analysis_csv(csv_path, question_ranges=RANGES)
    assert [(s.uid, len(s.answers)) for s in students] == [("1001", 2), ("1002", 2)]
    alice = students[0]
    assert [(a.question, a.variant) for a in alice.answers] == [(1, "A"), (2, "B")]
    assert alice.answers[0].response == "alpha answer\n\nsecond line"

    md = (assignment / "raw" / "1001.md").read_text(encoding="utf-8")
    assert "# Midterm — Alice (1001)" in md
    assert "## Q1 variant A (item 11, status Not Graded)" in md
    assert "### Question" in md
    assert "### Response" in md
    assert "alpha answer" in md
    assert "beta answer" in md


def test_import_writes_student_aliases_and_keeps_manual_values(tmp_path: Path) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    alias = assignment / "alias.toml"
    alias.write_text('[student]\n"1002" = "Bobby Tables"\n', encoding="utf-8")

    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)

    student_aliases = tomllib.loads(alias.read_text(encoding="utf-8"))["student"]
    assert student_aliases["1001"] == "Alice"
    assert student_aliases["1002"] == "Bobby Tables"


def test_grading_one_call_per_question_and_merge_shape(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)

    grade_exam(config)

    assert len(calls) == 3  # Alice Q1, Alice Q2, Bob Q1; Bob's No Answer is free
    graded = json.loads((assignment / "graded" / "1001.json").read_text())
    assert set(graded) == {"q1_1", "q1_2", "q2_1"}
    assert set(graded["q1_1"]) == {"chain_of_thought", "feedback", "rating"}
    assert graded["q1_1"]["rating"] == "correct"

    messages = calls[0]["messages"]
    assert messages[0]["role"] == "system"
    assert "Reference Answer (variant" in messages[1]["content"]
    assert "RouteGuard key" in messages[1]["content"]

    out = tmp_path / "grades.csv"
    export_exam(config, out)
    rows = list(csv.reader(out.open(encoding="utf-8")))
    assert rows[0] == ["uid", "name", "Q1", "Q2", "Total"]
    by_uid = {row[0]: row for row in rows[1:]}
    assert by_uid["1001"][1:] == ["Alice", "50", "50", "100"]
    assert by_uid["1002"][1:] == ["Bob", "50", "0", "50"]


def test_truncated_grading_splits_criteria_and_merges(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path, rubric=SPLIT_RUBRIC)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls, max_fields=1)  # >1 field truncates

    grade_exam(config)

    graded = json.loads((assignment / "graded" / "1001.json").read_text())
    assert set(graded) == {"q1_1", "q1_2", "q1_3", "q1_4", "q2_1"}
    # Each field carries its own call's answer: no duplicate/omitted criterion.
    for field, entry in graded.items():
        assert entry["feedback"] == f"graded {field}"
    # Q1 (4 criteria) truncates at 4 then at both 2-halves: 1 + 2 + 4 calls.
    # Alice Q1 7 + Q2 1; Bob Q1 7 (his Q2 is No Answer, free).
    assert len(calls) == 7 + 1 + 7


def test_truncation_at_a_single_criterion_reraises(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls, max_fields=0)  # every call truncates

    grade_exam(config)

    errors = (assignment / "logs" / "exam_grading.errors.log").read_text()
    assert errors.count("IncompleteOutputException") == 2  # both students, no hang
    assert list((assignment / "graded").glob("*.json")) == []


def test_no_answer_is_zero_without_a_call(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)

    grade_exam(config)

    assert len(calls) == 3  # 4 question slots, Bob's blank one spent no call
    graded = json.loads((assignment / "graded" / "1002.json").read_text())
    assert graded["q2_1"] == {
        "chain_of_thought": "No answer submitted.",
        "feedback": "No answer submitted.",
        "rating": "incorrect",
    }


def test_grade_only_requested_students(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)

    grade_exam(config, students=["1001"])

    assert len(calls) == 2  # Alice Q1 + Q2 only
    assert [p.name for p in (assignment / "graded").glob("*.json")] == ["1001.json"]
    cache = json.loads((assignment / ".cache" / "exam_grading.json").read_text())
    assert set(cache["data"]) == {"1001"}

    with pytest.raises(FileNotFoundError, match="9999"):
        grade_exam(config, students=["9999"])


def test_cache_hit_and_force_bypass(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)

    grade_exam(config)
    assert len(calls) == 3
    assert (assignment / ".cache" / "exam_grading.json").is_file()

    grade_exam(config)
    assert len(calls) == 3

    grade_exam(config, force=True)
    assert len(calls) == 6


def test_malformed_two_drawn_items_raises(tmp_path: Path) -> None:
    _config, _assignment = _setup_exam_env(tmp_path)
    csv_path = _write_csv(
        tmp_path / "bad.csv",
        [
            _row(
                "Alice",
                "1001",
                {
                    1: ("A", "Not Graded", "<p>a</p>"),
                    2: ("B", "Not Graded", "<p>b</p>"),
                },
                extra_drawn=(1, "B"),
            )
        ],
    )
    with pytest.raises(ValueError, match=r"row 2 .*Q1.*2 drawn"):
        parse_analysis_csv(csv_path, question_ranges=RANGES)


def test_malformed_missing_block_raises(tmp_path: Path) -> None:
    _config, _assignment = _setup_exam_env(tmp_path)
    csv_path = _fixture_csv(tmp_path / "exam.csv")
    rows = list(csv.reader(csv_path.open(encoding="utf-8")))
    rows[1] = rows[1][:-1]  # drop a column from Alice's row
    with csv_path.open("w", newline="", encoding="utf-8") as handle:
        csv.writer(handle).writerows(rows)
    with pytest.raises(ValueError, match=r"row 2 .*expected 32 columns, got 31"):
        parse_analysis_csv(csv_path, question_ranges=RANGES)


def test_regular_grade_refuses_exam_config(tmp_path: Path) -> None:
    config, _assignment = _setup_exam_env(tmp_path)
    with pytest.raises(ValueError, match="exam grade"):
        grade_assignment(config)


def test_exam_cli_options(tmp_path: Path) -> None:
    config, _assignment = _setup_exam_env(tmp_path)
    cmd = parse_cli_args(
        TataCli, argv=["exam", "import", "-c", str(config), "--csv", "x.csv"]
    )
    sub = get_subcommand(cmd, is_required=False)
    assert isinstance(sub, ExamCliOptions)
    assert sub.action == "import"
    assert sub.csv == Path("x.csv")

    grade_cmd = parse_cli_args(
        TataCli,
        argv=[
            "exam",
            "grade",
            "-c",
            str(config),
            "--student",
            "1001",
            "--student",
            "1002",
        ],
    )
    grade_sub = get_subcommand(grade_cmd, is_required=False)
    assert isinstance(grade_sub, ExamCliOptions)
    assert grade_sub.student == ["1001", "1002"]

    export_cmd = parse_cli_args(
        TataCli, argv=["exam", "export", "-c", str(config), "--comments"]
    )
    export_sub = get_subcommand(export_cmd, is_required=False)
    assert isinstance(export_sub, ExamCliOptions)
    assert export_sub.comments is True


def _write_header_rows(path: Path, header: list[str], rows: list[list[str]]) -> Path:
    with path.open("w", newline="", encoding="utf-8") as handle:
        csv.writer(handle).writerows([header, *rows])
    return path


def test_variant_resolved_by_item_id_not_block_position(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    keys_file = tmp_path / "data" / "exams" / "keys.toml"
    keys_file.write_text(ROTATED_KEYS, encoding="utf-8")

    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)

    md = (assignment / "raw" / "1001.md").read_text(encoding="utf-8")
    # Block position says Q1-A, but item 11 carries the Q1-B key.
    assert "## Q1 variant B (item 11, status Not Graded)" in md
    assert "## Q2 variant B (item 22, status Not Graded)" in md

    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)
    grade_exam(config)

    alice_q1 = next(
        call["messages"][1]["content"]
        for call in calls
        if "alpha answer" in call["messages"][1]["content"]
    )
    assert "Reference Answer (variant B)" in alice_q1
    assert "RouteGuard key B" in alice_q1
    assert "RouteGuard key A" not in alice_q1


def test_grade_preflight_lists_missing_item_ids_before_any_call(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    keys_file = tmp_path / "data" / "exams" / "keys.toml"
    keys_file.write_text(KEYS.rsplit("[[variant_key]]", 1)[0], encoding="utf-8")
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)

    with pytest.raises(ValueError, match=r"No exam variant key .*22"):
        grade_exam(config)
    assert calls == []


def test_export_refuses_missing_or_stale_grades(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)
    grade_exam(config)

    out = tmp_path / "grades.csv"
    graded = assignment / "graded" / "1002.json"
    graded.unlink()
    with pytest.raises(ValueError, match=r"missing graded JSON.*1002"):
        export_exam(config, out)
    assert not out.exists()

    grade_exam(config, force=True)  # restore both students
    processed = assignment / "processed" / "1002.md"
    processed.write_text(
        processed.read_text(encoding="utf-8") + "\nstale\n", encoding="utf-8"
    )
    with pytest.raises(ValueError, match=r"stale cache hash.*1002"):
        export_exam(config, out)
    assert not out.exists()


def test_export_comments_one_paste_ready_cell_per_question(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """--comments writes per-question cells of prose, never criterion names."""
    config, assignment = _setup_exam_env(tmp_path, rubric=COMMENTS_RUBRIC)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)
    grade_exam(config)  # only to populate the export cache hashes

    def write_grades(uid: str, entries: dict[str, tuple[str, str]]) -> None:
        graded = {
            field: {
                "chain_of_thought": "diff: none.",
                "feedback": feedback,
                "rating": rating,
            }
            for field, (rating, feedback) in entries.items()
        }
        (assignment / "graded" / f"{uid}.json").write_text(
            json.dumps(graded), encoding="utf-8"
        )

    def comment_cells(path: Path) -> dict[str, dict[str, str]]:
        rows = list(csv.reader(path.open(encoding="utf-8")))
        header = rows[0]
        return {
            row[0]: {header[index]: row[index] for index in range(2, len(header))}
            for row in rows[1:]
        }

    blank = ("incorrect", NOT_ANSWERED_FEEDBACK)
    # Alice: Q1 one partial + one full, Q2 blank. Bob: Q1 full marks (control).
    write_grades(
        "1001",
        {
            "q1_1": ("partial", "Missed the cost argument."),
            "q1_2": ("correct", "Clear."),
            "q2_1": blank,
            "q2_2": blank,
        },
    )
    write_grades(
        "1002",
        {
            "q1_1": ("correct", "Fine."),
            "q1_2": ("correct", "Fine."),
            "q2_1": blank,
            "q2_2": blank,
        },
    )

    out = tmp_path / "nested" / "foo.csv"
    summary = export_exam(config, out, comments=True)
    comments_csv = out.with_name("foo_comments.csv")
    assert summary["comments_path"] == str(comments_csv)
    cells = comment_cells(comments_csv)

    # Feedback paragraphs only: no "Q<n> - earned/possible" header in the cell.
    assert cells["1001"]["Q2"] == ""  # blank answer: nothing to paste
    assert cells["1002"]["Q1"] == "Fine.\n\nFine."
    alice_q1 = cells["1001"]["Q1"]
    # One deduction keeps its suffix; the full-credit feedback follows bare.
    assert alice_q1 == "Missed the cost argument. (-2.5 pts)\n\nClear."
    assert "Clear. (-" not in alice_q1
    assert "Q1 -" not in alice_q1
    assert "Q1.1" not in alice_q1
    assert "Q1.2" not in alice_q1

    # Two deductions: the larger loss leads, rubric order breaks ties.
    write_grades(
        "1002",
        {
            "q1_1": ("incorrect", "Needs a worked example."),
            "q1_2": ("partial", "State the assumption."),
            "q2_1": blank,
            "q2_2": blank,
        },
    )
    export_exam(config, out, comments=True)
    assert (
        comment_cells(comments_csv)["1002"]["Q1"]
        == "Needs a worked example. (-5 pts)\n\nState the assumption. (-1.5 pts)"
    )

    # A silent deduction contributes nothing; the other paragraph still shows.
    write_grades(
        "1002",
        {
            "q1_1": ("incorrect", ""),
            "q1_2": ("partial", "State the assumption."),
            "q2_1": blank,
            "q2_2": blank,
        },
    )
    export_exam(config, out, comments=True)
    assert (
        comment_cells(comments_csv)["1002"]["Q1"] == "State the assumption. (-1.5 pts)"
    )

    # All feedback silent — nothing deducted or full marks: an empty cell,
    # never a "No deductions." placeholder line.
    for silent in (
        {"q1_1": ("incorrect", ""), "q1_2": ("partial", " ")},
        {"q1_1": ("correct", ""), "q1_2": ("correct", " ")},
    ):
        write_grades("1002", {**silent, "q2_1": blank, "q2_2": blank})
        export_exam(config, out, comments=True)
        assert comment_cells(comments_csv)["1002"]["Q1"] == ""

    # Flag off: no comments file, no summary key.
    default_comments = assignment / "scored" / "exam_comments.csv"
    summary = export_exam(config)
    assert "comments_path" not in summary
    assert not default_comments.exists()

    # Default path derives from the default grades path.
    grades_csv = assignment / "scored" / "exam_grades.csv"
    before = grades_csv.read_bytes()
    summary = export_exam(config, comments=True)
    assert summary["comments_path"] == str(default_comments)
    assert default_comments.is_file()
    assert grades_csv.read_bytes() == before  # flag never changes the grades CSV


def test_rubric_change_invalidates_exam_cache(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config, assignment = _setup_exam_env(tmp_path)
    import_exam(config, _fixture_csv(tmp_path / "exam.csv"), question_ranges=RANGES)
    _preprocess(assignment)
    calls: list[dict] = []
    _patch_exam_deps(monkeypatch, calls)

    grade_exam(config)
    assert len(calls) == 3

    rubric = tmp_path / "data" / "rubrics" / "exam.toml"
    rubric.write_text(RUBRIC.replace("pts = 30", "pts = 25"), encoding="utf-8")
    grade_exam(config)
    assert len(calls) == 6


def test_malformed_block_header_raises(tmp_path: Path) -> None:
    _config, _assignment = _setup_exam_env(tmp_path)
    header = _header()
    header[7] = "NotItemID"
    csv_path = _write_header_rows(tmp_path / "bad-header.csv", header, [])
    with pytest.raises(ValueError, match="Unexpected item block 0"):
        parse_analysis_csv(csv_path, question_ranges=RANGES)


def test_wrong_block_count_raises(tmp_path: Path) -> None:
    _config, _assignment = _setup_exam_env(tmp_path)
    csv_path = _write_header_rows(tmp_path / "bad-count.csv", _header(), [])
    with pytest.raises(ValueError, match="CSV has 4 item blocks"):
        parse_analysis_csv(csv_path, question_ranges=((0, 2), (2, 5)))


def test_non_contiguous_ranges_raise(tmp_path: Path) -> None:
    _config, _assignment = _setup_exam_env(tmp_path)
    csv_path = _write_header_rows(tmp_path / "bad-ranges.csv", _header(), [])
    with pytest.raises(ValueError, match="contiguous"):
        parse_analysis_csv(csv_path, question_ranges=((0, 1), (2, 4)))


@pytest.mark.skipif(not REAL_CSV.is_file(), reason="real midterm CSV not present")
def test_real_csv_parse_smoke() -> None:
    keys = _load_keys(REAL_KEYS)
    assert len(keys) == 68
    students = parse_analysis_csv(
        REAL_CSV, item_variants={item_id: key.variant for item_id, key in keys.items()}
    )

    assert len(students) == 57
    assert all(len(student.answers) == 10 for student in students)
    answered = [
        answer
        for student in students
        for answer in student.answers
        if answer.status in {"Not Graded", "No Answer"}
    ]
    assert len(answered) == 570
    assert all(answer.status != "Not Attempted" for answer in answered)

    by_item = {
        answer.item_id: answer for student in students for answer in student.answers
    }
    assert set(by_item) == set(keys)
    assert (by_item["1221759"].question, by_item["1221759"].variant) == (8, "D")
    assert (by_item["1221764"].question, by_item["1221764"].variant) == (8, "C")

    by_question = {answer.question: answer for answer in students[0].answers}
    assert "Accuracy = (TP + TN)" in by_question[4].prompt
    assert "f(n) = g(n) + h(n)" in by_question[6].prompt
