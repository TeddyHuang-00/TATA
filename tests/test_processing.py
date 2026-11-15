from __future__ import annotations

import base64
import io
import json
import shutil
import subprocess
import threading
from pathlib import Path
from types import SimpleNamespace

import anydoc
import nbformat
import pytest
from PIL import Image
from src.shared import pipeline as pipeline_mod
from src.shared.caching import CACHE_FMT, cache_file, load_cache_file, save_cache_file
from src.shared.grading import _read_reference_text
from src.shared.processing import (
    SUPPORTED_INPUT_FORMATS,
    _format_for_suffix,
    _remove_base64_images,
    convert_ipynb_to_markdown,
    convert_pdf_to_markdown,
    convert_pptx_to_markdown,
    preprocess_assignment,
)
from src.shared.screenshots import _write_png_from_payload


def test_txt_text_submission_converts_as_html(tmp_path: Path) -> None:
    """Canvas text entries are saved as .txt but are HTML: preprocess must
    route them through the HTML -> markdown conversion (regression)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "390489_LATE_0.txt").write_text("<p>my <b>answer</b></p>", encoding="utf-8")
    (tmp_path / "config.toml").write_text(
        '[grading]\nrubric = "r.toml"\nsystem_prompt = ["p.md"]\nprovider = "deepseek"\n',
        encoding="utf-8",
    )

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "390489_LATE_0.md"
    assert md.exists()
    content = md.read_text(encoding="utf-8")
    assert "answer" in content
    assert "<p>" not in content
    assert "<b>" not in content
    assert result is not None
    assert result["success"] == 1


def test_ipynb_converts_to_markdown(tmp_path: Path) -> None:
    nb_path = tmp_path / "nb.ipynb"
    out_path = tmp_path / "nb.md"
    nb = nbformat.v4.new_notebook(
        cells=[
            nbformat.v4.new_markdown_cell("# Hello"),
            nbformat.v4.new_code_cell("print(42)"),
        ]
    )
    nbformat.write(nb, nb_path)

    convert_ipynb_to_markdown(nb_path, out_path)

    assert out_path.exists()
    content = out_path.read_text(encoding="utf-8")
    assert "# Hello" in content
    assert "print(42)" in content


def test_read_notebook_normalizes_missing_fields(tmp_path: Path) -> None:
    from src.shared.convert import read_notebook

    nb_path = tmp_path / "bare.ipynb"
    nb_path.write_text(
        json.dumps({
            "nbformat": 4,
            "nbformat_minor": 5,
            "metadata": {},
            "cells": [{"cell_type": "code", "metadata": {}, "source": "x = 1"}],
        }),
        encoding="utf-8",
    )

    nb = read_notebook(nb_path)

    assert isinstance(nb.cells[0].id, str)
    assert nb.cells[0].id


def test_reference_text_converts_ipynb_and_html(tmp_path: Path) -> None:
    nb = nbformat.v4.new_notebook(
        cells=[
            nbformat.v4.new_markdown_cell("# Ref"),
            nbformat.v4.new_code_cell("x = 1"),
        ]
    )
    nb_path = tmp_path / "ref.ipynb"
    nbformat.write(nb, nb_path)
    html_path = tmp_path / "ref.html"
    html_path.write_text("<h1>Title</h1><p>my <b>answer</b></p>", encoding="utf-8")

    nb_text = _read_reference_text(nb_path)
    assert "# Ref" in nb_text
    assert "x = 1" in nb_text

    html_text = _read_reference_text(html_path)
    assert "answer" in html_text
    assert "<p>" not in html_text


def _write_grading_config(tmp_path: Path, extra: str = "") -> None:
    (tmp_path / "config.toml").write_text(
        '[grading]\nrubric = "r.toml"\nsystem_prompt = ["p.md"]\nprovider = "deepseek"\n'
        + extra,
        encoding="utf-8",
    )


def test_preprocess_cache_skips_unchanged_second_run(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Item 2: unchanged inputs -> the second run converts nothing."""
    from src.tui.scan import count_files

    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100.md").write_text("# hello\n", encoding="utf-8")
    _write_grading_config(tmp_path)
    calls: list[Path] = []

    def spy(src: Path, dst: Path) -> None:
        calls.append(src)
        shutil.copy2(src, dst)

    monkeypatch.setattr("src.shared.pipeline._convert_markdown", spy)

    preprocess_assignment(tmp_path / "config.toml")
    preprocess_assignment(tmp_path / "config.toml")

    assert len(calls) == 1
    cache_path = cache_file(tmp_path, "preprocess")
    assert cache_path.is_file()  # <assignment>/.cache/preprocess.json
    # the unified cache lives outside processed/ and is not a student
    assert count_files(tmp_path / "processed", ".md") == 1


def test_preprocess_cache_reconverts_on_raw_change(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Item 2: changed raw content -> hash mismatch -> reconvert."""
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100.md").write_text("v1\n", encoding="utf-8")
    _write_grading_config(tmp_path)
    calls: list[Path] = []

    def spy(src: Path, dst: Path) -> None:
        calls.append(src)
        shutil.copy2(src, dst)

    monkeypatch.setattr("src.shared.pipeline._convert_markdown", spy)

    preprocess_assignment(tmp_path / "config.toml")
    (raw / "100.md").write_text("v2\n", encoding="utf-8")
    preprocess_assignment(tmp_path / "config.toml")

    assert len(calls) == 2
    md = tmp_path / "processed" / "100.md"
    assert md.read_text(encoding="utf-8") == "v2\n"


def test_preprocess_broken_cache_treated_as_empty(tmp_path: Path) -> None:
    """Item 2: an unparsable cache file must not crash or skip conversion."""
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100.md").write_text("# x\n", encoding="utf-8")
    _write_grading_config(tmp_path)
    cache_path = cache_file(tmp_path, "preprocess")
    cache_path.parent.mkdir()
    cache_path.write_text("{not json", encoding="utf-8")

    result = preprocess_assignment(tmp_path / "config.toml")

    assert result is not None
    assert result["success"] == 1
    assert (tmp_path / "processed" / "100.md").is_file()
    assert "100" in load_cache_file(cache_path)


def test_preprocess_wrong_fmt_envelope_reconverts_all(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """B2: a wrong-fmt envelope is rejected at the envelope layer -> empty
    cache -> full reconvert; display side agrees (same rule)."""
    from src.shared.processing import pending_preprocess_items

    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100.md").write_text("v1\n", encoding="utf-8")
    _write_grading_config(tmp_path)
    calls: list[Path] = []

    def spy(src: Path, dst: Path) -> None:
        calls.append(src)
        shutil.copy2(src, dst)

    monkeypatch.setattr("src.shared.pipeline._convert_markdown", spy)

    preprocess_assignment(tmp_path / "config.toml")
    cache_path = cache_file(tmp_path, "preprocess")
    envelope = json.loads(cache_path.read_text(encoding="utf-8"))
    assert envelope["fmt"] == CACHE_FMT
    assert set(envelope["data"]["100"]) == {"hash", "src"}  # no per-entry fmt

    # Same rule-generated payload, foreign fmt: only the envelope is tampered.
    envelope["fmt"] = CACHE_FMT + 1
    cache_path.write_text(json.dumps(envelope), encoding="utf-8")
    assert [p.name for p in pending_preprocess_items(tmp_path / "config.toml")] == [
        "100.md"
    ]

    preprocess_assignment(tmp_path / "config.toml")

    assert len(calls) == 2  # fmt mismatch -> treated as empty -> reconverted


def test_pending_preprocess_follows_hash_cache_not_filecount(
    tmp_path: Path,
) -> None:
    """Item: display 'pre' count must come from the preprocess hash cache.

    raw content changes while the file count stays the same: the old
    counts-based display said pre 0 (and counted "no change") while the run
    reconverts (run side covered by test_preprocess_cache_reconverts_on_raw_change).
    """
    from src.shared.processing import pending_preprocess_items
    from src.tui.scan import AssignmentInfo, Counts
    from src.tui.workspace import _pre_pending, _status_line, state_key

    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100.md").write_text("v1\n", encoding="utf-8")
    _write_grading_config(tmp_path)
    config_path = tmp_path / "config.toml"

    preprocess_assignment(config_path)
    assert pending_preprocess_items(config_path) == []

    # Content changed, file count unchanged -> the run queues a reconvert and
    # the display must say pre 1, not 0.
    (raw / "100.md").write_text("v2 changed\n", encoding="utf-8")
    assert [p.name for p in pending_preprocess_items(config_path)] == ["100.md"]

    info = AssignmentInfo(
        dir_name="a1",
        config_path=config_path,
        counts=Counts(raw=1, processed=1, graded=1, scored=1),
    )
    line = _status_line(
        fetched=True,
        pre_pending=_pre_pending(config_path),
        grade_pending=0,
        score_pending=max(info.counts.graded - info.counts.scored, 0),
        analyzed=False,
    )
    # display reads the cache rule (render_all -> _pre_pending): pre 1, not 0
    assert "1 preprocess pending" in line
    assert state_key(info) == "partial"

    # Reconvert (the run) -> cache updated -> display agrees: pre 0.
    preprocess_assignment(config_path)
    assert pending_preprocess_items(config_path) == []
    line = _status_line(
        fetched=True,
        pre_pending=_pre_pending(config_path),
        grade_pending=0,
        score_pending=max(info.counts.graded - info.counts.scored, 0),
        analyzed=False,
    )
    assert "0 preprocess pending" in line


def test_folder_concat_html_and_ipynb(tmp_path: Path) -> None:
    """A multi-file student folder becomes ONE md: each file converted and
    concatenated with a per-file header (file:/submitted:), html section
    before ipynb section (sorted by name)."""
    raw = tmp_path / "raw"
    (raw / "100").mkdir(parents=True)
    (raw / "100" / "100.html").write_text(
        "<h1>Answer</h1><p>my <b>body</b></p>", encoding="utf-8"
    )
    nb = nbformat.v4.new_notebook(
        cells=[
            nbformat.v4.new_markdown_cell("# nb part"),
            nbformat.v4.new_code_cell("x = 1"),
        ]
    )
    nbformat.write(nb, raw / "100" / "100_0.ipynb")
    save_cache_file(
        cache_file(tmp_path, "fetch"),
        {
            "100.html": "2026-01-01T00:00:00Z",
            "100_0.ipynb": "2026-01-02T00:00:00Z",
        },
    )
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "100.md"
    assert md.exists()
    assert not (tmp_path / "processed" / "100.html.md").exists()
    assert not (tmp_path / "processed" / "100_0.ipynb.md").exists()
    content = md.read_text(encoding="utf-8")
    html_idx = content.index("file: 100.html")
    ipynb_idx = content.index("file: 100_0.ipynb")
    assert html_idx < ipynb_idx  # sorted by name -> html section first
    assert "submitted: 2026-01-01T00:00:00Z" in content
    assert "submitted: 2026-01-02T00:00:00Z" in content
    assert "# Answer" in content
    assert "# nb part" in content
    assert "x = 1" in content
    assert result is not None
    assert result["success"] == 1  # one student -> one md
    assert len(list((tmp_path / "processed").glob("*.md"))) == 1


def test_folder_concat_body_member_ordered_first(tmp_path: Path) -> None:
    """The unsuffixed member (the written body) is concatenated before the
    suffixed _N members regardless of file-name order: [20_0.ipynb, 20.html]
    must yield the html section first, then the ipynb."""
    raw = tmp_path / "raw"
    (raw / "20").mkdir(parents=True)
    nb = nbformat.v4.new_notebook(
        cells=[
            nbformat.v4.new_markdown_cell("# nb part"),
            nbformat.v4.new_code_cell("x = 1"),
        ]
    )
    nbformat.write(nb, raw / "20" / "20_0.ipynb")
    (raw / "20" / "20.html").write_text(
        "<h1>Answer</h1><p>my <b>body</b></p>", encoding="utf-8"
    )
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "20.md"
    assert md.exists()
    content = md.read_text(encoding="utf-8")
    html_idx = content.index("file: 20.html")
    ipynb_idx = content.index("file: 20_0.ipynb")
    assert html_idx < ipynb_idx
    assert result is not None
    assert result["success"] == 1


def test_explicit_input_format_filters_top_level_files(tmp_path: Path) -> None:
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100.html").write_text("<h1>Answer</h1><p>my body</p>", encoding="utf-8")
    nb = nbformat.v4.new_notebook(cells=[nbformat.v4.new_markdown_cell("# nb")])
    nbformat.write(nb, raw / "100_0.ipynb")
    _write_grading_config(tmp_path)
    (tmp_path / "config.toml").write_text(
        '[grading]\nrubric = "r.toml"\nsystem_prompt = ["p.md"]\nprovider = "deepseek"\n'
        '[processing]\ninput_format = "html"\n',
        encoding="utf-8",
    )

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "100.md"
    assert md.exists()  # html file processed...
    assert not (tmp_path / "processed" / "100_0.md").exists()  # ipynb filtered out
    assert result is not None
    assert result["success"] == 1


def test_explicit_input_format_filters_folder_files(tmp_path: Path) -> None:
    raw = tmp_path / "raw"
    (raw / "100").mkdir(parents=True)
    (raw / "100" / "100.html").write_text("<h1>Answer</h1>", encoding="utf-8")
    nb = nbformat.v4.new_notebook(cells=[nbformat.v4.new_markdown_cell("# nb")])
    nbformat.write(nb, raw / "100" / "100_0.ipynb")
    (tmp_path / "config.toml").write_text(
        '[grading]\nrubric = "r.toml"\nsystem_prompt = ["p.md"]\nprovider = "deepseek"\n'
        '[processing]\ninput_format = ["ipynb"]\n',
        encoding="utf-8",
    )

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "100.md"
    assert md.exists()
    content = md.read_text(encoding="utf-8")
    assert "file: 100_0.ipynb" in content  # ipynb section included
    assert "file: 100.html" not in content  # html filtered out
    assert result is not None
    assert result["success"] == 1


def _write_docx(path: Path, text: str) -> None:
    """Minimal docx (zip with one paragraph); anydoc parses it in-process."""
    import zipfile

    doc = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<w:document xmlns:w="http://schemas.openxmlformats.org/'
        'wordprocessingml/2006/main">'
        f"<w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"
    )
    with zipfile.ZipFile(path, "w") as z:
        z.writestr(
            "[Content_Types].xml",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<Types xmlns="http://schemas.openxmlformats.org/package/2006/'
            'content-types">'
            '<Default Extension="rels" ContentType="application/vnd.'
            'openxmlformats-package.relationships+xml"/>'
            '<Default Extension="xml" ContentType="application/xml"/>'
            '<Override PartName="/word/document.xml" ContentType="application/'
            "vnd.openxmlformats-officedocument.wordprocessingml.document.main."
            '+xml"/></Types>',
        )
        z.writestr(
            "_rels/.rels",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/'
            '2006/relationships">'
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/'
            'officeDocument/2006/relationships/officeDocument" Target="word/'
            'document.xml"/></Relationships>',
        )
        z.writestr("word/document.xml", doc)


def _write_pptx(path: Path, text: str) -> None:
    """Minimal pptx (zip with one slide); anydoc parses it in-process."""
    import zipfile

    content_types = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/'
        'content-types">'
        '<Default Extension="rels" ContentType="application/vnd.'
        'openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        '<Override PartName="/ppt/presentation.xml" ContentType="application/'
        "vnd.openxmlformats-officedocument.presentationml.presentation.main+"
        'xml"/>'
        '<Override PartName="/ppt/slides/slide1.xml" ContentType="application/'
        'vnd.openxmlformats-officedocument.presentationml.slide+xml"/></Types>'
    )
    rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/'
        'relationships">'
        '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/'
        'officeDocument/2006/relationships/officeDocument" Target="ppt/'
        'presentation.xml"/></Relationships>'
    )
    presentation = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/'
        '2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/'
        '2006/relationships" xmlns:p="http://schemas.openxmlformats.org/'
        'presentationml/2006/main">'
        '<p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>'
        '<p:sldSz cx="9144000" cy="6858000"/></p:presentation>'
    )
    presentation_rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/'
        'relationships">'
        '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/'
        'officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>'
        "</Relationships>"
    )
    slide = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" '
        'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/'
        'relationships" xmlns:p="http://schemas.openxmlformats.org/'
        'presentationml/2006/main"><p:cSld><p:spTree>'
        '<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/>'
        "</p:nvGrpSpPr><p:grpSpPr/>"
        '<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:cNvSpPr/><p:nvPr/>'
        "</p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/>"
        f'<a:p><a:r><a:rPr lang="en-US"/><a:t>{text}</a:t></a:r></a:p>'
        "</p:txBody></p:sp></p:spTree></p:cSld></p:sld>"
    )
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("[Content_Types].xml", content_types)
        z.writestr("_rels/.rels", rels)
        z.writestr("ppt/presentation.xml", presentation)
        z.writestr("ppt/_rels/presentation.xml.rels", presentation_rels)
        z.writestr("ppt/slides/slide1.xml", slide)


def _write_pdf(path: Path, text: str) -> None:
    """Minimal text PDF (one Helvetica line, computed xref); anydoc parses it in-process."""
    stream = f"BT /F1 12 Tf 72 720 Td ({text}) Tj ET".encode("ascii")
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R "
        b"/Resources << /Font << /F1 5 0 R >> >> >>",
        b"<< /Length "
        + str(len(stream)).encode()
        + b" >>\nstream\n"
        + stream
        + b"\nendstream",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets: list[int] = []
    for i, obj in enumerate(objects, 1):
        offsets.append(len(out))
        out += f"{i} 0 obj\n".encode() + obj + b"\nendobj\n"
    xref_pos = len(out)
    count = len(objects) + 1
    out += f"xref\n0 {count}\n".encode()
    out += b"0000000000 65535 f \n"
    for off in offsets:
        out += f"{off:010d} 00000 n \n".encode()
    out += f"trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n".encode()
    path.write_bytes(bytes(out))


def _write_raster_pdf(path: Path, text: str) -> None:
    """Image-only PDF (one white page with drawn text): anydoc's local parser
    finds no text layer and raises NeedsOcrError, exactly like a scan."""
    from PIL import Image, ImageDraw

    img = Image.new("RGB", (400, 100), "white")
    ImageDraw.Draw(img).text((10, 40), text, fill="black")
    img.save(path, "PDF", resolution=72)


def test_pdf_converts_to_markdown(tmp_path: Path) -> None:
    pdf_path = tmp_path / "s.pdf"
    out_path = tmp_path / "s.md"
    _write_pdf(pdf_path, "tata pdf test 12345")

    convert_pdf_to_markdown(pdf_path, out_path)

    assert out_path.exists()
    content = out_path.read_text(encoding="utf-8")
    assert "tata pdf test 12345" in content


def test_single_pdf_preprocess_raw_to_md(tmp_path: Path) -> None:
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_pdf(raw / "100.pdf", "tata pdf test 12345")
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "100.md"
    assert md.exists()
    content = md.read_text(encoding="utf-8")
    assert "tata pdf test 12345" in content
    assert result is not None
    assert result["success"] == 1


def test_format_for_suffix_infers_pdf() -> None:
    assert _format_for_suffix(".pdf") == "pdf"
    assert _format_for_suffix(".PDF") == "pdf"
    assert "pdf" in SUPPORTED_INPUT_FORMATS


def test_format_for_suffix_infers_pptx() -> None:
    assert _format_for_suffix(".pptx") == "pptx"
    assert _format_for_suffix(".PPTX") == "pptx"
    assert "pptx" in SUPPORTED_INPUT_FORMATS


def test_pptx_converts_to_markdown(tmp_path: Path) -> None:
    pptx_path = tmp_path / "s.pptx"
    out_path = tmp_path / "s.md"
    _write_pptx(pptx_path, "tata pptx test 100042")

    convert_pptx_to_markdown(pptx_path, out_path)

    assert out_path.exists()
    assert "tata pptx test 100042" in out_path.read_text(encoding="utf-8")


def test_single_pptx_preprocess_raw_to_md(tmp_path: Path) -> None:
    """Item 1: a student submitting .pptx is converted (was silently dropped)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_pptx(raw / "100042.pptx", "tata pptx test 100042")
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "100042.md"
    assert md.exists()
    assert "tata pptx test 100042" in md.read_text(encoding="utf-8")
    assert result is not None
    assert result["success"] == 1


def test_folder_skip_messages_for_unsupported_files(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """Unsupported files inside a folder print a [skip] line (not silent);
    a folder with no supported files prints one '[skip] folder' line.
    .py is a supported format, so it is processed, not skipped."""
    raw = tmp_path / "raw"
    (raw / "100").mkdir(parents=True)
    (raw / "100" / "100.html").write_text("<h1>ok</h1>", encoding="utf-8")
    (raw / "100" / "100.xyz").write_text("junk", encoding="utf-8")
    (raw / "200").mkdir(parents=True)
    (raw / "200" / "200.py").write_text("print(2)", encoding="utf-8")
    (raw / "300").mkdir(parents=True)
    (raw / "300" / "300.xyz").write_text("junk", encoding="utf-8")
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    out = capsys.readouterr().out
    assert "[skip] 100.xyz (unsupported format)" in out
    assert "[processed] 200.py ->" in out
    assert "[skip] folder 300 (no supported files)" in out
    assert (tmp_path / "processed" / "100.md").exists()
    assert (tmp_path / "processed" / "200.md").exists()
    assert result is not None
    assert result["success"] == 2


def test_top_level_unsupported_file_prints_skip(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """Item 1: a top-level submission in an unsupported format prints a
    [skip] line instead of vanishing silently from the counts."""
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100001.html").write_text("<h1>ok</h1>", encoding="utf-8")
    (raw / "100002.xyz").write_text("junk", encoding="utf-8")
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    out = capsys.readouterr().out
    assert "[skip] 100002.xyz (unsupported format)" in out
    assert (tmp_path / "processed" / "100001.md").exists()
    assert result is not None
    assert result["success"] == 1


def test_empty_conversion_warns_single_file(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """A conversion that succeeds but yields empty markdown prints a
    [warn] line (visibility); the output is still written and the student
    still counts as processed (warn only, no gate)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100.md").write_text("", encoding="utf-8")
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    out = capsys.readouterr().out
    assert "[warn] 100.md converted to empty markdown" in out
    assert (tmp_path / "processed" / "100.md").is_file()
    assert result is not None
    assert result["success"] == 1
    assert result["errors"] == 0


def test_empty_conversion_warns_folder_member(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """The same shared empty-content check fires for folder members: the
    empty member warns while the folder still converts and counts."""
    raw = tmp_path / "raw"
    (raw / "990019").mkdir(parents=True)
    (raw / "990019" / "990019.md").write_text("", encoding="utf-8")
    (raw / "990019" / "990019_1.md").write_text("part two", encoding="utf-8")
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    out = capsys.readouterr().out
    assert "[warn] 990019.md converted to empty markdown" in out
    md = tmp_path / "processed" / "990019.md"
    assert md.is_file()
    assert "part two" in md.read_text(encoding="utf-8")
    assert result is not None
    assert result["success"] == 1


def test_input_format_filter_logs_excluded_folder_member(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """A folder member dropped by [processing].input_format prints its own
    [skip] line (was silent) while the folder still converts the rest."""
    raw = tmp_path / "raw"
    (raw / "990019").mkdir(parents=True)
    (raw / "990019" / "990019.md").write_text("# kept", encoding="utf-8")
    (raw / "990019" / "990019.pdf").write_bytes(b"%PDF-1.4 fake")
    _write_grading_config(tmp_path, '[processing]\ninput_format = ["markdown"]\n')

    result = preprocess_assignment(tmp_path / "config.toml")

    out = capsys.readouterr().out
    assert "[skip] 990019.pdf (excluded by input_format)" in out
    assert "# kept" in (tmp_path / "processed" / "990019.md").read_text(
        encoding="utf-8"
    )
    assert result is not None
    assert result["success"] == 1


def test_top_level_input_format_filter_says_excluded_not_unsupported(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """A top-level file whose (supported) format is dropped by
    [processing].input_format reports (excluded by input_format) — the old
    wording wrongly called it an unsupported format."""
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100001.md").write_text("# kept", encoding="utf-8")
    (raw / "100002.pdf").write_bytes(b"%PDF-1.4 fake")
    _write_grading_config(tmp_path, '[processing]\ninput_format = ["markdown"]\n')

    result = preprocess_assignment(tmp_path / "config.toml")

    out = capsys.readouterr().out
    assert "[skip] 100002.pdf (excluded by input_format)" in out
    assert "unsupported format" not in out
    assert (tmp_path / "processed" / "100001.md").exists()
    assert result is not None
    assert result["success"] == 1


def test_mixed_layout_skips_stale_flat_duplicates(tmp_path: Path) -> None:
    """Regression: raw/ with BOTH a folderized student (990019/) and stale
    flat leftovers of the previous flat fetch (990019.docx, 990019_1.docx)
    must produce ONE 990019.md (folder concat, both headers) and no stray
    990019_1.md."""
    raw = tmp_path / "raw"
    (raw / "990019").mkdir(parents=True)
    _write_docx(raw / "990019" / "990019.docx", "part one")
    _write_docx(raw / "990019" / "990019_1.docx", "part two")
    (raw / "990019.docx").write_bytes(b"stale flat")
    (raw / "990019_1.docx").write_bytes(b"stale flat")
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "990019.md"
    assert md.exists()
    content = md.read_text(encoding="utf-8")
    assert "file: 990019.docx" in content
    assert "file: 990019_1.docx" in content
    assert "part one" in content
    assert "part two" in content
    assert not (tmp_path / "processed" / "990019_1.md").exists()
    assert len(list((tmp_path / "processed").glob("*.md"))) == 1
    assert result is not None
    assert result["success"] == 1


def test_format_for_suffix_infers_image() -> None:
    assert _format_for_suffix(".jpg") == "image"
    assert _format_for_suffix(".JPG") == "image"
    assert _format_for_suffix(".jpeg") == "image"
    assert _format_for_suffix(".png") == "image"
    assert "image" in SUPPORTED_INPUT_FORMATS


def test_image_jpeg_preprocess_uses_hosted_ocr(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A .jpg raw file is rastered to a temp PDF and fed to anydoc with
    ocr=\"hosted\"; the temp PDF exists when OCR runs (and is removed after)."""
    from PIL import Image

    raw = tmp_path / "raw"
    raw.mkdir()
    img = Image.new("RGB", (200, 80), "white")
    img.save(raw / "100.jpg", "JPEG")
    _write_grading_config(tmp_path)

    calls: list[tuple[Path, bool, dict]] = []

    def fake_to_markdown(path: str, **kwargs: object) -> str:
        pdf_path = Path(path)
        calls.append((pdf_path, pdf_path.exists(), kwargs))  # exists at OCR time
        return "hello image ocr\n"

    monkeypatch.setattr(anydoc, "to_markdown", fake_to_markdown)

    result = preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "100.md"
    assert md.exists()
    content = md.read_text(encoding="utf-8")
    assert "hello image ocr" in content
    assert len(calls) == 1
    pdf_path, existed, kwargs = calls[0]
    assert pdf_path.suffix == ".pdf"
    assert existed  # temp PDF existed when OCR ran
    assert kwargs.get("ocr") == "hosted"
    assert not pdf_path.exists()  # temp PDF removed after processing
    assert result is not None
    assert result["success"] == 1


def test_scanned_pdf_uses_hosted_ocr(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A scan (no text layer) raises NeedsOcrError locally; anydoc routes it
    to hosted OCR (mocked) instead of failing or returning empty text."""
    pdf_path = tmp_path / "s.pdf"
    out_path = tmp_path / "s.md"
    _write_raster_pdf(pdf_path, "SCANNED TEXT")

    monkeypatch.setattr(anydoc, "_parse_hosted", lambda *a, **k: "scanned text\n")

    convert_pdf_to_markdown(pdf_path, out_path)

    content = out_path.read_text(encoding="utf-8")
    assert "scanned text" in content


def test_normal_pdf_parses_without_hosted_ocr(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A text PDF parses locally: hosted OCR must never run (zero API cost)."""
    pdf_path = tmp_path / "s.pdf"
    out_path = tmp_path / "s.md"
    _write_pdf(pdf_path, "tata pdf test 12345")

    forbidden_msg = "hosted OCR must not run for a text PDF"

    def forbidden(*args: object, **kwargs: object) -> None:
        raise AssertionError(forbidden_msg)

    monkeypatch.setattr(anydoc, "_parse_hosted", forbidden)

    convert_pdf_to_markdown(pdf_path, out_path)

    content = out_path.read_text(encoding="utf-8")
    assert "tata pdf test 12345" in content


def test_hosted_ocr_failure_raises_with_key_hint(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Hosted OCR failure becomes a RuntimeError naming FIRECRAWL_API_KEY
    (no silent empty-output fallback for scans)."""
    pdf_path = tmp_path / "s.pdf"
    out_path = tmp_path / "s.md"
    _write_raster_pdf(pdf_path, "SCANNED TEXT")

    failure_msg = "out of credits"

    def failed(*args: object, **kwargs: object) -> None:
        raise anydoc.HostedError(failure_msg)

    monkeypatch.setattr(anydoc, "_parse_hosted", failed)

    with pytest.raises(RuntimeError, match="FIRECRAWL_API_KEY") as exc_info:
        convert_pdf_to_markdown(pdf_path, out_path)
    assert "out of credits" in str(exc_info.value)


# ------------------------------------------------------------- visual_evaluation


def _fake_tools(
    monkeypatch: pytest.MonkeyPatch,
    calls: list[list[str]],
    which: dict[str, str] | None = None,
    *,
    pages: int = 1,
) -> None:
    """Fake soffice/pdftoppm presence and runs: soffice writes a fake PDF
    into its --outdir, pdftoppm writes ``{prefix}-{i}.png`` for `pages`."""

    def fake_which(name: str) -> str | None:
        return which.get(name) if which is not None else None

    def fake_run(cmd: list[str], **kwargs: object) -> subprocess.CompletedProcess:
        cmd = list(cmd)
        calls.append(cmd)
        if cmd[0] == "soffice":
            outdir = Path(cmd[cmd.index("--outdir") + 1])
            src = Path(cmd[-1])
            (outdir / f"{src.stem}.pdf").write_bytes(f"pdf:{src.name}".encode())
        elif cmd[0] == "pdftoppm":
            prefix = cmd[-1]
            pdf_bytes = Path(cmd[4]).read_bytes()
            for i in range(1, pages + 1):
                Path(f"{prefix}-{i}.png").write_bytes(pdf_bytes + f" page {i}".encode())
        return subprocess.CompletedProcess(cmd, 0)

    if which is None:
        which = {"soffice": "/usr/bin/soffice", "pdftoppm": "/usr/bin/pdftoppm"}
    # Scope the fakes to the screenshots module: setting attributes on the
    # stdlib ``subprocess``/``shutil`` modules themselves leaks into every
    # importer for the rest of the test — markitdown's lazy import chain
    # calls ``platform.processor()``, which shells out to ``uname -p`` via
    # ``subprocess.run`` and crashed on the fake's ``stdout=None`` (docx
    # conversion failed whenever one of these tests ran alone).
    monkeypatch.setattr(
        "src.shared.screenshots.subprocess",
        SimpleNamespace(run=fake_run, CalledProcessError=subprocess.CalledProcessError),
    )
    monkeypatch.setattr(
        "src.shared.screenshots.shutil",
        SimpleNamespace(which=fake_which, rmtree=shutil.rmtree),
    )


def test_visual_eval_docx_renders_all_pages_without_page_limit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """docx screenshots: soffice -> pdf -> pdftoppm with NO -f/-l page
    limit; pages renamed {stem}_pN.png; the temp _pdf dir is removed."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_docx(raw / "100.docx", "hello screenshots")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls)
    result = preprocess_assignment(tmp_path / "config.toml")

    assert result is not None
    assert result["success"] == 1
    shots = tmp_path / "processed" / "screenshots"
    assert (shots / "100_p1.png").is_file()
    assert not (shots / "_pdf").exists()  # temp pdf dir cleaned up
    pdftoppm_calls = [c for c in calls if c[0] == "pdftoppm"]
    assert len(pdftoppm_calls) == 1
    cmd = pdftoppm_calls[0]
    assert "-f" not in cmd  # no page-limit args
    assert "-l" not in cmd
    assert cmd[cmd.index("-r") + 1] == "100"
    # pdftoppm read the pdf produced by (mocked) soffice in shots/_pdf
    assert Path(cmd[4]) == shots / "_pdf" / "100.pdf"


def test_visual_eval_pdf_skips_soffice_and_renders_all_pages(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """pdf screenshots: pdftoppm directly on the raw pdf, soffice never
    called, and no -f/-l page limit."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_pdf(raw / "100.pdf", "tata pdf test 12345")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls, which={"pdftoppm": "/usr/bin/pdftoppm"})
    preprocess_assignment(tmp_path / "config.toml")

    assert (tmp_path / "processed" / "screenshots" / "100_p1.png").is_file()
    assert all(c[0] != "soffice" for c in calls)
    cmd = next(c for c in calls if c[0] == "pdftoppm")
    assert Path(cmd[4]) == raw / "100.pdf"
    assert "-l" not in cmd
    assert "-f" not in cmd


def test_visual_eval_pptx_renders_all_pages_via_soffice(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """pptx screenshots: soffice converts the pptx to a temp PDF, pdftoppm
    rasters every page into {stem}_pN.png, the temp _pdf dir is removed."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_pptx(raw / "413620.pptx", "tata pptx test 413620")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls, pages=8)
    result = preprocess_assignment(tmp_path / "config.toml")

    assert result is not None
    assert result["success"] == 1
    shots = tmp_path / "processed" / "screenshots"
    assert [f.name for f in sorted(shots.glob("413620_p*.png"))] == [
        f"413620_p{i}.png" for i in range(1, 9)
    ]
    soffice_calls = [c for c in calls if c[0] == "soffice"]
    assert len(soffice_calls) == 1
    assert soffice_calls[0][-1].endswith("413620.pptx")  # soffice got the pptx
    assert "pdf" in soffice_calls[0]
    assert "-l" not in soffice_calls[0]
    cmd = next(c for c in calls if c[0] == "pdftoppm")
    # pdftoppm consumed the pdf the (mocked) soffice wrote into shots/_pdf
    assert Path(cmd[4]) == shots / "_pdf" / "413620.pdf"
    assert "-f" not in cmd
    assert "-l" not in cmd
    assert not (shots / "_pdf").exists()  # temp pdf dir cleaned up


def test_visual_eval_folder_pptx_continuous_pages(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Folderized multi-file pptx student: both members render via soffice
    with CONTINUOUS page numbers (R2: 2+2 pages -> _p1.._p4, each page's
    bytes coming from the right member)."""
    raw = tmp_path / "raw"
    (raw / "990019").mkdir(parents=True)
    _write_pptx(raw / "990019" / "990019.pptx", "deck one")
    _write_pptx(raw / "990019" / "990019_1.pptx", "deck two")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls, pages=2)
    preprocess_assignment(tmp_path / "config.toml")

    shots = tmp_path / "processed" / "screenshots"
    page_shots = sorted(shots.glob("990019_p*.png"))
    assert [f.name for f in page_shots] == [
        "990019_p1.png",
        "990019_p2.png",
        "990019_p3.png",
        "990019_p4.png",
    ]
    for i, shot in enumerate(page_shots, 1):
        member = "990019.pptx" if i <= 2 else "990019_1.pptx"
        page_in_member = i if i <= 2 else i - 2
        assert shot.read_bytes() == f"pdf:{member} page {page_in_member}".encode()
    assert sum(1 for c in calls if c[0] == "soffice") == 2


def test_visual_eval_pptx_skipped_when_soffice_missing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """Best-effort: without soffice a pptx renders no screenshots, prints
    the standard skip line, still converts and never fails the run."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_pptx(raw / "100.pptx", "tata pptx test 100")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls, which={"pdftoppm": "/usr/bin/pdftoppm"})
    result = preprocess_assignment(tmp_path / "config.toml")

    out = capsys.readouterr().out
    assert "[screenshots] skipped 100.pptx: soffice/pdftoppm not found" in out
    assert not list((tmp_path / "processed" / "screenshots").glob("100_p*.png"))
    assert (tmp_path / "processed" / "100.md").exists()
    assert result is not None
    assert result["success"] == 1
    assert result["errors"] == 0
    assert all(c[0] != "soffice" for c in calls)


def _notebook_with_image_outputs(path: Path, *payloads: tuple[str, bytes]) -> None:
    """Minimal real notebook: one code cell carrying one display_data output
    per (mime, image bytes) payload, in order — the way Jupyter stores
    figures."""
    outputs = [
        nbformat.v4.new_output(
            "display_data", data={mime: base64.b64encode(data).decode()}
        )
        for mime, data in payloads
    ]
    nb = nbformat.v4.new_notebook(
        cells=[nbformat.v4.new_code_cell("plt.show()", outputs=outputs)]
    )
    nbformat.write(nb, path)


def test_visual_eval_ipynb_extracts_image_outputs(tmp_path: Path) -> None:
    """Notebook figure outputs (code-cell display_data payloads, which the
    markdown conversion only references as external files) are saved as
    {stem}_iN.png in cell/output order with bytes identical to the embedded
    png; the processed md stays base64-free."""
    raw = tmp_path / "raw"
    raw.mkdir()
    first = io.BytesIO()
    Image.new("RGB", (2, 2), "red").save(first, "PNG")
    second = io.BytesIO()
    Image.new("RGB", (3, 1), "green").save(second, "PNG")
    _notebook_with_image_outputs(
        raw / "100.ipynb",
        ("image/png", first.getvalue()),
        ("image/png", second.getvalue()),
    )
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")

    preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "100.md"
    assert md.exists()
    content = md.read_text(encoding="utf-8")
    assert "base64" not in content
    assert "data:image" not in content
    shots = tmp_path / "processed" / "screenshots"
    assert (shots / "100_i0.png").read_bytes() == first.getvalue()
    assert (shots / "100_i1.png").read_bytes() == second.getvalue()


def test_visual_eval_ipynb_markdown_cell_images_extracted_and_marked(
    tmp_path: Path,
) -> None:
    """Figures pasted into markdown cells are saved as {stem}_mN.png and leave
    a marker behind: the data URI used to reach the markdown verbatim and then
    be deleted whole, so a pasted answer vanished (413620: the professional
    recommendation was one such screenshot, graded as a missing answer). The
    code-output-only notebook keeps the old behaviour exactly."""
    raw = tmp_path / "raw"
    raw.mkdir()
    pasted = io.BytesIO()
    Image.new("RGB", (1, 1), "red").save(pasted, "PNG")
    attached_io = io.BytesIO()
    Image.new("RGB", (1, 1), "blue").save(attached_io, "PNG")
    output_png = _png_bytes("green")
    nb = nbformat.v4.new_notebook(
        cells=[
            nbformat.v4.new_markdown_cell(
                "## Recommendation\n"
                f"![Screenshot 2026-11-05.png](data:image/png;base64,"
                f"{base64.b64encode(pasted.getvalue()).decode()})\n"
            ),
            nbformat.v4.new_markdown_cell(
                "Attachment form:\n![pasted.png](attachment:pasted.png)\n",
                attachments={
                    "pasted.png": {
                        "image/png": base64.b64encode(attached_io.getvalue()).decode()
                    }
                },
            ),
            nbformat.v4.new_code_cell(
                "plt.show()",
                outputs=[
                    nbformat.v4.new_output(
                        "display_data",
                        data={"image/png": base64.b64encode(output_png).decode()},
                    )
                ],
            ),
        ]
    )
    nbformat.write(nb, raw / "413620.ipynb")
    _notebook_with_image_outputs(raw / "100.ipynb", ("image/png", output_png))
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")

    preprocess_assignment(tmp_path / "config.toml")

    content = (tmp_path / "processed" / "413620.md").read_text(encoding="utf-8")
    assert "data:image" not in content
    assert "attachment:" not in content
    assert "## Recommendation" in content  # surrounding prose survives
    assert content.count("screenshot pasted into this notebook cell") == 2
    shots = tmp_path / "processed" / "screenshots"
    assert (shots / "413620_m0.png").read_bytes() == pasted.getvalue()
    assert (shots / "413620_m1.png").read_bytes() == attached_io.getvalue()
    assert (shots / "413620_i0.png").read_bytes() == output_png
    # code-output-only notebook: unchanged extraction, no _m shots, no marker
    assert (shots / "100_i0.png").read_bytes() == output_png
    assert list(shots.glob("100_m*.png")) == []
    plain = (tmp_path / "processed" / "100.md").read_text(encoding="utf-8")
    assert "data:image" not in plain
    assert "screenshot pasted" not in plain


def test_remove_base64_images_strips_html_img_data_uri() -> None:
    """HTML-form inline data URIs (``<img src="data:...">``) are stripped
    too, not just the markdown form — regression for 2978557/425226, where a
    Colab promo cell's 394 KB inline PNG was embedded verbatim into every
    grading prompt (silent server-side input reduction, invalid all-incorrect
    grade)."""
    tiny = base64.b64encode(b"PNG-bytes").decode()
    content = (
        "before\n"
        f"<img alt='Thumbnail for a video' src=\"data:image/png;base64,{tiny}\">\n"
        "after\n"
    )
    out = _remove_base64_images(content)
    assert "data:image" not in out
    assert "<img" not in out
    assert "before" in out
    assert "after" in out


def test_remove_base64_images_strips_html_img_attribute_variants() -> None:
    """Single-quoted, bare and uppercase HTML variants are all stripped."""
    tiny = base64.b64encode(b"x").decode()
    for tag in (
        f"<img src='data:image/png;base64,{tiny}'>",
        f"<img src=data:image/png;base64,{tiny}>",
        f'<IMG SRC="data:image/jpeg;base64,{tiny}">',
    ):
        out = _remove_base64_images(f"A\n{tag}\nB")
        assert "data:" not in out, tag
        assert "A" in out
        assert "B" in out


def test_remove_base64_images_keeps_regular_images() -> None:
    """Remote/local images stay; only data: URI payloads are removed."""
    md_tiny = base64.b64encode(b"x").decode()
    content = (
        f"![fig](data:image/png;base64,{md_tiny})\n"
        '<img src="https://example.com/fig.png" alt="remote">\n'
        "![alt](images/local.png)\n"
    )
    out = _remove_base64_images(content)
    assert "data:image" not in out
    assert 'src="https://example.com/fig.png"' in out
    assert "![alt](images/local.png)" in out


def test_remove_base64_images_strips_bare_data_uri_line() -> None:
    """A bare data URI alone on a line (the PDF converter's unwrapped form)
    is stripped; the surrounding lines survive. Regression for 3062524/291104,
    where a 38 KB bare blob made the grader return empty content. Quoted
    code literals and short URIs stay; the other two forms still go."""
    payload = base64.b64encode(bytes(range(256))).decode()  # has + and /
    content = f"before prose\n  data:image/png;base64,{payload}  \nafter prose\n"
    out = _remove_base64_images(content)
    assert "data:image" not in out
    assert "before prose\n" in out
    assert "after prose\n" in out

    # data URI inside a student's quoted code literal is untouched.
    code = 'img = "data:image/png;base64,AAAA"\n'
    assert _remove_base64_images(code) == code

    # Short bare data URI (payload < 100 chars) is not a blob, keep it.
    short = f"data:image/png;base64,{base64.b64encode(b'x' * 10).decode()}\n"
    assert _remove_base64_images(short) == short

    # The pre-existing markdown and HTML forms still strip.
    tiny = base64.b64encode(b"PNG").decode()
    both = (
        f"![fig](data:image/png;base64,{tiny})\n"
        f'<img src="data:image/png;base64,{tiny}">\n'
        "kept\n"
    )
    out = _remove_base64_images(both)
    assert "data:image" not in out
    assert "<img" not in out
    assert "kept\n" in out


def test_preprocess_strips_inline_html_data_uri_image(tmp_path: Path) -> None:
    """End-to-end: a notebook markdown cell embedding an HTML data-URI image
    converts to a processed md without the blob, keeping the surrounding
    text — the 2978557/425226 incident path."""
    raw = tmp_path / "raw"
    raw.mkdir()
    tiny = base64.b64encode(b"tiny-png").decode()
    nb = nbformat.v4.new_notebook(
        cells=[
            nbformat.v4.new_markdown_cell(
                "## Promo\n"
                "<a href='https://example.com'>"
                f"<img alt='thumb' src=\"data:image/png;base64,{tiny}\"></a>\n"
                "keep this text\n"
                '<img src="https://example.com/remote.png">\n'
            ),
            nbformat.v4.new_code_cell("print('hi')"),
        ]
    )
    nbformat.write(nb, raw / "100.ipynb")
    _write_grading_config(tmp_path)

    preprocess_assignment(tmp_path / "config.toml")

    content = (tmp_path / "processed" / "100.md").read_text(encoding="utf-8")
    assert "data:image" not in content
    assert "keep this text" in content
    assert "https://example.com/remote.png" in content


def test_visual_eval_ipynb_normalizes_non_png_outputs(tmp_path: Path) -> None:
    """A jpeg figure output is re-encoded through PIL so the saved
    {stem}_i0.png is a valid PNG (never a mislabelled jpeg)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    buf = io.BytesIO()
    Image.new("RGB", (4, 4), "blue").save(buf, "JPEG")
    _notebook_with_image_outputs(raw / "100.ipynb", ("image/jpeg", buf.getvalue()))
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")

    preprocess_assignment(tmp_path / "config.toml")

    shot = tmp_path / "processed" / "screenshots" / "100_i0.png"
    with Image.open(shot) as out:
        assert out.format == "PNG"
        assert out.size == (4, 4)


def test_visual_eval_folder_ipynb_continuous_image_numbers(tmp_path: Path) -> None:
    """Two notebooks in one folder: extracted images continue the folder
    stem's numbering across members (_i0, _i1), no per-member overwrite."""
    raw = tmp_path / "raw"
    (raw / "990019").mkdir(parents=True)
    first = io.BytesIO()
    Image.new("RGB", (2, 2), "red").save(first, "PNG")
    second = io.BytesIO()
    Image.new("RGB", (2, 2), "green").save(second, "PNG")
    _notebook_with_image_outputs(
        raw / "990019" / "990019.ipynb", ("image/png", first.getvalue())
    )
    _notebook_with_image_outputs(
        raw / "990019" / "990019_1.ipynb", ("image/png", second.getvalue())
    )
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")

    preprocess_assignment(tmp_path / "config.toml")

    shots = tmp_path / "processed" / "screenshots"
    assert sorted(f.name for f in shots.glob("990019_i*.png")) == [
        "990019_i0.png",
        "990019_i1.png",
    ]
    assert (shots / "990019_i0.png").read_bytes() == first.getvalue()
    assert (shots / "990019_i1.png").read_bytes() == second.getvalue()


def _notebook_with_outputs(path: Path, *outputs: dict) -> None:
    """Minimal notebook with one code cell carrying the given raw outputs
    (for shapes ``_notebook_with_image_outputs`` doesn't build)."""
    nb = nbformat.v4.new_notebook(
        cells=[nbformat.v4.new_code_cell("plt.show()", outputs=list(outputs))]
    )
    nbformat.write(nb, path)


def _png_bytes(color: str = "red") -> bytes:
    buf = io.BytesIO()
    Image.new("RGB", (2, 2), color).save(buf, "PNG")
    return buf.getvalue()


def test_visual_eval_ipynb_list_payload_renders(tmp_path: Path) -> None:
    """Jupyter can store a payload as a list of base64 chunks; the chunks
    are joined before decoding, so the shot is the complete image."""
    raw = tmp_path / "raw"
    raw.mkdir()
    png_bytes = _png_bytes()
    payload = base64.b64encode(png_bytes).decode()
    _notebook_with_outputs(
        raw / "100.ipynb",
        nbformat.v4.new_output(
            "display_data", data={"image/png": [payload[:13], payload[13:]]}
        ),
    )
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")

    preprocess_assignment(tmp_path / "config.toml")

    shot = tmp_path / "processed" / "screenshots" / "100_i0.png"
    assert shot.read_bytes() == png_bytes


def test_visual_eval_ipynb_prefers_png_over_other_mimes(tmp_path: Path) -> None:
    """One output carrying both image/png and image/jpeg -> the PNG payload
    is written as-is (preferred representation, byte-identical)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    png_bytes = _png_bytes()
    jpeg_buf = io.BytesIO()
    Image.new("RGB", (2, 2), "blue").save(jpeg_buf, "JPEG")
    _notebook_with_outputs(
        raw / "100.ipynb",
        nbformat.v4.new_output(
            "display_data",
            data={
                "image/jpeg": base64.b64encode(jpeg_buf.getvalue()).decode(),
                "image/png": base64.b64encode(png_bytes).decode(),
            },
        ),
    )
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")

    preprocess_assignment(tmp_path / "config.toml")

    shot = tmp_path / "processed" / "screenshots" / "100_i0.png"
    assert shot.read_bytes() == png_bytes
    with Image.open(shot) as out:
        assert out.format == "PNG"


def test_visual_eval_ipynb_unreadable_payload_skipped_others_kept(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """An unreadable payload is skipped with the standard message, does not
    stop the remaining outputs (no index burned, no partial file left), and
    never fails the run."""
    raw = tmp_path / "raw"
    raw.mkdir()
    png_bytes = _png_bytes()
    _notebook_with_outputs(
        raw / "100.ipynb",
        nbformat.v4.new_output("display_data", data={"image/png": "aaaa"}),
        nbformat.v4.new_output(
            "display_data", data={"image/png": base64.b64encode(png_bytes).decode()}
        ),
    )
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")

    result = preprocess_assignment(tmp_path / "config.toml")

    out = capsys.readouterr().out
    assert "[screenshots] skipped unreadable image/png output in 100.ipynb:" in out
    assert result is not None
    assert result["errors"] == 0
    shots = tmp_path / "processed" / "screenshots"
    assert [f.name for f in sorted(shots.glob("100_i*.png"))] == ["100_i0.png"]
    assert (shots / "100_i0.png").read_bytes() == png_bytes
    assert not list(shots.glob("*.tmp"))  # no staging leftover


def test_write_png_from_payload_write_failure_leaves_no_partial_shot(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """COSMETIC-1 pin: an interrupted write (half the bytes, then error)
    leaves no half-written ``_iN.png`` and no ``.tmp`` behind — the direct
    write this replaced left the partial file in place (mutation-checked)."""
    shots = tmp_path / "screenshots"
    shots.mkdir()
    target = shots / "100_i0.png"
    real_write_bytes = Path.write_bytes

    def half_then_fail(path: Path, data: bytes) -> int:
        real_write_bytes(path, data[: len(data) // 2])
        failure_msg = "disk full"
        raise OSError(failure_msg)

    monkeypatch.setattr(Path, "write_bytes", half_then_fail)

    with pytest.raises(OSError, match="disk full"):
        _write_png_from_payload(
            target, "image/png", base64.b64encode(_png_bytes()).decode()
        )

    assert not target.exists()  # no partial PNG
    assert not list(shots.iterdir())  # no `.<name>.tmp` staging leftover


def test_visual_eval_folder_docx_triggers_render(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Folderized multi-file student: member docx files render screenshots
    named after the submission (folder) stem with CONTINUOUS page numbers
    across members (R2: 3+3 pages -> _p1.._p6, no per-member overwrite,
    each page's bytes coming from the right member)."""
    raw = tmp_path / "raw"
    (raw / "990019").mkdir(parents=True)
    _write_docx(raw / "990019" / "990019.docx", "part one")
    _write_docx(raw / "990019" / "990019_1.docx", "part two")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls, pages=3)
    preprocess_assignment(tmp_path / "config.toml")

    md = tmp_path / "processed" / "990019.md"
    assert md.exists()
    shots = tmp_path / "processed" / "screenshots"
    page_shots = sorted(shots.glob("990019_p*.png"))
    assert [f.name for f in page_shots] == [
        "990019_p1.png",
        "990019_p2.png",
        "990019_p3.png",
        "990019_p4.png",
        "990019_p5.png",
        "990019_p6.png",
    ]
    for i, shot in enumerate(page_shots, 1):
        member = "990019.docx" if i <= 3 else "990019_1.docx"
        page_in_member = i if i <= 3 else i - 3
        assert shot.read_bytes() == f"pdf:{member} page {page_in_member}".encode()
    assert all("-l" not in c and "-f" not in c for c in calls if c[0] == "pdftoppm")


def test_visual_eval_rerender_cleans_old_pages(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """R2: a re-render starts by deleting the stem's old shots — after a
    12-page run, then a 3-page run, only _p1.._p3 remain (no stale _p4..
    _p12 mixed into the set grading collects)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_docx(raw / "100.docx", "v1")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls, pages=12)
    preprocess_assignment(tmp_path / "config.toml")
    shots = tmp_path / "processed" / "screenshots"
    assert len(list(shots.glob("100_p*.png"))) == 12

    _write_docx(raw / "100.docx", "v2 changed")
    _fake_tools(monkeypatch, calls, pages=3)
    preprocess_assignment(tmp_path / "config.toml")

    assert sorted(f.name for f in shots.glob("100_p*.png")) == [
        "100_p1.png",
        "100_p2.png",
        "100_p3.png",
    ]


def test_visual_eval_rerender_swapped_to_ipynb_cleans_pages(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """R2: swapping a docx submission for an ipynb must delete the old _pN
    pages — only _iN embedded images remain."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_docx(raw / "100.docx", "docx text")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls)
    preprocess_assignment(tmp_path / "config.toml")
    shots = tmp_path / "processed" / "screenshots"
    assert (shots / "100_p1.png").is_file()

    (raw / "100.docx").unlink()
    buf = io.BytesIO()
    Image.new("RGB", (2, 2), "red").save(buf, "PNG")
    png_bytes = buf.getvalue()
    _notebook_with_image_outputs(raw / "100.ipynb", ("image/png", png_bytes))
    preprocess_assignment(tmp_path / "config.toml")

    assert list(shots.glob("100_p*.png")) == []  # no stale pages
    shot = shots / "100_i0.png"
    assert shot.is_file()
    assert shot.read_bytes() == png_bytes


def test_preprocess_visual_evaluation_off_no_screenshots(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """R2: visual_evaluation defaults off -> preprocess creates no
    screenshots/ directory at all, never renders, and md conversion output
    is unchanged (zero side effects)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_docx(raw / "100.docx", "hello off")
    _write_grading_config(tmp_path)  # no [processing] section -> off
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls)
    result = preprocess_assignment(tmp_path / "config.toml")

    assert result is not None
    assert result["success"] == 1
    assert not (tmp_path / "processed" / "screenshots").exists()
    md = tmp_path / "processed" / "100.md"
    assert md.is_file()
    assert "hello off" in md.read_text(encoding="utf-8")
    assert all(c[0] not in {"soffice", "pdftoppm"} for c in calls)


def test_visual_eval_rerenders_when_screenshots_missing_from_cache(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A cache hit (md unchanged) still re-renders screenshots when they are
    missing; a cache hit WITH screenshots does not re-render."""
    raw = tmp_path / "raw"
    raw.mkdir()
    _write_docx(raw / "100.docx", "hello screenshots")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls)
    preprocess_assignment(tmp_path / "config.toml")
    assert len([c for c in calls if c[0] == "pdftoppm"]) == 1

    # cache hit + screenshots present -> nothing to do
    preprocess_assignment(tmp_path / "config.toml")
    assert len([c for c in calls if c[0] == "pdftoppm"]) == 1

    # screenshots wiped -> cache hit re-renders from the raw docx
    shutil.rmtree(tmp_path / "processed" / "screenshots")
    preprocess_assignment(tmp_path / "config.toml")
    assert len([c for c in calls if c[0] == "pdftoppm"]) == 2
    assert (tmp_path / "processed" / "screenshots" / "100_p1.png").is_file()


def test_visual_eval_folder_docx_ipynb_rerenders_missing_images_on_cache_hit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """Folderized student with a docx AND an image-bearing ipynb member:
    deleting only the _i* shots (raw unchanged -> md cache hit, _p* still
    on disk) still re-renders the stem — freshness is judged per expected
    class, not by "any shot exists". The third run then converges (both
    classes present -> no render calls)."""
    raw = tmp_path / "raw"
    (raw / "990019").mkdir(parents=True)
    _write_docx(raw / "990019" / "990019.docx", "docx part")
    png_bytes = _png_bytes()
    _notebook_with_image_outputs(
        raw / "990019" / "990019.ipynb", ("image/png", png_bytes)
    )
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    calls: list[list[str]] = []

    _fake_tools(monkeypatch, calls, pages=2)
    preprocess_assignment(tmp_path / "config.toml")

    shots = tmp_path / "processed" / "screenshots"
    assert [f.name for f in sorted(shots.glob("990019_p*.png"))] == [
        "990019_p1.png",
        "990019_p2.png",
    ]
    assert (shots / "990019_i0.png").read_bytes() == png_bytes

    # Simulated hot-cache gap: only the notebook class is missing (raw
    # untouched, so the md path stays cached).
    for stale in shots.glob("990019_i*.png"):
        stale.unlink()
    capsys.readouterr()
    preprocess_assignment(tmp_path / "config.toml")

    assert "[cached] 990019.md (unchanged)" in capsys.readouterr().out
    assert (shots / "990019_i0.png").read_bytes() == png_bytes  # re-rendered
    assert [f.name for f in sorted(shots.glob("990019_p*.png"))] == [  # regenerated too
        "990019_p1.png",
        "990019_p2.png",
    ]
    renders = [c for c in calls if c[0] in {"soffice", "pdftoppm"}]
    assert len(renders) == 4  # two render passes x (soffice + pdftoppm)

    # Converged: both classes present -> no further render attempt.
    preprocess_assignment(tmp_path / "config.toml")
    assert [c for c in calls if c[0] in {"soffice", "pdftoppm"}] == renders


def test_visual_eval_notebook_without_images_no_rerender_on_cache_hit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A notebook whose outputs carry no image (stream only) yields no _i*
    shots — the cache-hit freshness check must not treat that as missing,
    or preprocess would re-render on every run and never converge."""
    raw = tmp_path / "raw"
    raw.mkdir()
    nb = nbformat.v4.new_notebook(
        cells=[
            nbformat.v4.new_code_cell(
                "print('hi')",
                outputs=[nbformat.v4.new_output("stream", name="stdout", text="hi\n")],
            )
        ]
    )
    nbformat.write(nb, raw / "100.ipynb")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    renders: list[str] = []
    real = pipeline_mod._render_stem_screenshots

    def spy(processed_dir: Path, output_stem: str, files: list) -> None:
        renders.append(output_stem)
        real(processed_dir, output_stem, files)  # type: ignore[arg-type]

    monkeypatch.setattr(pipeline_mod, "_render_stem_screenshots", spy)
    preprocess_assignment(tmp_path / "config.toml")
    assert renders == ["100"]  # first run converts + renders (0 images)

    preprocess_assignment(tmp_path / "config.toml")
    assert renders == ["100"]  # cache hit: no image class -> no re-render
    assert list((tmp_path / "processed" / "screenshots").glob("100_i*.png")) == []


def test_visual_eval_image_renders_via_pil(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A .png raw file gets an additional {stem}_p1.png screenshot made with
    PIL (no pdftoppm involved)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    Image.new("RGB", (5, 3), "blue").save(raw / "100.png", "PNG")
    _write_grading_config(tmp_path, "[processing]\nvisual_evaluation = true\n")
    monkeypatch.setattr(anydoc, "to_markdown", lambda *a, **k: "image text\n")

    preprocess_assignment(tmp_path / "config.toml")

    shot = tmp_path / "processed" / "screenshots" / "100_p1.png"
    assert shot.is_file()
    with Image.open(shot) as out:
        assert out.size == (5, 3)


def test_convert_ipynb_passes_template_config(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """convert_ipynb_to_markdown forwards the template config to
    MarkdownExporter and passes nothing when unset (R1 finding regression
    guard — nbconvert is no longer on the screenshot path, so this is the
    mechanism the guard covers now)."""
    captured: dict = {}

    class FakeExporter:
        def __init__(self, **kwargs: object) -> None:
            captured.update(kwargs)

        def from_notebook_node(self, nb: object, resources: dict) -> tuple[str, dict]:
            return "# nb\n", {}

    monkeypatch.setattr("nbconvert.MarkdownExporter", FakeExporter)
    nb = tmp_path / "nb.ipynb"
    nbformat.write(nbformat.v4.new_notebook(), nb)

    tpl_dir = tmp_path / "templates"
    convert_ipynb_to_markdown(
        nb, tmp_path / "nb.md", template_name="mdoutput", template_dir=tpl_dir
    )
    assert captured == {
        "template_name": "mdoutput",
        "extra_template_basedirs": [str(tpl_dir)],
    }

    captured.clear()
    convert_ipynb_to_markdown(nb, tmp_path / "nb2.md")
    assert captured == {}


def test_preprocess_stops_at_item_boundary_when_cancelled(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Cooperative cancel (v10 batch 2): a set cancel_event stops the loop
    before the next item; the finished item stays converted and cached."""
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "100001.txt").write_text("<p>a</p>", encoding="utf-8")
    (raw / "100002.txt").write_text("<p>b</p>", encoding="utf-8")
    (tmp_path / "config.toml").write_text(
        '[grading]\nrubric = "r.toml"\nsystem_prompt = ["p.md"]\n'
        'provider = "deepseek"\n',
        encoding="utf-8",
    )
    cancel_event = threading.Event()
    converted: list[str] = []
    real = pipeline_mod._process_single_file

    def stop_after_first(*args: object, **kwargs: object) -> object:
        converted.append(str(args[0]))
        result = real(*args, **kwargs)  # type: ignore[arg-type]
        cancel_event.set()  # cancel while the first item is the current one
        return result

    monkeypatch.setattr(pipeline_mod, "_process_single_file", stop_after_first)

    result = preprocess_assignment(tmp_path / "config.toml", cancel_event=cancel_event)

    assert len(converted) == 1, converted
    assert len(list((tmp_path / "processed").glob("*.md"))) == 1
    assert result is not None
    assert result["total"] == 1
    # finished items are cached: the second run only converts the remainder
    monkeypatch.setattr(pipeline_mod, "_process_single_file", real)
    result2 = preprocess_assignment(tmp_path / "config.toml")
    assert result2 is not None
    assert result2["total"] == 1
    assert len(list((tmp_path / "processed").glob("*.md"))) == 2


def test_folder_partial_conversion_stays_pending(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A folder whose one member fails conversion must NOT be cached as
    complete: the partial md is removed, the item stays pending, and the
    next run retries the whole folder (audit: partial conversion was
    cached forever, dropping the failed member from grading)."""

    raw = tmp_path / "raw"
    (raw / "100").mkdir(parents=True)
    (raw / "100" / "100.html").write_text(
        "<h1>Answer</h1><p>my <b>body</b></p>", encoding="utf-8"
    )
    (raw / "100" / "100_0.md").write_text("# broken member\n", encoding="utf-8")
    _write_grading_config(tmp_path)

    real = pipeline_mod._process_single_file
    converted: list[str] = []

    def fail_md(src: Path, dst: Path, *args: object, **kwargs: object) -> None:
        converted.append(src.name)
        if src.suffix == ".md":
            msg = "simulated conversion failure"
            raise RuntimeError(msg)
        real(src, dst, *args, **kwargs)  # type: ignore[arg-type]

    monkeypatch.setattr(pipeline_mod, "_process_single_file", fail_md)
    result = preprocess_assignment(tmp_path / "config.toml")
    assert result is not None
    assert result["errors"] == 1
    assert result["success"] == 0
    # no partial output left behind, no cache entry for the folder
    assert not (tmp_path / "processed" / "100.md").exists()
    cache = load_cache_file(cache_file(tmp_path, "preprocess"))
    assert "100" not in cache

    # second run retries the whole folder (the healthy member converts again)
    result2 = preprocess_assignment(tmp_path / "config.toml")
    assert result2 is not None
    assert result2["errors"] == 1
    assert converted.count("100.html") == 2
    assert not (tmp_path / "processed" / "100.md").exists()
    assert "100" not in load_cache_file(cache_file(tmp_path, "preprocess"))

    # once the failing member is fixed, the folder converts and caches
    monkeypatch.setattr(pipeline_mod, "_process_single_file", real)
    (raw / "100" / "100_0.md").write_text("# fixed member\n", encoding="utf-8")
    result3 = preprocess_assignment(tmp_path / "config.toml")
    assert result3 is not None
    assert result3["success"] == 1
    assert result3["errors"] == 0
    md = tmp_path / "processed" / "100.md"
    assert md.exists()
    content = md.read_text(encoding="utf-8")
    assert "my **body**" in content
    assert "fixed member" in content
    assert "100" in load_cache_file(cache_file(tmp_path, "preprocess"))


def test_output_stem_collision_is_disambiguated(tmp_path: Path) -> None:
    """Two Canvas-named files that clean to the same stem must not overwrite
    each other's processed md: the first (sorted) keeps the stem, the second
    gets a _2 suffix (audit: the second conversion clobbered the first
    student's submission)."""
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "Alice_111_333_lab.md").write_text("# alice B\n", encoding="utf-8")
    (raw / "Alice_111_222_lab.md").write_text("# alice A\n", encoding="utf-8")
    _write_grading_config(tmp_path)

    result = preprocess_assignment(tmp_path / "config.toml")

    md_a = tmp_path / "processed" / "Alice.md"
    md_b = tmp_path / "processed" / "Alice_2.md"
    assert result is not None
    assert result["success"] == 2
    assert md_a.exists()
    assert md_b.exists()
    # sorted name order: Alice_111_222 < Alice_111_333
    assert "# alice A" in md_a.read_text(encoding="utf-8")
    assert "# alice B" in md_b.read_text(encoding="utf-8")
    cache = load_cache_file(cache_file(tmp_path, "preprocess"))
    assert set(cache) == {"Alice", "Alice_2"}
    # stable across runs: second run is a full cache hit
    result2 = preprocess_assignment(tmp_path / "config.toml")
    assert result2 is not None
    assert result2["total"] == 0  # nothing pending


def test_stem_with_glob_metacharacters(tmp_path: Path) -> None:
    """A submission name containing glob metacharacters must match its own
    shot files exactly (audit: '[12345]' acted as a glob class, so shots
    were seen as missing forever / old shots were never cleaned)."""
    from src.shared.screenshots import _cleanup_stem_shots

    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "HW1 [12345].md").write_text("# hw\n", encoding="utf-8")
    _write_grading_config(tmp_path, "[processing]\nclean_filenames = false\n")

    result = preprocess_assignment(tmp_path / "config.toml")
    assert result is not None
    assert (tmp_path / "processed" / "HW1 [12345].md").exists()

    shots = tmp_path / "processed" / "screenshots"
    shots.mkdir()
    (shots / "HW1 [12345]_p1.png").write_bytes(b"png")
    (shots / "HW1 [12346]_p1.png").write_bytes(b"png")  # another student

    assert (
        pipeline_mod._screenshots_missing(
            shots, "HW1 [12345]", [(raw / "HW1 [12345].md", "pdf")]
        )
        is False
    )
    _cleanup_stem_shots(shots, "HW1 [12345]")
    assert not (shots / "HW1 [12345]_p1.png").exists()
    assert (shots / "HW1 [12346]_p1.png").exists()
