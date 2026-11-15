"""Format conversion helpers for the preprocess stage: ipynb/html/md/docx/pptx/pdf
-> markdown (in-process, nbconvert/markitdown/anydoc).
"""

from __future__ import annotations

import re
import shutil
from html import unescape
from html.parser import HTMLParser
from pathlib import Path
from typing import TYPE_CHECKING

import anydoc

from .assignment_config import InputFormat

if TYPE_CHECKING:
    from nbformat import NotebookNode

SUPPORTED_INPUT_FORMATS: tuple[InputFormat, ...] = (
    "ipynb",
    "python",
    "html",
    "markdown",
    "docx",
    "pptx",
    "pdf",
    "image",
)

_SUFFIX_FORMATS: dict[str, InputFormat] = {
    ".ipynb": "ipynb",
    ".py": "python",
    ".html": "html",
    ".txt": "html",  # Canvas text-entry bodies arrive as .txt but contain HTML
    ".md": "markdown",
    ".docx": "docx",
    ".pptx": "pptx",
    ".pdf": "pdf",
    ".jpg": "image",
    ".jpeg": "image",
    ".png": "image",
}


def _format_for_suffix(suffix: str) -> InputFormat | None:
    """Map a file suffix to a supported input format (None when unsupported)."""
    return _SUFFIX_FORMATS.get(suffix.lower())


def _clean_filename(filename: str) -> str:
    """Clean filename by replacing spaces and special chars with underscores."""
    # Keep extension, clean stem
    stem = Path(filename).stem
    suffix = Path(filename).suffix

    # Replace non-alphanumeric with underscore, collapse multiple underscores
    clean_stem = re.sub(r"[^a-zA-Z0-9]", "_", stem)
    clean_stem = re.sub(r"_+", "_", clean_stem).strip("_")

    if not clean_stem:
        clean_stem = "file"

    return f"{clean_stem}{suffix}"


def _strip_canvas_suffix(filename: str) -> str:
    """Strip known Canvas-export suffixes from the stem while keeping extension."""
    stem = Path(filename).stem
    suffix = Path(filename).suffix

    cleaned = re.sub(r"_[0-9]+_text$", "", stem)
    cleaned = re.sub(r"_[0-9]+_[0-9]+_.*$", "", cleaned)
    if not cleaned:
        cleaned = "file"
    return f"{cleaned}{suffix}"


def _remove_base64_images(content: str) -> str:
    """Remove base64 encoded images from markdown content.

    Three forms arrive from notebook/HTML/PDF conversions: markdown images
    (``![alt](data:image/...;base64,...)``), raw HTML tags
    (``<img src="data:...">``) — Canvas/Colab markdown cells carry promo
    images as inline HTML data URIs — and a bare data URI alone on a line,
    which the PDF converter emits unwrapped. One such blob (hundreds of KB)
    embedded verbatim into a grading prompt makes the model burn its output
    budget "decoding" the text and return empty content.
    """
    # Pattern matches ![alt](data:image/...base64,...)
    pattern = r"!\[.*?\]\(data:image/[^;]+;base64,[^)]+\)"
    content = re.sub(pattern, "", content, flags=re.MULTILINE)
    # HTML form: <img ... src="data:..."> (attribute value quoted or bare).
    content = re.sub(
        r"""<img\b[^>]*\bsrc\s*=\s*["']?data:[^"'\s>]*["']?[^>]*>""",
        "",
        content,
        flags=re.IGNORECASE,
    )
    # Bare data URI spanning a whole line (no brackets/quotes around it).
    # Anchored ^...$ with MULTILINE (no DOTALL) so it never eats neighbouring
    # lines; >=100 payload chars keeps short literals like
    # ``img = "data:image/png;base64,AAAA"`` (not line-start anyway) intact.
    return re.sub(
        r"^[ \t]*data:image/[\w.+-]+;base64,[A-Za-z0-9+/]{100,}={0,2}[ \t]*\r?$",
        "",
        content,
        flags=re.MULTILINE,
    )


# Figures a student pasted into a markdown cell: a base64 data URI in markdown
# image syntax or in a raw <img> tag, and Jupyter's attachment: reference
# (pasting into the markdown editor stores the bytes in cell.attachments).
_MD_DATA_URI = re.compile(
    r"!\[[^\]\n]*\]\(\s*data:image/(?P<mime>[\w.+-]+);base64,(?P<payload>[^)\s]+?)\s*\)"
)
_HTML_DATA_URI = re.compile(
    r"""<img\b[^>]*\bsrc\s*=\s*["']?data:image/(?P<mime>[\w.+-]+);base64,(?P<payload>[^"'\s>]+)["']?[^>]*>""",
    re.IGNORECASE,
)
_MD_ATTACHMENT = re.compile(r"!\[[^\]\n]*\]\(\s*attachment:(?P<name>[^)\s]+)\s*\)")

# Stands in for a pasted figure so the text keeps its place (the bytes go to
# screenshots/<stem>_mN.png). Must not contain "data:image": the stripping
# pass below runs after this rewrite and would eat the marker too.
_MARKDOWN_IMAGE_MARKER = (
    "*[screenshot pasted into this notebook cell - see this submission's screenshots]*"
)


def markdown_cell_image_spans(
    source: str, attachments: dict[str, dict[str, str | list[str]]]
) -> list[tuple[int, int, str, str | list[str]]]:
    """(start, end, mime, base64 payload) of every image embedded in a markdown
    cell source, in source order: a data URI in markdown image syntax or in a
    raw ``<img>`` tag, and Jupyter's ``attachment:`` reference resolved from
    the cell's attachments bundle. The single parser shared by the markdown
    rewrite below and the screenshot extractor, so the two cannot disagree
    about which figures exist or where they sit."""
    spans = [
        (m.start(), m.end(), m["mime"], m["payload"])
        for pattern in (_MD_DATA_URI, _HTML_DATA_URI)
        for m in pattern.finditer(source)
    ]
    for m in _MD_ATTACHMENT.finditer(source):
        for mime, payload in (attachments.get(m["name"]) or {}).items():
            if mime.startswith("image/"):
                spans.append((m.start(), m.end(), mime, payload))
                break
    return sorted(spans)


def _mark_markdown_cell_images(nb: NotebookNode) -> None:
    """Replace images pasted into markdown cells with a one-line marker.

    nbconvert carries a markdown cell's data URI into the markdown verbatim and
    ``_remove_base64_images`` then deleted the whole blob, so a figure holding
    the student's answer vanished without a trace (413620's professional
    recommendation was one such screenshot and was graded as missing). The
    marker keeps the figure's place in the text; the bytes themselves are
    written as ``screenshots/<stem>_mN.png`` by the screenshot extractor.
    """
    for cell in nb.cells:
        if cell.cell_type != "markdown":
            continue
        spans = markdown_cell_image_spans(cell.source, cell.get("attachments") or {})
        for start, end, _mime, _payload in reversed(spans):
            cell.source = (
                f"{cell.source[:start]}{_MARKDOWN_IMAGE_MARKER}{cell.source[end:]}"
            )


class _TableHTMLParser(HTMLParser):
    """Lightweight HTML table parser for converting DataFrame HTML to markdown tables."""

    def __init__(self) -> None:
        super().__init__()
        self.in_table = False
        self.in_row = False
        self.in_cell = False
        self.current_cell_parts: list[str] = []
        self.current_row: list[str] = []
        self.current_row_is_header = False
        self.rows: list[list[str]] = []
        self.row_is_header: list[bool] = []

    def handle_starttag(self, tag: str, attrs: list) -> None:  # ruff: ignore[unused-method-argument]
        lower = tag.lower()
        if lower == "table":
            self.in_table = True
        elif self.in_table and lower == "tr":
            self.in_row = True
            self.current_row = []
            self.current_row_is_header = False
        elif self.in_row and lower in {"th", "td"}:
            self.in_cell = True
            self.current_cell_parts = []
            if lower == "th":
                self.current_row_is_header = True
        elif self.in_cell and lower == "br":
            self.current_cell_parts.append("\n")

    def handle_endtag(self, tag: str) -> None:
        lower = tag.lower()
        if lower == "table":
            self.in_table = False
        elif self.in_row and lower == "tr":
            if self.current_row:
                self.rows.append(self.current_row)
                self.row_is_header.append(self.current_row_is_header)
            self.in_row = False
            self.current_row = []
        elif self.in_cell and lower in {"th", "td"}:
            value = unescape("".join(self.current_cell_parts))
            value = re.sub(r"\s+", " ", value).strip()
            self.current_row.append(value)
            self.in_cell = False
            self.current_cell_parts = []

    def handle_data(self, data: str) -> None:
        if self.in_cell:
            self.current_cell_parts.append(data)


def _markdown_escape_cell(value: str) -> str:
    escaped = value.replace("|", "\\|")
    return escaped or " "


def _table_html_to_markdown(table_html: str) -> str:
    parser = _TableHTMLParser()
    parser.feed(table_html)

    rows = parser.rows
    if not rows:
        return ""

    max_cols = max(len(r) for r in rows)
    normalized = [r + [""] * (max_cols - len(r)) for r in rows]

    if parser.row_is_header and parser.row_is_header[0]:
        header = normalized[0]
        data_rows = normalized[1:]
    else:
        header = normalized[0]
        data_rows = normalized[1:]

    md_lines = [
        "| " + " | ".join(_markdown_escape_cell(v) for v in header) + " |",
        "| " + " | ".join("---" for _ in header) + " |",
    ]

    md_lines.extend(
        "| " + " | ".join(_markdown_escape_cell(v) for v in row) + " |"
        for row in data_rows
    )

    return "\n".join(md_lines)


def _convert_html_tables_to_markdown(content: str) -> str:
    table_pattern = re.compile(
        r"<table\b[^>]*>.*?</table>", flags=re.IGNORECASE | re.DOTALL
    )

    def replace_table(match: re.Match[str]) -> str:
        table_html = match.group(0)
        md_table = _table_html_to_markdown(table_html)
        if not md_table:
            return ""
        return f"\n\n{md_table}\n\n"

    return table_pattern.sub(replace_table, content)


def _strip_colab_dataframe_widgets(content: str) -> str:
    processed = content

    # Remove Colab dataframe widget buttons and script payloads.
    processed = re.sub(
        r"<button\b[^>]*class=\"colab-df-[^\"]*\"[^>]*>.*?</button>",
        "",
        processed,
        flags=re.IGNORECASE | re.DOTALL,
    )
    processed = re.sub(
        r"<script\b[^>]*>.*?(google\.colab|convertToInteractive|generateWithVariable).*?</script>",
        "",
        processed,
        flags=re.IGNORECASE | re.DOTALL,
    )

    # Remove occasional leftover SVG fragments from dataframe widgets.
    return re.sub(
        r"<svg\b[^>]*>.*?</svg>",
        "",
        processed,
        flags=re.IGNORECASE | re.DOTALL,
    )


def _normalize_dtype_label_html(content: str) -> str:
    return re.sub(
        r"<br\s*/?>\s*<label>\s*<b>\s*dtype:\s*</b>\s*([^<]+)\s*</label>",
        r"\ndtype: \1",
        content,
        flags=re.IGNORECASE,
    )


def read_notebook(path: Path) -> NotebookNode:
    """Read a notebook as nbformat v4 and normalize it (missing fields filled in).

    ponytail: nbformat will stop normalizing silently, so every notebook read goes
    through this one helper instead of relying on nbformat's implicit repair.
    """
    import nbformat  # ruff: ignore[import-outside-top-level]
    from nbformat.validator import normalize  # ruff: ignore[import-outside-top-level]

    nb = nbformat.read(str(path), as_version=4)
    _changes, nb = normalize(nb)
    return nb


def convert_ipynb_to_markdown(
    input_path: Path,
    output_path: Path,
    *,
    template_name: str | None = None,
    template_dir: Path | None = None,
) -> None:
    """Convert Jupyter notebook to markdown using nbconvert MarkdownExporter (in-process)."""
    from nbconvert import MarkdownExporter  # ruff: ignore[import-outside-top-level]

    kwargs: dict = {}
    if template_name:
        kwargs["template_name"] = template_name
    if template_dir:
        kwargs["extra_template_basedirs"] = [str(template_dir)]
    exporter = MarkdownExporter(**kwargs)
    try:
        notebook = read_notebook(input_path)
        # Before the export: a markdown cell's pasted figure otherwise reaches
        # the markdown as a raw data URI and is then deleted whole (see helper).
        _mark_markdown_cell_images(notebook)
        content, _resources = exporter.from_notebook_node(
            notebook,
            resources={
                "metadata": {"name": input_path.stem, "path": str(input_path.parent)}
            },
        )
    except Exception as exc:
        msg = f"Failed to convert notebook {input_path}: {exc}"
        raise RuntimeError(msg) from exc
    # Clean base64 images and write the converted markdown directly
    content = _remove_base64_images(content)
    output_path.write_text(content, encoding="utf-8")


def convert_html_to_markdown(input_path: Path, output_path: Path) -> None:
    """Convert HTML to markdown using markitdown (in-process)."""
    from markitdown import MarkItDown, StreamInfo  # ruff: ignore[import-outside-top-level]

    # Canvas text entries may arrive as .txt while containing HTML; tell
    # markitdown the real extension so it picks its HTML converter.
    stream_info = StreamInfo(extension=".html")
    try:
        content = (
            MarkItDown().convert(str(input_path), stream_info=stream_info).text_content
        )
    except Exception as exc:
        msg = f"Failed to convert HTML {input_path} with markitdown: {exc}"
        raise RuntimeError(msg) from exc
    output_path.write_text(content, encoding="utf-8")


def _convert_markdown(input_path: Path, output_path: Path) -> None:
    """Copy markdown file as-is."""
    shutil.copy2(input_path, output_path)


def convert_docx_to_markdown(input_path: Path, output_path: Path) -> None:
    """Convert docx to markdown with firecrawl-anydoc, falling back to markitdown (both in-process)."""
    from markitdown import MarkItDown  # ruff: ignore[import-outside-top-level]

    try:
        content = anydoc.to_markdown(input_path)
    except Exception as anydoc_exc:
        try:
            content = MarkItDown().convert(str(input_path)).text_content
        except Exception as exc:
            msg = (
                f"Failed to convert docx {input_path}: anydoc failed ({anydoc_exc}); "
                f"markitdown failed ({exc})"
            )
            raise RuntimeError(msg) from exc
    output_path.write_text(content, encoding="utf-8")


def convert_pptx_to_markdown(input_path: Path, output_path: Path) -> None:
    """Convert pptx to markdown with firecrawl-anydoc, falling back to markitdown (both in-process)."""
    from markitdown import MarkItDown  # ruff: ignore[import-outside-top-level]

    try:
        content = anydoc.to_markdown(input_path)
    except Exception as anydoc_exc:
        try:
            content = MarkItDown().convert(str(input_path)).text_content
        except Exception as exc:
            msg = (
                f"Failed to convert pptx {input_path}: anydoc failed ({anydoc_exc}); "
                f"markitdown failed ({exc})"
            )
            raise RuntimeError(msg) from exc
    output_path.write_text(content, encoding="utf-8")


def convert_pdf_to_markdown(input_path: Path, output_path: Path) -> None:
    """Convert PDF to markdown with firecrawl-anydoc (in-process); scanned
    pages trigger automatic hosted OCR (Firecrawl Parse)."""
    from markitdown import MarkItDown  # ruff: ignore[import-outside-top-level]

    try:
        # Local parse first; scanned pages raise NeedsOcrError, which anydoc
        # handles internally by re-sending the document to hosted OCR.
        content = anydoc.to_markdown(input_path, ocr="hosted")
    except anydoc.HostedError as exc:
        # A scanned PDF has no text layer, so the markitdown fallback would
        # yield empty/garbage output: surface the OCR failure instead.
        msg = (
            f"Hosted OCR failed for {input_path}: {exc}. "
            "Check FIRECRAWL_API_KEY in .env (or a local FIRECRAWL_API_URL proxy) if it should use Firecrawl OCR."
        )
        raise RuntimeError(msg) from exc
    except Exception as anydoc_exc:
        try:
            content = MarkItDown().convert(str(input_path)).text_content
        except Exception as exc:
            msg = (
                f"Failed to convert pdf {input_path}: anydoc failed ({anydoc_exc}); "
                f"markitdown failed ({exc})"
            )
            raise RuntimeError(msg) from exc
    output_path.write_text(content, encoding="utf-8")
