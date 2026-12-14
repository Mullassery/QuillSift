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

### `purged_pages` — pages erased from the store

| column | type | meaning |
|---|---|---|
| `page_url` | TEXT PRIMARY KEY | the purged page, in the same form as `observations.page_url` |
| `purged_at_ms` | INTEGER | when it was first purged |

Writers must open the database with `PRAGMA secure_delete = ON`.

## Comparing results over time

A reader joins `observations` with `extractions` to get every result used
for a page (`extraction_history`) or for a MudFish run (`source_ref =
'mudfish:<run_id>'`, `diff_extractions`). Two results are compared in two
ways.

**Fields.** The `data` values are compared as JSON:
- Objects are compared key by key.
- Arrays of equal length are compared position by position.
- When an array's length changed, items are matched by value, so inserting
  one item is one `added` field. The index is the item's position in the side
  it appears in.
- Numbers compare by value (`10` equals `10.0`).

Each differing field is reported with its JSON Pointer (RFC 6901) `path`,
`change` (`added`, `removed` or `changed`), and `before`/`after`.

**Causes.** When the two results are different stored rows, the rows and their
observations say what differs in how each was produced. Each rule below adds a
cause when it applies:

| cause | rule |
|---|---|
| `page` | `input_sha256` differs and the observations' `content_sha256` differs |
| `text_extraction` | `input_sha256` differs but `content_sha256` is the same: a different content scope, or QuillSift's HTML-to-text changed |
| `schema` | `schema_sha256` differs |
| `model` | `provider`, `model` or `endpoint` differs |
| `settings` | `temperature` or `max_tokens` differs |
| `prompt` | none of the above, but `cache_key` differs: the prompt wording (another QuillSift version) or the input limit |
| `rerun` | none of the above and the same `cache_key`: the request was answered again (`refresh`) |

The same stored row on both sides has no causes. A page change that only
touches markup leaves the text, and so the request, unchanged; it is answered
from the store and has no causes.

**Runs.** `diff_extractions` takes the latest observation of each page in
each run. Pages are matched through the snapshot store: a snapshot's URL after
redirects, parsed and serialized, is its `page_url`. A page with a result on
one side only is `added` or `removed`, with the reason the other side has
none: `not_in_run`, a snapshot skip reason, or `no_result` (the page could
have been extracted, but extraction failed or the page was purged from the
extraction store). Comparing a run with no observations, or with results for
more than one schema hash and no schema given, is an error.

## Purging a page

An erasure request for a page (`purge_extractions`, CLI `purge-extractions`)
runs in one transaction:

1. Collect the `cache_key`s of every extraction observed for the page.
2. Delete the page's observations.
3. For each of those keys, delete every extraction row that no remaining
   observation references. This covers rows that a refresh replaced and rows
   that were never observed. A row still observed for another page (that page
   has identical text) is kept and counted as shared.
4. Insert the page into `purged_pages`. Purging a page the store has never
   seen only records this row.

Afterwards the writer runs `PRAGMA wal_checkpoint(TRUNCATE)`. With
`secure_delete`, the deleted rows are then overwritten in the database file
and the write-ahead log is emptied. When another connection is reading, the
checkpoint cannot finish (reported as `wal_checkpointed: false`); the next
purge or checkpoint completes it.

A purged page is a tombstone. Writers must not store, observe or reuse
results for a URL in `purged_pages`: the page is still extracted on request,
but nothing about it is kept. The URL itself stays, so that the erasure
holds. Page URLs are compared in their parsed and serialized form
(`https://E.com` becomes `https://e.com/`).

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
| `purged` | the page is purged in the snapshot store (`pages.purged_at_ms` set), whatever the outcome; checked first, because a purged page's body may still be stored when an unpurged page has identical content |
| `not_observed` | an outcome this version does not know |

Results for skipped pages from earlier runs are no longer current; they stay
in the store as history, except for purged pages.

### Erasure carries over

Before extracting, `extract_changed` purges from the extraction store every
page of the snapshot store whose `pages.purged_at_ms` is set, in any run. It
purges the page's `url` and every distinct `final_url` of its snapshots,
because the extraction store records pages under their URL after redirects.
URLs already in `purged_pages` are not purged again. The result's `purged`
list holds one purge report per URL purged by that call. This always happens;
an erasure made in MudFish needs no extra step in QuillSift.
