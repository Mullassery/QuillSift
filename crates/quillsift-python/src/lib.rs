//! Python bindings for `QuillSift`.
//!
//! The module exposes synchronous, blocking functions that release the GIL
//! while doing network I/O. All fetching goes through the same SSRF-guarded
//! client and schema-validated extractor as the CLI.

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
use quillsift_llm::{build_provider, ProviderConfig, ProviderKind};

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

struct ExtractSpec {
    source: PageSource,
    schema: Value,
    provider: String,
    base_url: Option<String>,
    model: String,
    api_key_env: String,
    allow_private: bool,
    max_attempts: u32,
    temperature: f32,
    max_input_chars: usize,
    provenance: bool,
    extractor: StructuralExtractor,
}

async fn run_extract(spec: ExtractSpec) -> Result<Value, ScrapeError> {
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

    let llm = LlmProvenance {
        provider: spec.provider.clone(),
        model: spec.model.clone(),
        schema_sha256: sha256_hex(spec.schema.to_string().as_bytes()),
    };
    let llm_http = Fetcher::new(llm_policy)?;
    let model = build_provider(
        llm_http,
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

    // The schema, provider and model are validated above, before any page is
    // fetched or parsed.
    let (content, mut provenance) = match spec.source {
        PageSource::Fetch(url) => {
            let document = Fetcher::new(policy(spec.allow_private))?
                .fetch(&url)
                .await?;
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
    let value = extractor.extract(&content.text).await?;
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
    content = "main"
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
) -> PyResult<Py<PyAny>> {
    let spec = ExtractSpec {
        source: PageSource::Fetch(Url::parse(url).map_err(|err| to_pyerr(err.into()))?),
        schema: parse_schema(py, schema)?,
        provider: provider.to_owned(),
        base_url: base_url.map(str::to_owned),
        model: model.to_owned(),
        api_key_env: api_key_env.to_owned(),
        allow_private,
        max_attempts,
        temperature,
        max_input_chars,
        provenance,
        extractor: extractor(content)?,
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
/// `page.provenance.fetched_at_ms` and `page.status_code`).
///
/// # Errors
/// Raises `ValueError` for invalid schemas or configuration,
/// `PermissionError` for a blocked LLM endpoint and `RuntimeError` for an
/// unparsable `page_url`, provider or validation failures.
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
    http_status = None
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
) -> PyResult<Py<PyAny>> {
    let spec = ExtractSpec {
        source: PageSource::Html {
            html,
            page_url: Url::parse(page_url).map_err(|err| to_pyerr(err.into()))?,
            fetched_at_ms,
            http_status,
        },
        schema: parse_schema(py, schema)?,
        provider: provider.to_owned(),
        base_url: base_url.map(str::to_owned),
        model: model.to_owned(),
        api_key_env: api_key_env.to_owned(),
        allow_private,
        max_attempts,
        temperature,
        max_input_chars,
        provenance,
        extractor: extractor(content)?,
    };
    let value = py
        .detach(|| runtime().block_on(run_extract(spec)))
        .map_err(to_pyerr)?;
    json_to_py(py, &value)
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
    m.add_function(wrap_pyfunction!(crawl, m)?)?;
    Ok(())
}
