# quillsift

Python bindings for [QuillSift](../QuillSift): a
Rust-native, self-hosted scraping engine with a deterministic (LLM-free) path,
a legacy bounded crawler and schema-validated LLM extraction.

> QuillSift was previously published as `scrapeowl`. That package is superseded
> by `quillsift`; the API is otherwise the same.

```bash
pip install quillsift
```

```python
import quillsift

# Local HTML, no network:
markdown = quillsift.parse_html("<h1>Hello</h1>", base_url="https://example.com/")

markdown = quillsift.fetch("https://example.com")
data = quillsift.fetch("https://example.com", format="json")

# Main content by default; content="full" keeps the whole page.
everything = quillsift.fetch("https://example.com", content="full")

schema = {
    "type": "object",
    "required": ["title"],
    "properties": {"title": {"type": "string"}},
}
result = quillsift.extract(
    "https://example.com",
    schema,
    model="gpt-4o-mini",  # reads OPENAI_API_KEY by default
)

report = quillsift.crawl(
    "https://example.com",
    max_depth=2,
    max_pages=25,
    respect_robots=True,
)
for page in report["pages"]:
    print(page["url"], page["content"]["metadata"]["title"])
```

`fetch` never needs an LLM or credentials. `crawl` is a legacy fallback: it is
breadth-first, same-origin by default, deduplicates URLs and returns per-page
failures without aborting the job, but new crawling and JavaScript-rendering
work should use [MudFish](https://pypi.org/project/mudfish/). `extract` supports
`provider="openai"`
(`OpenAI`-compatible `/chat/completions`) and `provider="ollama"` (`/api/chat`);
output must parse as JSON and validate against the schema, with bounded repair.
`extract_html(html, schema, page_url=..., model=...)` does the same for HTML you
already have (for example `page.html` from a MudFish crawl with
`include_html=True`) and fetches nothing.

Re-extract only what changed: pass `cache="./extractions"` to `extract` or
`extract_html` and a result is reused whenever the model would receive the
same request (page text, schema, model, endpoint, settings). With a MudFish
snapshot store, `extract_changed("./snaps", schema, cache="./extractions",
model=...)` extracts every page of the latest crawl and calls the model only
for pages whose input changed; each page comes back `extracted`, `reused`,
`failed` or `skipped` (with a reason such as `gone`). `refresh=True` asks the
model anyway. `purge_extractions(cache, url)` erases a page from the store
(nothing is kept for it afterwards), and pages purged in MudFish are erased
by the next `extract_changed`.

`diff_extractions("./snaps", cache="./extractions")` compares two runs'
results field by field (JSON Pointer paths with before/after) and says why
each page's result differs: `page`, `text_extraction`, `schema`, `model`,
`settings`, `prompt` or `rerun`. `extraction_history(cache, url)` shows one
page's results over time.

Provenance: `fetch(..., format="json")` and crawled pages include a
`provenance` dict (`source_url`, `fetched_at_ms`, `http_status`,
`content_sha256`, `extractor`). `extract(..., provenance=True)` returns
`{"data": ..., "provenance": ...}` with the provider, model and schema hash
added under `llm`. For `extract_html`, `fetched_at_ms` and `http_status` appear
only when you pass them. With `cache=`, `llm` also carries `extraction_id`,
`extracted_at_ms` and `reused`.

Security defaults: private/loopback destinations are refused unless
`allow_private=True` (needed for a local Ollama endpoint), redirects and
response sizes are bounded, and API keys are read from environment variables or
provider headers, never embedded in URLs.

Apache-2.0. Not affiliated with ScrapeGraphAI.
