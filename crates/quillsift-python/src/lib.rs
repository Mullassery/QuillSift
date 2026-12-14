//! Python bindings for `QuillSift`.
//!
//! The module exposes synchronous, blocking functions that release the GIL
//! while doing network I/O. All fetching goes through the same SSRF-guarded
//! client and schema-validated extractor as the CLI.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use http::HeaderValue;
use pyo3::exceptions::{PyPermissionError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use serde_json::Value;
use url::Url;

use quillsift_core::{
    sha256_hex, CrawlPolicy, ErrorKind, Extracted, Extractor, FetchPolicy, LlmProvenance,
    Provenance, ScrapeError,
};
use quillsift_crawl::Crawler;
use quillsift_extract::{ExtractionConfig, LlmExtractor};
use quillsift_fetch::Fetcher;
use quillsift_html::{ContentScope, StructuralExtractor};
use quillsift_llm::{build_provider, ChatModel, ProviderConfig, ProviderKind};
use quillsift_store::{
    diff_runs, extract_cached, extract_run, history, schema_sha256, CacheUse, ExtractionStore,
    PageRef, RequestIdentity, RunDiffOptions, RunOptions,
};

const MAX_SCHEMA_BYTES: usize = 256 * 1024;

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("failed to create Tokio runtime")
    })
}

fn policy(allow_private: bool) -> FetchPolicy {
    FetchPolicy {
        allow_private_networks: allow_private,
        ..FetchPolicy::default()
    }
}

fn to_pyerr(err: ScrapeError) -> PyErr {
    let message = err.to_string();
    match err.kind() {
        ErrorKind::Configuration | ErrorKind::Parse => PyValueError::new_err(message),
        ErrorKind::Blocked => PyPermissionError::new_err(message),
        _ => PyRuntimeError::new_err(message),
    }
}

fn extractor(content: &str) -> PyResult<StructuralExtractor> {
    let scope = content.parse::<ContentScope>().map_err(to_pyerr)?;
    Ok(StructuralExtractor::with_scope(scope))
}

fn json_to_py(py: Python<'_>, value: &Value) -> PyResult<Py<PyAny>> {
    let text = serde_json::to_string(value)
        .map_err(|err| PyRuntimeError::new_err(format!("failed to encode JSON: {err}")))?;
    Ok(py.import("json")?.call_method1("loads", (text,))?.unbind())
}

fn parse_schema(py: Python<'_>, schema: &Bound<'_, PyAny>) -> PyResult<Value> {
    let text = if let Ok(text) = schema.extract::<String>() {
        text
    } else {
        py.import("json")?
            .call_method1("dumps", (schema,))?
            .extract::<String>()?
    };
    if text.len() > MAX_SCHEMA_BYTES {
        return Err(PyValueError::new_err(format!(
            "schema exceeds {MAX_SCHEMA_BYTES} bytes"
        )));
    }
    serde_json::from_str(&text)
        .map_err(|err| PyValueError::new_err(format!("schema is not valid JSON: {err}")))
}

async fn run_fetch(
    url: Url,
    allow_private: bool,
    extractor: StructuralExtractor,
) -> Result<Extracted, ScrapeError> {
    let document = Fetcher::new(policy(allow_private))?.fetch(&url).await?;
    let mut extracted = extractor.extract(&document.html, &document.url)?;
    extracted.provenance = Some(document.provenance());
    Ok(extracted)
}

/// Parses caller-supplied HTML with no network access.
///
/// Useful for local files, tests, and content already fetched elsewhere.
/// `format` is `"markdown"`, `"text"` or `"json"`; `base_url` is used only to
/// resolve relative links and fill the `url` field. `content` is `"main"`
/// (the main content, without navigation, sidebars and banners) or `"full"`
/// (the whole page); links, images and metadata always cover the whole page.
#[pyfunction]
#[pyo3(signature = (html, *, base_url = "https://quillsift.local/", format = "markdown", content = "main"))]
fn parse_html(
    py: Python<'_>,
    html: &str,
    base_url: &str,
    format: &str,
    content: &str,
) -> PyResult<Py<PyAny>> {
    let base = Url::parse(base_url).map_err(|err| to_pyerr(err.into()))?;
    let extracted = extractor(content)?.extract(html, &base).map_err(to_pyerr)?;
    match format {
        "markdown" => Ok(extracted
            .markdown
            .trim_end()
            .to_owned()
            .into_pyobject(py)?
            .into_any()
            .unbind()),
        "text" => Ok(extracted
            .text
            .trim_end()
            .to_owned()
            .into_pyobject(py)?
            .into_any()
            .unbind()),
        "json" => {
            let value = serde_json::to_value(&extracted).map_err(|err| {
                PyRuntimeError::new_err(format!("failed to encode result: {err}"))
            })?;
            json_to_py(py, &value)
        }
        other => Err(PyValueError::new_err(format!(
            "unknown format `{other}`; expected `markdown`, `text` or `json`"
        ))),
    }
}

/// Fetches a URL and returns deterministic content.
///
/// `format` is `"markdown"`, `"text"` or `"json"`. The JSON form is a dict with
/// `url`, `text`, `markdown`, `links`, `images`, `metadata` and `provenance`
/// (source URL, fetch time, HTTP status, content SHA-256, extractor) keys. Private
/// destinations are refused unless `allow_private=True`. `content` is `"main"`
/// (default) or `"full"`, as for `parse_html`.
///
/// # Errors
/// Raises `ValueError` for invalid URLs/options, `PermissionError` for blocked
/// destinations and `RuntimeError` for transport, status or parse failures.
#[pyfunction]
#[pyo3(signature = (url, *, format = "markdown", allow_private = false, content = "main"))]
fn fetch(
    py: Python<'_>,
    url: &str,
    format: &str,
    allow_private: bool,
    content: &str,
) -> PyResult<Py<PyAny>> {
    let parsed = Url::parse(url).map_err(|err| to_pyerr(err.into()))?;
    let extractor = extractor(content)?;
    let extracted = py
        .detach(|| runtime().block_on(run_fetch(parsed, allow_private, extractor)))
        .map_err(to_pyerr)?;
    match format {
        "markdown" => Ok(extracted
            .markdown
            .trim_end()
            .to_owned()
            .into_pyobject(py)?
            .into_any()
            .unbind()),
        "text" => Ok(extracted
            .text
            .trim_end()
            .to_owned()
            .into_pyobject(py)?
            .into_any()
            .unbind()),
        "json" => {
            let value = serde_json::to_value(&extracted).map_err(|err| {
                PyRuntimeError::new_err(format!("failed to encode result: {err}"))
            })?;
            json_to_py(py, &value)
        }
        other => Err(PyValueError::new_err(format!(
            "unknown format `{other}`; expected `markdown`, `text` or `json`"
        ))),
    }
}

/// Where the page to extract from comes from.
enum PageSource {
    /// Fetch this URL through the guarded client.
    Fetch(Url),
    /// HTML the caller already has (e.g. from a `MudFish` crawl).
    Html {
        html: String,
        page_url: Url,
        fetched_at_ms: Option<u64>,
        http_status: Option<u16>,
    },
}

/// The model side of an extraction, shared by every page.
struct LlmSpec {
    schema: Value,
    provider: String,
    base_url: Option<String>,
    model: String,
    api_key_env: String,
    allow_private: bool,
    max_attempts: u32,
    temperature: f32,
    max_input_chars: usize,
}

/// A ready extractor, with what identifies its requests in a store.
struct Llm {
    extractor: LlmExtractor<Box<dyn ChatModel>>,
    identity: RequestIdentity,
    provenance: LlmProvenance,
}

fn build_llm(spec: LlmSpec) -> Result<Llm, ScrapeError> {
    let kind = match spec.provider.as_str() {
        "openai" => ProviderKind::OpenAiCompatible,
        "ollama" => ProviderKind::Ollama,
        other => {
            return Err(ScrapeError::Config(format!(
                "unknown provider `{other}`; expected `openai` or `ollama`"
            )))
        }
    };

    let mut llm_policy = policy(spec.allow_private);
    if kind == ProviderKind::OpenAiCompatible {
        let key = std::env::var(&spec.api_key_env).map_err(|_| {
            ScrapeError::Config(format!(
                "environment variable `{}` is not set",
                spec.api_key_env
            ))
        })?;
        if key.trim().is_empty() {
            return Err(ScrapeError::Config(format!(
                "environment variable `{}` is empty",
                spec.api_key_env
            )));
        }
        let header: HeaderValue = format!("Bearer {}", key.trim())
            .parse()
            .map_err(|err| ScrapeError::Config(format!("invalid API key header: {err}")))?;
        llm_policy.headers.insert("authorization", header);
    }

    let base_url = spec.base_url.unwrap_or_else(|| match kind {
        ProviderKind::OpenAiCompatible => "https://api.openai.com/v1".to_owned(),
        ProviderKind::Ollama => "http://localhost:11434".to_owned(),
    });

    let provenance = LlmProvenance::new(
        spec.provider.clone(),
        spec.model.clone(),
        sha256_hex(spec.schema.to_string().as_bytes()),
    );
    let identity = RequestIdentity::new(&spec.provider, &spec.model, &base_url);
    let model = build_provider(
        Fetcher::new(llm_policy)?,
        &ProviderConfig {
            kind,
            base_url,
            model: spec.model,
        },
    )?;
    let extractor = LlmExtractor::new(
        model,
        spec.schema,
        ExtractionConfig {
            max_attempts: spec.max_attempts,
            temperature: spec.temperature,
            max_input_chars: spec.max_input_chars,
            max_tokens: None,
        },
    )?;
    Ok(Llm {
        extractor,
        identity,
        provenance,
    })
}

struct ExtractSpec {
    source: PageSource,
    llm: LlmSpec,
    provenance: bool,
    extractor: StructuralExtractor,
    cache: Option<PathBuf>,
    refresh: bool,
}

async fn run_extract(spec: ExtractSpec) -> Result<Value, ScrapeError> {
    // `allow_private` covers the page fetch as well as the LLM endpoint.
    let allow_private = spec.llm.allow_private;
    // The schema, provider and model are validated here, before any page is
    // fetched or parsed.
    let Llm {
        extractor,
        identity,
        provenance: mut llm,
    } = build_llm(spec.llm)?;
    let store = spec.cache.map(ExtractionStore::open).transpose()?;

    let (content, mut provenance) = match spec.source {
        PageSource::Fetch(url) => {
            let document = Fetcher::new(policy(allow_private))?.fetch(&url).await?;
            let content = spec.extractor.extract(&document.html, &document.url)?;
            (content, document.provenance())
        }
        PageSource::Html {
            html,
            page_url,
            fetched_at_ms,
            http_status,
        } => {
            let content = spec.extractor.extract(&html, &page_url)?;
            let provenance =
                Provenance::for_supplied_html(page_url, &html, fetched_at_ms, http_status);
            (content, provenance)
        }
    };
    let cache = store.as_ref().map(|store| CacheUse {
        store,
        refresh: spec.refresh,
        source_ref: None,
    });
    let value = extract_cached(
        &extractor,
        &identity,
        &mut llm,
        &content.text,
        &PageRef {
            url: &provenance.source_url,
            content_sha256: &provenance.content_sha256,
        },
        cache.as_ref(),
    )
    .await?;
    if !spec.provenance {
        return Ok(value);
    }
    provenance.llm = Some(llm);
    let provenance = serde_json::to_value(provenance)
        .map_err(|err| ScrapeError::Config(format!("failed to encode provenance: {err}")))?;
    Ok(serde_json::json!({ "data": value, "provenance": provenance }))
}

/// Fetches a URL and extracts schema-validated JSON with an LLM.
///
/// `schema` is a JSON Schema as a dict or a JSON string. `provider` is
/// `"openai"` (API key from `api_key_env`) or `"ollama"`. Output is repaired
/// for at most `max_attempts` total model calls. Private destinations,
/// including a local Ollama endpoint, require `allow_private=True`. With
/// `provenance=True` the result is `{"data": ..., "provenance": ...}`, adding
/// the source URL, fetch time, content hash, extractor, provider, model and
/// schema hash. The model sees the page's `content`: `"main"` (default) or
/// `"full"`, as for `parse_html`.
///
/// With `cache` (an extraction store directory, created if needed), a result
/// is reused when the model would receive exactly the same request (same
/// page text, schema, model, endpoint and settings), and every new result is
/// stored. `refresh=True` asks the model anyway and stores the new result.
/// Provenance then adds `extraction_id`, `extracted_at_ms` and `reused` under
/// `llm`.
///
/// # Errors
/// Raises `ValueError` for invalid schemas/configuration, `PermissionError`
/// for blocked destinations and `RuntimeError` for fetch, provider or
/// validation failures.
#[pyfunction]
#[pyo3(signature = (
    url,
    schema,
    *,
    provider = "openai",
    base_url = None,
    model,
    api_key_env = "OPENAI_API_KEY",
    allow_private = false,
    max_attempts = 3,
    temperature = 0.0,
    max_input_chars = 100_000,
    provenance = false,
    content = "main",
    cache = None,
    refresh = false
))]
#[allow(clippy::too_many_arguments)]
fn extract(
    py: Python<'_>,
    url: &str,
    schema: &Bound<'_, PyAny>,
    provider: &str,
    base_url: Option<&str>,
    model: &str,
    api_key_env: &str,
    allow_private: bool,
    max_attempts: u32,
    temperature: f32,
    max_input_chars: usize,
    provenance: bool,
    content: &str,
    cache: Option<PathBuf>,
    refresh: bool,
) -> PyResult<Py<PyAny>> {
    let spec = ExtractSpec {
        source: PageSource::Fetch(Url::parse(url).map_err(|err| to_pyerr(err.into()))?),
        llm: LlmSpec {
            schema: parse_schema(py, schema)?,
            provider: provider.to_owned(),
            base_url: base_url.map(str::to_owned),
            model: model.to_owned(),
            api_key_env: api_key_env.to_owned(),
            allow_private,
            max_attempts,
            temperature,
            max_input_chars,
        },
        provenance,
        extractor: extractor(content)?,
        cache,
        refresh,
    };
    let value = py
        .detach(|| runtime().block_on(run_extract(spec)))
        .map_err(to_pyerr)?;
    json_to_py(py, &value)
}

/// Extracts schema-validated JSON with an LLM from HTML the caller already
/// has, with no page fetch.
///
/// Use it for pages crawled by `MudFish` with `include_html=True`: pass
/// `page.html` and `page_url=page.final_url`. `page_url` resolves relative
/// links and becomes the provenance `source_url`. Every other option is the
/// same as for `extract`; `base_url` is still the LLM endpoint, and
/// `allow_private` applies only to it, since no page is fetched.
///
/// With `provenance=True` the result is `{"data": ..., "provenance": ...}`.
/// `content_sha256` hashes `html` as given; `fetched_at_ms` and
/// `http_status` appear only when passed (for a `MudFish` page:
/// `page.provenance.fetched_at_ms` and `page.status_code`). `cache` and
/// `refresh` work as for `extract`.
///
/// # Errors
/// Raises `ValueError` for invalid schemas, URLs or configuration,
/// `PermissionError` for a blocked LLM endpoint and `RuntimeError` for
/// provider or validation failures.
#[pyfunction]
#[pyo3(signature = (
    html,
    schema,
    *,
    page_url,
    provider = "openai",
    base_url = None,
    model,
    api_key_env = "OPENAI_API_KEY",
    allow_private = false,
    max_attempts = 3,
    temperature = 0.0,
    max_input_chars = 100_000,
    provenance = false,
    content = "main",
    fetched_at_ms = None,
    http_status = None,
    cache = None,
    refresh = false
))]
#[allow(clippy::too_many_arguments)]
fn extract_html(
    py: Python<'_>,
    html: String,
    schema: &Bound<'_, PyAny>,
    page_url: &str,
    provider: &str,
    base_url: Option<&str>,
    model: &str,
    api_key_env: &str,
    allow_private: bool,
    max_attempts: u32,
    temperature: f32,
    max_input_chars: usize,
    provenance: bool,
    content: &str,
    fetched_at_ms: Option<u64>,
    http_status: Option<u16>,
    cache: Option<PathBuf>,
    refresh: bool,
) -> PyResult<Py<PyAny>> {
    let spec = ExtractSpec {
        source: PageSource::Html {
            html,
            page_url: Url::parse(page_url).map_err(|err| to_pyerr(err.into()))?,
            fetched_at_ms,
            http_status,
        },
        llm: LlmSpec {
            schema: parse_schema(py, schema)?,
            provider: provider.to_owned(),
            base_url: base_url.map(str::to_owned),
            model: model.to_owned(),
            api_key_env: api_key_env.to_owned(),
            allow_private,
            max_attempts,
            temperature,
            max_input_chars,
        },
        provenance,
        extractor: extractor(content)?,
        cache,
        refresh,
    };
    let value = py
        .detach(|| runtime().block_on(run_extract(spec)))
        .map_err(to_pyerr)?;
    json_to_py(py, &value)
}

struct ChangedSpec {
    snapshot_store: PathBuf,
    run: String,
    cache: PathBuf,
    refresh: bool,
    concurrency: usize,
    llm: LlmSpec,
    extractor: StructuralExtractor,
}

async fn run_extract_changed(spec: ChangedSpec) -> Result<Value, ScrapeError> {
    let Llm {
        extractor,
        identity,
        provenance: llm,
    } = build_llm(spec.llm)?;
    let store = ExtractionStore::open(&spec.cache)?;
    let result = extract_run(
        &extractor,
        &identity,
        &llm,
        &spec.extractor,
        &store,
        &RunOptions {
            snapshot_store: &spec.snapshot_store,
            run: &spec.run,
            refresh: spec.refresh,
            concurrency: spec.concurrency,
        },
    )
    .await?;
    serde_json::to_value(result)
        .map_err(|err| ScrapeError::Config(format!("failed to encode result: {err}")))
}

/// Extracts schema-validated JSON from every HTML page of a `MudFish`
/// snapshot run, calling the model only for pages whose input changed.
///
/// `snapshot_store` is a directory written by `mudfish.crawl(...,
/// snapshot_store=...)`; `run` is a run id, a unique prefix of one,
/// `"latest"` (default) or `"previous"`. Pages are read from the snapshot
/// store, never fetched. `cache` is the extraction store: a page whose model
/// request matches a stored one (same text, schema, model, endpoint and
/// settings) gets the stored result. LLM options are as for `extract`;
/// `concurrency` bounds simultaneous model calls.
///
/// Returns `{"run": ..., "summary": ..., "pages": [...]}`. Each page has
/// `url` and `status`: `"extracted"` (the model was called) or `"reused"`,
/// both with `data` and `provenance`; `"failed"` with `error`; or
/// `"skipped"` with `reason` (`gone`, `unavailable`, `blocked`, `not_html`,
/// `purged` or `not_observed`). A skipped page's earlier results are no
/// longer current.
///
/// Erasure carries over: every page purged from the snapshot store (in any
/// run) is first purged from the extraction store, as by
/// `purge_extractions`. `purged` lists what this call deleted.
///
/// # Errors
/// Raises `ValueError` for invalid schemas or configuration, a directory
/// that is not a snapshot store, or an unknown run; per-page failures are
/// reported in the result instead.
#[pyfunction]
#[pyo3(signature = (
    snapshot_store,
    schema,
    *,
    cache,
    run = "latest",
    provider = "openai",
    base_url = None,
    model,
    api_key_env = "OPENAI_API_KEY",
    allow_private = false,
    max_attempts = 3,
    temperature = 0.0,
    max_input_chars = 100_000,
    content = "main",
    refresh = false,
    concurrency = 4
))]
#[allow(clippy::too_many_arguments)]
fn extract_changed(
    py: Python<'_>,
    snapshot_store: PathBuf,
    schema: &Bound<'_, PyAny>,
    cache: PathBuf,
    run: &str,
    provider: &str,
    base_url: Option<&str>,
    model: &str,
    api_key_env: &str,
    allow_private: bool,
    max_attempts: u32,
    temperature: f32,
    max_input_chars: usize,
    content: &str,
    refresh: bool,
    concurrency: usize,
) -> PyResult<Py<PyAny>> {
    let spec = ChangedSpec {
        snapshot_store,
        run: run.to_owned(),
        cache,
        refresh,
        concurrency,
        llm: LlmSpec {
            schema: parse_schema(py, schema)?,
            provider: provider.to_owned(),
            base_url: base_url.map(str::to_owned),
            model: model.to_owned(),
            api_key_env: api_key_env.to_owned(),
            allow_private,
            max_attempts,
            temperature,
            max_input_chars,
        },
        extractor: extractor(content)?,
    };
    let value = py
        .detach(|| runtime().block_on(run_extract_changed(spec)))
        .map_err(to_pyerr)?;
    json_to_py(py, &value)
}

/// Deletes everything an extraction store holds about `url` (an erasure
/// request): its observations, and every result extracted from its text
/// unless another page with identical text still uses it. The URL is kept
/// as a tombstone: later `extract`/`extract_html`/`extract_changed` calls
/// with this `cache` still extract the page but store and reuse nothing
/// for it. Deleted rows are overwritten on disk.
///
/// Returns `{"page_url", "observations_deleted", "extractions_deleted",
/// "extractions_shared", "wal_checkpointed"}`. `wal_checkpointed` is false
/// when another process had the store open; the next purge completes it.
///
/// # Errors
/// Raises `ValueError` when the store cannot be opened.
#[pyfunction]
fn purge_extractions(py: Python<'_>, cache: PathBuf, url: &str) -> PyResult<Py<PyAny>> {
    let report = py
        .detach(|| ExtractionStore::open(&cache)?.purge_page(url))
        .map_err(to_pyerr)?;
    let value = serde_json::to_value(&report)
        .map_err(|err| PyRuntimeError::new_err(format!("failed to encode result: {err}")))?;
    json_to_py(py, &value)
}

fn to_py_json(py: Python<'_>, value: &impl serde::Serialize) -> PyResult<Py<PyAny>> {
    let value = serde_json::to_value(value)
        .map_err(|err| PyRuntimeError::new_err(format!("failed to encode result: {err}")))?;
    json_to_py(py, &value)
}

/// Every stored result for `url` in an extraction store, oldest first, each
/// compared with the one before.
///
/// Each entry has the use (`observed_at_ms`, `reused`, `content_sha256`,
/// `source_ref`), the result (`extraction_id`, `extracted_at_ms`, `data`)
/// and how it was produced (`setup`: provider, model, endpoint,
/// temperature, max_tokens, schema_sha256, extractor). From the second
/// entry on, `causes` says what differs in how it was produced (`page`,
/// `text_extraction`, `schema`, `model`, `settings`, `prompt`, `rerun`;
/// empty for the same stored result) and `fields` lists the differing
/// fields as JSON Pointers with `before`/`after`. `schema` keeps only
/// results for that schema.
///
/// # Errors
/// Raises `ValueError` when the store cannot be opened or `schema` is not
/// JSON.
#[pyfunction]
#[pyo3(signature = (cache, url, *, schema = None))]
fn extraction_history(
    py: Python<'_>,
    cache: PathBuf,
    url: &str,
    schema: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let schema_sha = schema
        .map(|s| parse_schema(py, s).map(|v| schema_sha256(&v)))
        .transpose()?;
    let entries = py
        .detach(|| history(&ExtractionStore::open(&cache)?, url, schema_sha.as_deref()))
        .map_err(to_pyerr)?;
    to_py_json(py, &entries)
}

/// Compares the extraction results of two `MudFish` runs page by page.
///
/// Both runs must have been extracted into `cache` with `extract_changed`.
/// `before` and `after` are run ids, unique prefixes, `"latest"` or
/// `"previous"` (defaults: previous against latest). Returns
/// `{"before", "after", "summary", "pages"}`. Each page has `url` and
/// `change`:
/// - `"changed"`: `fields` (JSON Pointer `path`, `change` added/removed/
///   changed, `before`, `after`) and `causes`: `page` (the page changed),
///   `text_extraction` (same HTML, other text: content scope), `schema`,
///   `model`, `settings`, `prompt`, or `rerun` (`refresh`);
/// - `"added"` / `"removed"`: a result in one run only, with `reason` the
///   other run has none (`not_in_run`, `gone`, `unavailable`, `blocked`,
///   `not_html`, `purged`, `not_observed`, `no_result`);
/// - `"unchanged"`: only with `include_unchanged=True`.
///
/// `summary` counts every page, with `changed_by` per cause. Pass `schema`
/// when a run was extracted with more than one schema.
///
/// # Errors
/// Raises `ValueError` for an unknown run, a run that was not extracted,
/// or a directory that is not a store.
#[pyfunction]
#[pyo3(signature = (
    snapshot_store,
    *,
    cache,
    before = "previous",
    after = "latest",
    schema = None,
    include_unchanged = false
))]
fn diff_extractions(
    py: Python<'_>,
    snapshot_store: PathBuf,
    cache: PathBuf,
    before: &str,
    after: &str,
    schema: Option<&Bound<'_, PyAny>>,
    include_unchanged: bool,
) -> PyResult<Py<PyAny>> {
    let schema_sha = schema
        .map(|s| parse_schema(py, s).map(|v| schema_sha256(&v)))
        .transpose()?;
    let diff = py
        .detach(|| {
            diff_runs(
                &ExtractionStore::open(&cache)?,
                &RunDiffOptions {
                    snapshot_store: &snapshot_store,
                    before,
                    after,
                    schema_sha256: schema_sha.as_deref(),
                    include_unchanged,
                },
            )
        })
        .map_err(to_pyerr)?;
    to_py_json(py, &diff)
}

/// Legacy bounded crawl; prefer `MudFish` for new crawling and JS rendering.
///
/// Returns a dict with `seeds`, `pages`, `failures` and `truncated` keys. Pages
/// include their final URL, depth, status, content type and deterministic
/// content for HTML. Per-page failures are returned in the report instead of
/// raising. Private destinations are refused unless `allow_private=True`.
///
/// # Errors
/// Raises `ValueError` for invalid URLs or policies, `PermissionError` for
/// blocked destinations and `RuntimeError` for transport failures.
#[pyfunction]
#[pyo3(signature = (
    url,
    *,
    max_depth = 1,
    max_pages = 50,
    same_origin = true,
    respect_robots = true,
    crawl_delay_ms = None,
    concurrency = 4,
    allow_private = false
))]
#[allow(clippy::too_many_arguments)]
fn crawl(
    py: Python<'_>,
    url: &str,
    max_depth: u32,
    max_pages: usize,
    same_origin: bool,
    respect_robots: bool,
    crawl_delay_ms: Option<u64>,
    concurrency: usize,
    allow_private: bool,
) -> PyResult<Py<PyAny>> {
    let seed = Url::parse(url).map_err(|err| to_pyerr(err.into()))?;
    let crawl_policy = CrawlPolicy {
        max_depth,
        max_pages,
        same_origin_only: same_origin,
        respect_robots,
        crawl_delay: crawl_delay_ms.map(Duration::from_millis),
        max_concurrency: concurrency,
    };
    let crawler = Crawler::new(policy(allow_private), crawl_policy).map_err(to_pyerr)?;
    let report = py
        .detach(|| runtime().block_on(crawler.crawl(&[seed])))
        .map_err(to_pyerr)?;
    let value = serde_json::to_value(&report)
        .map_err(|err| PyRuntimeError::new_err(format!("failed to encode result: {err}")))?;
    json_to_py(py, &value)
}

#[pymodule]
fn _quillsift(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_function(wrap_pyfunction!(fetch, m)?)?;
    m.add_function(wrap_pyfunction!(parse_html, m)?)?;
    m.add_function(wrap_pyfunction!(extract, m)?)?;
    m.add_function(wrap_pyfunction!(extract_html, m)?)?;
    m.add_function(wrap_pyfunction!(extract_changed, m)?)?;
    m.add_function(wrap_pyfunction!(purge_extractions, m)?)?;
    m.add_function(wrap_pyfunction!(extraction_history, m)?)?;
    m.add_function(wrap_pyfunction!(diff_extractions, m)?)?;
    m.add_function(wrap_pyfunction!(crawl, m)?)?;
    Ok(())
}
