"""QuillSift: deterministic scraping and schema-validated LLM extraction."""

from ._quillsift import (
    __version__,
    crawl,
    extract,
    extract_changed,
    purge_extractions,
    extraction_history,
    diff_extractions,
    extract_html,
    fetch,
    parse_html,
)

__all__ = [
    "__version__",
    "crawl",
    "extract",
    "extract_changed",
    "purge_extractions",
    "extraction_history",
    "diff_extractions",
    "extract_html",
    "fetch",
    "parse_html",
]
