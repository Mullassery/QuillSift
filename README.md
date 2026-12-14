<p align="center">
  <img src="docs/assets/quillsift-banner.svg" alt="QuillSift — self-hosted web scraping for AI, written in Rust" width="100%" />
</p>

<div align="center">

# QuillSift

**Self-hosted web scraping for AI, written in Rust.**

Deterministic HTML → Markdown, text, links and JSON by default.
Optional schema-validated LLM extraction with OpenAI-compatible APIs or Ollama.
No browser. No paid scraping API. No vendor lock-in.

[![CI](../QuillSift/actions/workflows/ci.yml/badge.svg)](../QuillSift/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/quillsift.svg)](https://pypi.org/project/quillsift/)
[![Python](https://img.shields.io/pypi/pyversions/quillsift.svg)](https://pypi.org/project/quillsift/)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)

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

`text` and `markdown` cover the page's **main content** by default: a
Readability-style extractor drops navigation, sidebars, related-story lists
and cookie notices. Pages without a dominant block of prose (listings,
forums, link aggregators) fall back to the largest `<article>`/`<main>`
container, then the whole page. Pass `content="full"` (CLI: `--content full`)
for the whole page. `links`, `images` and `metadata` always cover the whole
page.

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

Tools: `quillsift_fetch`, `quillsift_parse_html`, `quillsift_extract`,
`quillsift_extract_html` and `quillsift_crawl`. They call the same guarded bindings as the library, so SSRF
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

Already have the page, for example from a MudFish crawl with
`include_html=True`? `extract_html` runs the same extraction on that HTML and
fetches nothing. `page_url` is the page's address; `base_url` is still the
LLM endpoint:

```python
for page in mudfish.crawl("https://example.com", depth=1, include_html=True):
    if page.html is None:
        continue
    result = quillsift.extract_html(
        page.html,
        schema,
        page_url=page.final_url,
        model="gpt-4o-mini",
        provenance=True,
        fetched_at_ms=page.provenance.fetched_at_ms,  # optional: carry the
        http_status=page.status_code,                 # crawler's fetch facts
    )
```

### Re-extracting only what changed

LLM calls are the expensive part of watching a site over time. Give `extract`
or `extract_html` an extraction store with `cache=` and QuillSift remembers
every validated result, keyed by the exact request the model received: page
text, schema, model, endpoint, temperature and prompt. The same request again
is answered from the store, with no model call:

```python
result = quillsift.extract_html(page.html, schema, page_url=page.final_url,
                                model="gpt-4o-mini", cache="./extractions")
```

With MudFish's snapshot store, `extract_changed` does this for a whole crawl.
It reads the pages MudFish stored (no fetching) and calls the model only for
pages whose input changed:

```python
mudfish.crawl("https://example.com", depth=2, snapshot_store="./snaps")   # weekly
run = quillsift.extract_changed("./snaps", schema, cache="./extractions",
                                model="gpt-4o-mini")
run["summary"]   # {"extracted": 125, "reused": 4875, "failed": 0, "skipped": 12}
for page in run["pages"]:
    page["url"], page["status"], page.get("data")
```

- **`status`:** `extracted` (model called), `reused` (stored result),
  `failed` (with `error`), or `skipped` (with `reason`: `gone`,
  `unavailable`, `blocked`, `not_html`, `purged`, `not_observed`). A skipped
  page's earlier results are no longer current.
- **No change logic to maintain.** A new schema, model, prompt, content scope
  or input limit changes the request, so the model is asked again.
  Markup-only changes to a page do not change its text, so they do not.
- **Forcing a re-run:** `refresh=True` (CLI `--refresh`) asks the model anyway
  and stores the new result.
- **History:** every result and every use is kept (nothing is overwritten),
  which is the basis for comparing extractions over time.
- **Erasure:** `quillsift.purge_extractions("./extractions", url)` (CLI
  `purge-extractions --cache DIR URL...`) deletes everything stored about a
  page, overwriting it on disk, and keeps nothing for that URL afterwards.
  A page purged in MudFish (`mudfish snapshot purge`) is purged from the
  extraction store by the next `extract_changed`; `run["purged"]` lists them.
- **Choosing the run:** `run=` takes a MudFish run id, a unique prefix of one,
  `"latest"` (default) or `"previous"`; `concurrency=` bounds simultaneous
  model calls.

Then see what changed in the extracted data, and why:

```python
d = quillsift.diff_extractions("./snaps", cache="./extractions")  # previous vs latest
d["summary"]  # {"changed": 3, "added": 1, "removed": 1, "unchanged": 4870,
              #  "changed_by": {"page": 2, "model": 1}}
for page in d["pages"]:
    page["url"], page["change"], page.get("causes"), page.get("fields")
    # "https://example.com/p/42", "changed", ["page"],
    # [{"path": "/price", "change": "changed", "before": 10, "after": 12}]
```

- **Why it changed:** `causes` separates `page` (the site changed) from
  `text_extraction` (same HTML, different content scope), `schema`, `model`,
  `settings`, `prompt` and `rerun`. Switching models across a whole site no
  longer looks like the whole site changed.
- **Pages with a result on one side only:** these are `added` or `removed`,
  with a `reason` such as `gone` or `not_in_run`.
- **One page's whole history:** `quillsift.extraction_history("./extractions",
  url)` lists every stored result, oldest first, each compared with the one
  before.

The store format, including the exact cache key, is specified in
[docs/EXTRACTION_STORE_FORMAT.md](docs/EXTRACTION_STORE_FORMAT.md).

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

# Extract from a saved page instead of fetching it; the URL is the page's address.
OPENAI_API_KEY=... quillsift extract https://example.com/page \
  --html-file page.html --schema schema.json --model gpt-4o-mini

# Reuse stored results for unchanged requests (--refresh to ask anyway).
OPENAI_API_KEY=... quillsift extract https://example.com --schema schema.json \
  --model gpt-4o-mini --cache ./extractions

# Every page of the latest MudFish snapshot run; one JSON line per page,
# then a summary line. Only changed pages reach the model.
OPENAI_API_KEY=... quillsift extract-changed --snapshots ./snaps \
  --cache ./extractions --schema schema.json --model gpt-4o-mini

# What changed in the extracted data between the last two runs, and why.
quillsift diff-extractions --snapshots ./snaps --cache ./extractions

# Every stored result for one page (JSON lines).
quillsift extraction-history --cache ./extractions https://example.com/p/42

# Erasure request: delete everything stored about a page.
quillsift purge-extractions --cache ./extractions https://example.com/person
```

Extraction receives the deterministic visible text, not raw HTML. The output must
parse as JSON and validate against the supplied schema. The system policy is
fixed; document content is fenced and cannot change it.

## What you get

| Capability | Details |
| --- | --- |
| Deterministic extraction | Title and metadata, main-content text and Markdown (Readability-style, with fallbacks), links and images |
| Guarded fetching | SSRF address classification, redirect limits, response-size caps, timeouts, rustls |
| Legacy crawling | Breadth-first fallback with depth/page/concurrency caps, `robots.txt`, delay and deduplication; new crawl work belongs in MudFish |
| Graph execution | Typed DAG, bounded concurrency, deadlines, cancellation, retries, failure isolation |
| LLM extraction | OpenAI-compatible `/chat/completions` and Ollama `/api/chat`; no provider lock-in |
| Provenance | Source URL, fetch time, status, content SHA-256, extractor version; model and schema hash for LLM output |
| Change-aware extraction | An extraction store reuses results for unchanged requests; `extract_changed` re-extracts only the changed pages of a MudFish crawl |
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
- `extract_html(..., provenance=True)` (CLI: `extract --html-file`) records
  `page_url` as `source_url` and hashes the HTML as given. `fetched_at_ms` and
  `http_status` appear only when you pass them; QuillSift did not fetch the page.
  For a MudFish page fetched over plain HTTP, `content_sha256` matches MudFish's.
- With an extraction store (`cache=`, `extract_changed`), `llm` also has
  `extraction_id`, `extracted_at_ms` (when the model produced the result) and
  `reused: true` when no model call was made. The other fields describe the
  page in this call.
- `extract_changed` records each MudFish page's URL after redirects as
  `source_url`, its crawl time as `fetched_at_ms` and its status (304 when
  MudFish revalidated it) as `http_status`.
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
