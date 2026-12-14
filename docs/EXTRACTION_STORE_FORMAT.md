# Extraction store format (version 1)

An extraction store remembers every structured result QuillSift's LLM
extraction produced, keyed by exactly what the model was asked. When the same
request comes again, for example because a page did not change between two
crawls, QuillSift returns the stored result instead of calling the model.

This document is the contract. Readers outside QuillSift should depend on it,
not on QuillSift's Rust types.

## Layout

```
<store>/
  extractions.sqlite        SQLite 3, WAL mode
```

## The cache key

A result may be reused only when the model would receive the same request. The
key therefore hashes the request itself, not a description of it:

```
cache_key = sha256(compact JSON, keys sorted:
  {
    "endpoint":    the LLM base URL, trailing "/" removed,
    "max_tokens":  the output token cap or null,
    "model":       the model name as sent to the provider,
    "provider":    "openai" or "ollama",
    "system":      the full system message (fixed policy + the JSON Schema),
    "temperature": the temperature as a string, shortest form that round-trips
                   a 32-bit float ("0", "0.7"),
    "user":        the full first user message (the fenced page text, after
                   content selection and truncation)
  })
```

Consequences:

- A changed page, schema, model, endpoint, temperature, prompt wording,
  content scope (`main`/`full`) or input limit changes the key, so the model
  is asked again. No version number has to be bumped by hand.
- The same text on two different pages shares one result. Each use is still
  recorded separately (see `observations`).
- `max_attempts` is not part of the key: it only bounds repairs of invalid
  output, and only results that validated against the schema are stored.

## Tables

### `meta`

| column | type | meaning |
|---|---|---|
| `key` | TEXT PK | `format_version` |
| `value` | TEXT | `1` |

### `extractions` — one row per model call that produced a valid result

Rows are never changed or deleted. A forced refresh adds a new row with the
same `cache_key`; the newest row for a key is the one reused.

| column | type | meaning |
|---|---|---|
| `extraction_id` | TEXT PK | `ex_` followed by 24 hex characters |
| `cache_key` | TEXT | see above |
| `created_at_ms` | INTEGER | Unix ms |
| `provider`, `model`, `endpoint` | TEXT | as in the key |
| `temperature` | TEXT | as in the key |
| `max_tokens` | INTEGER NULL | |
| `schema_sha256` | TEXT | SHA-256 of the schema as compact JSON, sorted keys (as in provenance) |
| `input_sha256` | TEXT | SHA-256 of the page text given to the extractor, before truncation |
| `extractor` | TEXT | `quillsift/<version>` that made the call |
| `data_json` | TEXT | the validated result, compact JSON |

### `observations` — one row per extraction call that used the store

| column | type | meaning |
|---|---|---|
| `observed_at_ms` | INTEGER | Unix ms |
| `page_url` | TEXT | the page the result is for (provenance `source_url`) |
| `extraction_id` | TEXT | → `extractions` |
| `reused` | INTEGER | 1 if the stored result was returned without calling the model |
| `content_sha256` | TEXT | SHA-256 of the page HTML (provenance `content_sha256`) |
| `source_ref` | TEXT NULL | where the page came from, e.g. `mudfish:<run_id>` for `extract_changed` |

`observations` is the history of what QuillSift said about each page over
time; comparing extraction results builds on it.

## Provenance

With `provenance=True`, results that went through a store carry three more
fields under `provenance.llm`:

| field | meaning |
|---|---|
| `extraction_id` | the stored result returned |
| `extracted_at_ms` | when the model produced it |
| `reused` | `true` when no model call was made for this request (omitted when false) |

The rest of the provenance (`source_url`, `content_sha256`, fetch time and
status) describes the page in this call, not the one the result was first
produced for.

## Reading MudFish snapshot stores

`extract_changed` reads a MudFish snapshot store (MudFish's
`docs/SNAPSHOT_FORMAT.md`, version 1) read-only. For the chosen run it takes
each snapshot whose state is `ok` (`not_modified`, or `fetched` with status
200–299) and whose content type is HTML. It reads the stored body (the
rendered DOM when there is one), and extracts through the extraction store.
Pages whose text did not change produce the same request and are answered
from the store. Other snapshots are reported as skipped, with the reason:

| reason | snapshot |
|---|---|
| `gone` | status 404 or 410 |
| `unavailable` | other statuses, `fetch_error`, `host_unavailable` |
| `blocked` | `robots_disallowed` |
| `not_html` | `ok`, but not an HTML content type |
| `purged` | `ok`, but its body was purged from the snapshot store |
| `not_observed` | an outcome this version does not know |

Results for skipped pages from earlier runs are no longer current; they stay
in the store as history.
