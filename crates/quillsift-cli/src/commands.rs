//! Implementations of the CLI subcommands.

use std::fs;
use std::path::Path;
use std::time::Duration;

use http::HeaderValue;
use serde_json::Value;

use quillsift_core::{
    sha256_hex, CrawlPolicy, Extractor, FetchPolicy, LlmProvenance, Provenance, ScrapeError,
};
use quillsift_crawl::Crawler;
use quillsift_extract::{ExtractionConfig, LlmExtractor};
use quillsift_fetch::Fetcher;
use quillsift_html::StructuralExtractor;
use quillsift_llm::{build_provider, ChatModel, ProviderConfig, ProviderKind};
use quillsift_store::{
    diff_runs, extract_cached, extract_run, history, schema_sha256, CacheUse, ExtractionChange,
    ExtractionRunDiff, ExtractionStore, PageRef, RequestIdentity, RunDiffOptions, RunOptions,
};

use crate::cli::{
    CrawlArgs, DiffExtractionsArgs, DiffOutput, ExtractArgs, ExtractChangedArgs,
    ExtractionHistoryArgs, FetchArgs, Format, LlmArgs, Provider, PurgeExtractionsArgs,
};

/// CLI result type: any error type that is thread-safe and printable.
pub type CliResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const MAX_SCHEMA_BYTES: u64 = 256 * 1024;

fn policy(allow_private: bool) -> FetchPolicy {
    FetchPolicy {
        allow_private_networks: allow_private,
        ..FetchPolicy::default()
    }
}

/// Runs `fetch`.
///
/// # Errors
/// Returns fetch, parse or serialization errors.
pub async fn fetch(args: FetchArgs) -> CliResult {
    let document = Fetcher::new(policy(args.allow_private))?
        .fetch(&args.url)
        .await?;
    let mut extracted = StructuralExtractor::with_scope(args.content.into())
        .extract(&document.html, &document.url)?;
    extracted.provenance = Some(document.provenance());
    match args.format {
        Format::Markdown => println!("{}", extracted.markdown.trim_end()),
        Format::Text => println!("{}", extracted.text.trim_end()),
        Format::Json => println!("{}", serde_json::to_string_pretty(&extracted)?),
    }
    Ok(())
}

/// Runs `crawl`.
///
/// # Errors
/// Returns configuration, fetch or serialization errors. Per-page failures are
/// included in the report instead of aborting the job.
pub async fn crawl(args: CrawlArgs) -> CliResult {
    let crawl_policy = CrawlPolicy {
        max_depth: args.max_depth,
        max_pages: args.max_pages,
        same_origin_only: !args.cross_origin,
        respect_robots: !args.ignore_robots,
        crawl_delay: args.crawl_delay_ms.map(Duration::from_millis),
        max_concurrency: args.concurrency,
    };
    let report = Crawler::new(policy(args.allow_private), crawl_policy)?
        .crawl(&[args.url])
        .await?;
    match args.format {
        Format::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        Format::Markdown => {
            let pages: Vec<&str> = report
                .pages
                .iter()
                .filter_map(|page| page.content.as_ref())
                .map(|content| content.markdown.trim_end())
                .collect();
            println!("{}", pages.join("\n\n---\n\n"));
        }
        Format::Text => {
            let pages: Vec<&str> = report
                .pages
                .iter()
                .filter_map(|page| page.content.as_ref())
                .map(|content| content.text.trim_end())
                .collect();
            println!("{}", pages.join("\n\n---\n\n"));
        }
    }
    Ok(())
}

/// A ready extractor with what identifies its requests in a store.
struct Llm {
    extractor: LlmExtractor<Box<dyn ChatModel>>,
    identity: RequestIdentity,
    provenance: LlmProvenance,
    structural: StructuralExtractor,
}

fn build_llm(args: &LlmArgs) -> Result<Llm, Box<dyn std::error::Error + Send + Sync>> {
    let schema = read_schema(&args.schema)?;

    let mut llm_policy = policy(args.allow_private);
    if args.provider == Provider::Openai {
        let key = std::env::var(&args.api_key_env).map_err(|_| {
            ScrapeError::Config(format!(
                "environment variable `{}` is not set",
                args.api_key_env
            ))
        })?;
        if key.trim().is_empty() {
            return Err(ScrapeError::Config(format!(
                "environment variable `{}` is empty",
                args.api_key_env
            ))
            .into());
        }
        let header: HeaderValue = format!("Bearer {}", key.trim()).parse()?;
        llm_policy.headers.insert("authorization", header);
    }

    let (kind, provider) = match args.provider {
        Provider::Openai => (ProviderKind::OpenAiCompatible, "openai"),
        Provider::Ollama => (ProviderKind::Ollama, "ollama"),
    };
    let provenance = LlmProvenance::new(
        provider,
        args.model.clone(),
        sha256_hex(serde_json::to_string(&schema)?.as_bytes()),
    );
    let identity = RequestIdentity::new(provider, &args.model, &args.base_url);
    let model = build_provider(
        Fetcher::new(llm_policy)?,
        &ProviderConfig {
            kind,
            base_url: args.base_url.clone(),
            model: args.model.clone(),
        },
    )?;
    let extractor = LlmExtractor::new(
        model,
        schema,
        ExtractionConfig {
            max_attempts: args.max_attempts,
            temperature: args.temperature.unwrap_or(0.0),
            max_input_chars: args.max_input_chars.unwrap_or(100_000),
            max_tokens: None,
        },
    )?;
    Ok(Llm {
        extractor,
        identity,
        provenance,
        structural: StructuralExtractor::with_scope(args.content.into()),
    })
}

/// Runs `extract`.
///
/// # Errors
/// Returns configuration, fetch, store, provider or validation errors.
pub async fn extract(args: ExtractArgs) -> CliResult {
    let Llm {
        extractor,
        identity,
        provenance: mut llm,
        structural,
    } = build_llm(&args.llm)?;
    let store = args.cache.as_ref().map(ExtractionStore::open).transpose()?;

    let (content, mut provenance) = if let Some(path) = &args.html_file {
        let html = read_html(path, FetchPolicy::default().max_decompressed_bytes)?;
        let content = structural.extract(&html, &args.url)?;
        let provenance = Provenance::for_supplied_html(args.url.clone(), &html, None, None);
        (content, provenance)
    } else {
        let document = Fetcher::new(policy(args.llm.allow_private))?
            .fetch(&args.url)
            .await?;
        let content = structural.extract(&document.html, &document.url)?;
        (content, document.provenance())
    };
    let cache = store.as_ref().map(|store| CacheUse {
        store,
        refresh: args.refresh,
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
    if args.provenance {
        provenance.llm = Some(llm);
        let wrapped = serde_json::json!({ "data": value, "provenance": provenance });
        println!("{}", serde_json::to_string_pretty(&wrapped)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&value)?);
    }
    Ok(())
}

/// Runs `extract-changed`: one JSON line per page, then a summary line.
///
/// # Errors
/// Returns configuration, snapshot store or extraction store errors;
/// per-page failures are reported in the output.
pub async fn extract_changed(args: ExtractChangedArgs) -> CliResult {
    let Llm {
        extractor,
        identity,
        provenance,
        structural,
    } = build_llm(&args.llm)?;
    let store = ExtractionStore::open(&args.cache)?;
    let result = extract_run(
        &extractor,
        &identity,
        &provenance,
        &structural,
        &store,
        &RunOptions {
            snapshot_store: &args.snapshots,
            run: &args.run,
            refresh: args.refresh,
            concurrency: args.concurrency,
        },
    )
    .await?;
    for page in &result.pages {
        println!("{}", serde_json::to_string(page)?);
    }
    println!(
        "{}",
        serde_json::json!({
            "run": result.run,
            "summary": result.summary,
            "purged": result.purged,
        })
    );
    Ok(())
}

fn schema_hash(
    path: Option<&Path>,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    path.map(|p| read_schema(p).map(|schema| schema_sha256(&schema)))
        .transpose()
}

/// Runs `diff-extractions`.
///
/// # Errors
/// Returns snapshot store or extraction store errors, or an unknown or
/// unextracted run.
pub fn diff_extractions(args: &DiffExtractionsArgs) -> CliResult {
    let schema = schema_hash(args.schema.as_deref())?;
    let diff = diff_runs(
        &ExtractionStore::open(&args.cache)?,
        &RunDiffOptions {
            snapshot_store: &args.snapshots,
            before: &args.before,
            after: &args.after,
            schema_sha256: schema.as_deref(),
            include_unchanged: args.include_unchanged,
        },
    )?;
    match args.output {
        DiffOutput::Json => println!("{}", serde_json::to_string(&diff)?),
        DiffOutput::Summary => print!("{}", summary_text(&diff)),
    }
    Ok(())
}

fn short(value: Option<&Value>) -> String {
    const MAX: usize = 80;
    let text = value.map_or_else(|| "-".to_owned(), Value::to_string);
    if text.chars().count() > MAX {
        format!("{}…", text.chars().take(MAX).collect::<String>())
    } else {
        text
    }
}

/// The readable form of a run comparison.
fn summary_text(diff: &ExtractionRunDiff) -> String {
    use std::fmt::Write as _;
    let s = &diff.summary;
    let mut out = format!(
        "extractions {} -> {}: {} changed, {} added, {} removed, {} unchanged\n",
        diff.before.run_id, diff.after.run_id, s.changed, s.added, s.removed, s.unchanged
    );
    if !s.changed_by.is_empty() {
        let by: Vec<String> = s
            .changed_by
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect();
        let _ = writeln!(out, "changed by: {}", by.join(", "));
    }
    for page in &diff.pages {
        let label = match page.change {
            ExtractionChange::Added => "added",
            ExtractionChange::Removed => "removed",
            ExtractionChange::Changed => "changed",
            ExtractionChange::Unchanged => "unchanged",
        };
        let detail = match (&page.reason, page.causes.as_slice()) {
            (Some(reason), _) => format!(
                " ({})",
                serde_json::to_value(reason)
                    .unwrap_or_default()
                    .as_str()
                    .unwrap_or_default()
            ),
            (None, []) => String::new(),
            (None, causes) => format!(
                " [{}]",
                causes
                    .iter()
                    .map(|c| c.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let _ = writeln!(out, "{label:<9} {}{detail}", page.url);
        for field in &page.fields {
            let path = if field.path.is_empty() {
                "/"
            } else {
                &field.path
            };
            let _ = writeln!(
                out,
                "    {path}: {} -> {}",
                short(field.before.as_ref()),
                short(field.after.as_ref())
            );
        }
    }
    out
}

/// Runs `extraction-history`: one JSON object per stored use, oldest first.
///
/// # Errors
/// Returns extraction store errors.
pub fn extraction_history(args: &ExtractionHistoryArgs) -> CliResult {
    let schema = schema_hash(args.schema.as_deref())?;
    for entry in history(
        &ExtractionStore::open(&args.cache)?,
        &args.url,
        schema.as_deref(),
    )? {
        println!("{}", serde_json::to_string(&entry)?);
    }
    Ok(())
}

/// Runs `purge-extractions`: one JSON report per URL.
///
/// # Errors
/// Returns extraction store errors.
pub fn purge_extractions(args: &PurgeExtractionsArgs) -> CliResult {
    let store = ExtractionStore::open(&args.cache)?;
    for url in &args.urls {
        println!("{}", serde_json::to_string(&store.purge_page(url)?)?);
    }
    Ok(())
}

fn read_schema(path: &Path) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let metadata = fs::metadata(path)?;
    if metadata.len() > MAX_SCHEMA_BYTES {
        return Err(
            ScrapeError::Config(format!("schema file exceeds {MAX_SCHEMA_BYTES} bytes")).into(),
        );
    }
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

/// Reads an HTML file, refusing files over `max_bytes`. Invalid UTF-8 is
/// replaced, as for fetched pages.
fn read_html(
    path: &Path,
    max_bytes: u64,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let metadata = fs::metadata(path)?;
    if metadata.len() > max_bytes {
        return Err(ScrapeError::Config(format!("HTML file exceeds {max_bytes} bytes")).into());
    }
    Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_private_network_free() {
        assert!(!policy(false).allow_private_networks);
        assert!(policy(true).allow_private_networks);
    }

    #[test]
    fn reads_and_parses_a_schema_file() {
        let path = std::env::temp_dir().join(format!(
            "quillsift-schema-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&path, r#"{"type":"object"}"#).unwrap();
        let schema = read_schema(&path).unwrap();
        assert_eq!(schema["type"], "object");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reads_html_files_within_the_cap() {
        let path = std::env::temp_dir().join(format!(
            "quillsift-page-{}-{}.html",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&path, b"<p>caf\xc3\xa9 \xff</p>").unwrap();
        assert_eq!(read_html(&path, 1024).unwrap(), "<p>caf\u{e9} \u{fffd}</p>");
        assert!(read_html(&path, 4).is_err());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn missing_schema_file_is_an_error() {
        assert!(read_schema(Path::new("/definitely/not/here.json")).is_err());
    }
}
