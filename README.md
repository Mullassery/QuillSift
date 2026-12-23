<p align="center">
  <img src="docs/assets/quillsift-banner.svg" alt="QuillSift — self-hosted web scraping for AI, written in Rust" width="100%" />
</p>

<div align="center">

# QuillSift

**Self-hosted web scraping for AI, written in Rust.**

Deterministic HTML → Markdown, text, links and JSON by default.
Optional schema-validated LLM extraction with OpenAI-compatible APIs or Ollama.
No browser. No paid scraping API. No vendor lock-in.

<!-- badges:start -->
[![PyPI Version](https://img.shields.io/pypi/v/quillsift?logo=pypi&logoColor=white)](https://pypi.org/project/quillsift/)
[![PyPI Downloads](https://img.shields.io/pypi/dm/quillsift?label=downloads%2Fmonth&logo=pypi&logoColor=white)](https://pypistats.org/packages/quillsift)
[![Python Versions](https://img.shields.io/badge/python-3.9%2B-blue?logo=python&logoColor=white)](https://pypi.org/project/quillsift/)
[![License](https://img.shields.io/github/license/Mullassery/QuillSift)](https://github.com/Mullassery/QuillSift/blob/main/LICENSE)

[![CI](https://github.com/Mullassery/QuillSift/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Mullassery/QuillSift/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)

[![GitHub Stars](https://img.shields.io/github/stars/Mullassery/QuillSift?style=social)](https://github.com/Mullassery/QuillSift/stargazers)
[![GitHub Forks](https://img.shields.io/github/forks/Mullassery/QuillSift?style=social)](https://github.com/Mullassery/QuillSift/forks)
[![Last Commit](https://img.shields.io/github/last-commit/Mullassery/QuillSift)](https://github.com/Mullassery/QuillSift/commits/main)
[![Open Issues](https://img.shields.io/github/issues/Mullassery/QuillSift)](https://github.com/Mullassery/QuillSift/issues)
<!-- badges:end -->

[Python](#python) · [CLI](#cli) · [How it works](#how-it-works) · [Security](#security) · [Status](#status-and-roadmap) · [Contributing](#contributing)

</div>

---

> **Status: alpha.** Deterministic fetch/parse, the bounded graph executor, LLM
> extraction, the `quillsift` CLI and PyPI Python bindings are implemented and
> tested. The built-in crawler is a legacy compatibility fallback; new crawling
> and JavaScript-rendering work belongs in [MudFish](../MudFish).
> Search providers and a REST API are on the roadmap. A local
> FastMCP-based MCP server now ships via the optional `mcp` extra. Nothing
> here is a claim of production readiness.

> **Renamed:** QuillSift was previously published as ScrapeOwl. The former name
> conflicted with an existing commercial scraping API; the `scrapeowl` package
> is superseded by `quillsift`. `scrapeowl` 0.2.3 is a deprecation shim that
> re-exports `quillsift` and emits an import warning.

## Why QuillSift

Most scraping stacks force a trade-off: use a browser and pay the CPU/RAM bill,
send every URL to a hosted API, or hand-roll HTML parsing and SSRF protection.

QuillSift takes a different path:

- **Deterministic first.** Fetch, parse and extract clean content with no LLM,
  no browser, no credentials and no per-request cost.
- **Typed and bounded.** The graph engine has explicit deadlines, cancellation,
  retries, concurrency limits and failure isolation. The legacy crawler retains
  page, depth, concurrency and politeness limits; MudFish is the supported path
  for new crawling work.
- **Secure by default.** Private and loopback destinations are refused unless
  you explicitly opt in. Redirects, response size and time are capped. Downloaded
  content is never executed.
- **LLM optional.** When you do want structured data, send the cleaned visible
  text to an OpenAI-compatible endpoint or a local Ollama model, and validate the
  result against a JSON Schema with bounded repair.
- **Rust + Python.** A single guarded engine is exposed through a CLI and PyO3
  bindings. Blocking Python calls release the GIL.

## Install

Python 3.9+:

```bash
pip install quillsift
```

CLI from source (Rust stable):

```bash
git clone ../QuillSift
cd QuillSift
cargo install --path crates/quillsift-cli
```

## Quick start

### Python

```python
import quillsift

# Deterministic path: no LLM, no API key.
markdown = quillsift.fetch("https://example.com")
page = quillsift.fetch("https://example.com", format="json")

print(markdown)
print(page["metadata"]["title"])
print(page["links"][:3])
```

`format` accepts `"markdown"`, `"text"` or `"json"`. The JSON form returns
`url`, `text`, `markdown`, `links`, `images` and `metadata`.

Already have the HTML (a local file, a test fixture, or content fetched by
another tool)? Parse it with no network access:

```python
html = open("page.html", encoding="utf-8").read()
markdown = quillsift.parse_html(html, base_url="https://example.com/page")
page = quillsift.parse_html(html, base_url="https://example.com/page", format="json")
```

### MCP server

Expose the same tools to MCP clients (Claude Code, Cursor, etc.):

```bash
pip install "quillsift[mcp]"
quillsift-mcp
```

Tools: `quillsift_fetch`, `quillsift_parse_html`, `quillsift_extract`, and
`quillsift_crawl`. They call the same guarded bindings as the library, so SSRF
policy and schema validation are unchanged.

### Bounded crawl (legacy)

QuillSift's built-in crawler remains for API and CLI compatibility with bug
fixes only. For new crawling, politeness controls, resumable state or
headless-Chrome rendering, use **MudFish** instead of adding crawl features
here.

```python
import quillsift

report = quillsift.crawl(
    "https://example.com",
    max_depth=2,
    max_pages=25,
    same_origin=True,
    respect_robots=True,
    crawl_delay_ms=250,
)
for page in report["pages"]:
    print(page["url"], page["content"]["metadata"]["title"])
```

The crawler is breadth-first and deduplicates URLs. Per-page failures are
returned in `report["failures"]`; they do not abort the job. `report["truncated"]`
is true when a page limit stopped discovery.

### Crawling and rendering with MudFish

MudFish is the supported crawler and optional browser-rendering layer:

```bash
pip install mudfish
```

```python
import mudfish

result = mudfish.crawl(
    "https://example.com",
    depth=2,
    max_urls=25,
    render_js=False,  # opt in to headless Chrome only when needed
)
for page in result:
    print(page.status_code, page.url, page.title)
```

Use MudFish to discover URLs and crawl safely, then use QuillSift's `fetch` or
`extract` for clean content and schema-validated structured extraction. QuillSift
itself still does not execute JavaScript.

### Structured extraction with a JSON Schema

```python
import quillsift

schema = {
    "type": "object",
    "required": ["title", "summary"],
    "properties": {
        "title": {"type": "string"},
        "summary": {"type": "string"},
        "topics": {"type": "array", "items": {"type": "string"}},
    },
}

result = quillsift.extract(
    "https://example.com",
    schema,
    model="gpt-4o-mini",  # reads OPENAI_API_KEY
)
print(result["title"], result["topics"])
```

Local models never need a paid key:

```python
result = quillsift.extract(
    "https://example.com",
    schema,
    provider="ollama",
    base_url="http://localhost:11434",
    model="llama3",
    allow_private=True,  # loopback requires an explicit opt-in
)
```

### CLI

```bash
# Deterministic path: no LLM, no credentials.
quillsift fetch https://example.com --format markdown

# Legacy bounded crawl: same-origin by default, robots.txt honored.
# Prefer MudFish for new crawling and JS-rendered pages.
quillsift crawl https://example.com --max-depth 2 --max-pages 25 --format json

# Schema-validated extraction. The key comes from the environment, never argv.
OPENAI_API_KEY=... quillsift extract https://example.com \
  --schema schema.json --model gpt-4o-mini

# Local Ollama.
quillsift extract http://localhost:8080/ \
  --provider ollama --base-url http://localhost:11434 \
  --model llama3 --schema schema.json --allow-private
```

Extraction receives the deterministic visible text, not raw HTML. The output must
parse as JSON and validate against the supplied schema. The system policy is
fixed; document content is fenced and cannot change it.

## What you get

| Capability | Details |
| --- | --- |
| Deterministic extraction | Title and metadata, visible text, Markdown, links and images |
| Guarded fetching | SSRF address classification, redirect limits, response-size caps, timeouts, rustls |
| Legacy crawling | Breadth-first fallback with depth/page/concurrency caps, `robots.txt`, delay and deduplication; new crawl work belongs in MudFish |
| Graph execution | Typed DAG, bounded concurrency, deadlines, cancellation, retries, failure isolation |
| LLM extraction | OpenAI-compatible `/chat/completions` and Ollama `/api/chat`; no provider lock-in |
| Provenance | Source URL, fetch time, status, content SHA-256, extractor version; model and schema hash for LLM output |
| Schema validation | JSON Schema validation with a bounded repair budget and explicit errors |
| Interfaces | `quillsift` CLI and `quillsift` Python package (PyO3, GIL released) |
| Foundations | Rust workspace, `#![forbid(unsafe_code)]` core crates, Apache-2.0 |

## Provenance

Fetched content says where it came from, so a warehouse row, a CRM field or a
model input can be traced back to its page.

- `fetch(..., format="json")`, the CLI `fetch --format json` and every crawled
  page carry a `provenance` object: `source_url` (after redirects),
  `fetched_at_ms`, `http_status`, `content_sha256` of the fetched body, and
  `extractor` (`quillsift/<version>`).
- `extract(..., provenance=True)` (CLI: `extract --provenance`) returns
  `{"data": ..., "provenance": ...}`; its provenance adds `llm` with the
  `provider`, `model` and `schema_sha256` (compact JSON, sorted keys).
- `parse_html` output has no provenance: QuillSift did not fetch that HTML.

Provenance records facts about the fetch. It does not check the site's terms
or licence, and QuillSift's `fetch` does not read `robots.txt` (the legacy
crawler and MudFish do).

## Place in the Mullassery MarTech stack

QuillSift turns a page into clean, structured output: `text`, `markdown`, `links`,
`images` and `metadata` (with the page `title`). In the stack it is the content-extraction step for enrichment and content
audits; it does not collect events, audit tags or write to a CRM.

- **Tag audits belong to PyTagManager.** QuillSift output deliberately drops
  `<script>` content and has no tag or container ids, so it cannot tell you which tags
  a page fires.
- **Crawling belongs to MudFish.** Discover and render URLs with MudFish, then extract
  each page with QuillSift.
- **Getting results into the CRM:** write the extracted fields to a warehouse table
  and activate them with PyReverseETL. PyReverseETL's Squid-CRM destination only forwards
  `name` and `domain` for companies, so anything richer (page text, metadata beyond the title) needs a
  Squid-CRM custom object or a `webhook` destination until that allowlist grows.

## How it works

```mermaid
flowchart LR
    URL[URL] --> Fetch["quillsift-fetch<br/>SSRF guard · limits"]
    Fetch --> HTML["quillsift-html<br/>deterministic parse"]
    HTML --> Out["Markdown · text · links · images · metadata"]
    HTML --> Text["cleaned visible text"]
    Crawl["quillsift-crawl<br/>legacy bounded BFS"] -. discovers .-> Fetch
    Text --> Extract["quillsift-extract<br/>JSON Schema"]
    Extract <--> LLM["quillsift-llm<br/>OpenAI-compatible / Ollama"]
    Extract --> JSON["validated JSON"]
    Graph["quillsift-graph<br/>bounded DAG"] -. orchestrates .-> Fetch
    Graph -. orchestrates .-> Extract
```

The workspace is intentionally split so the deterministic path stays small:

| Crate | Responsibility |
| --- | --- |
| `quillsift-core` | Types, errors, fetch/retry/crawl policies, SSRF address classes |
| `quillsift-fetch` | Guarded HTTP client with redirect, size and timeout limits |
| `quillsift-html` | Metadata, text, Markdown, links and images |
| `quillsift-crawl` | Legacy bounded breadth-first crawler kept for compatibility; MudFish owns new crawl/browser work |
| `quillsift-graph` | Bounded DAG executor with deadlines, cancellation and retries |
| `quillsift-llm` | OpenAI-compatible and Ollama chat adapters |
| `quillsift-extract` | Schema-validated extraction with bounded repair |
| `quillsift-cli` | The `quillsift` binary |
| `quillsift-python` | PyO3 bindings published as `quillsift` on PyPI |

## Security

Scraping arbitrary URLs is an SSRF problem before it is a parsing problem.
QuillSift treats it that way:

- Private, loopback and link-local destinations are **denied by default**.
  `allow_private=True` / `--allow-private` is an explicit, documented opt-in for
  trusted deployments and local model endpoints.
- Redirects, response-body size and wall-clock time are bounded.
- HTML is parsed as data. No JavaScript is executed and no downloaded content is
  run.
- Provider credentials are read from environment variables or headers, never
  embedded in URLs or accepted as CLI arguments.
- Extraction input is deterministic visible text. The system prompt is fixed,
  document text is fenced, and output must validate against your schema.

The threat model and planned mitigations are documented in
[`docs/SECURITY_THREAT_MODEL.md`](./docs/SECURITY_THREAT_MODEL.md).

## When QuillSift is the right fit

| You need | QuillSift today |
| --- | --- |
| Clean content without a headless browser | Yes |
| SSRF-safe fetching with hard limits | Yes |
| Local or hosted LLM extraction into a schema | Yes |
| A CLI or Python package over one engine | Yes |
| Bounded, same-origin, robots-aware crawling | Legacy fallback; MudFish preferred |
| Search-provider fan-out | Roadmap |
| JavaScript-rendered pages | Use MudFish `render_js`; not built into QuillSift |
| REST API | Roadmap |
| MCP server | `pip install "quillsift[mcp]"`; run `quillsift-mcp` |

## Status and roadmap

- [x] **M0** — Rust workspace, core types, CI
- [x] **M1** — deterministic fetch and HTML extraction
- [x] **M2** — typed, bounded DAG execution engine
- [x] **M3** — LLM extraction, CLI and Python wheel
- [x] **M4a** — bounded crawl (legacy fallback; compatibility fixes only)
- [ ] **M4b** — pluggable search providers
- [ ] **M5** — superseded by MudFish; no browser engine planned in QuillSift
- [x] **M6a** — MCP server (`quillsift-mcp`, `quillsift[mcp]`)
- [ ] **M6b** — REST API
- [ ] **M7** — hardening and benchmarks
- [ ] **M8** — documentation and release

Design details and acceptance criteria live in
[`docs/RUST_ARCHITECTURE.md`](./docs/RUST_ARCHITECTURE.md); feature goals are
tracked in [`docs/FEATURE_PARITY_MATRIX.md`](./docs/FEATURE_PARITY_MATRIX.md).

## What is tested

**Well**: automated tests run the real code, including failures, against the real database or service it needs. **Partly**: only some paths are tested, or a local stand-in replaces the outside service. **No**: no automated test runs it. Try anything not marked **Well** with your own setup before you rely on it.

| Area | Tested | How | Not tested |
|---|---|---|---|
| Fetching, blocked addresses, limits | **Well** | Rust tests with a real local server | No known gap |
| Text, Markdown and metadata | **Well** | Rust tests with sample pages | Pages that need JavaScript |
| Running steps as a graph | **Well** | Rust tests, including stops and failures | No known gap |
| Extraction with a language model | **Partly** | A local stand-in | Real models, and how correct the result is |
| Crawling | **Partly** | A small local site | Large sites |
| Python package and MCP server | **Partly** | One short check | No known gap |

Last checked: 2026-12-23.

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo deny check
cargo audit
```

Python wheel smoke test:

```bash
cd crates/quillsift-python
maturin build --release --out dist
pip install dist/*.whl
python tests/smoke.py
```

## Contributing

Issues and pull requests are welcome. Good starting points:

- New deterministic extractors (tables, feeds, JSON-LD, readability heuristics)
- More provider adapters behind the existing `quillsift-llm` interface
- Fuzz/property tests for the HTML and URL parsers
- Documentation, examples and benchmarks

If QuillSift saves you a browser or a paid API call, **star the repo** — it helps
other people find it.

## License and attribution

Apache-2.0 — see [`LICENSE`](./LICENSE).

QuillSift is an independent, clean-room implementation inspired by the public API
concepts of [ScrapeGraphAI](https://github.com/ScrapeGraphAI/Scrapegraph-ai). It
is **not affiliated with, endorsed by, or derived from** the ScrapeGraphAI source
code. Upstream attribution is recorded in [`NOTICE.md`](./NOTICE.md).
