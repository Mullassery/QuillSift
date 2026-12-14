//! Extracting every page of a `MudFish` snapshot run through the store.

use std::path::Path;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use quillsift_core::{Extractor, LlmProvenance, Provenance, Result, ScrapeError};
use quillsift_extract::LlmExtractor;
use quillsift_html::StructuralExtractor;
use quillsift_llm::ChatModel;

use crate::{
    extract_cached, CacheUse, ExtractionStore, PageRef, PurgeReport, RequestIdentity, SkipReason,
    SnapshotReader, SnapshotRun,
};

/// What happened to one page of the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageStatus {
    /// The model was called.
    Extracted,
    /// The stored result was returned.
    Reused,
    /// Extraction failed; see `error`.
    Failed,
    /// Not extracted; see `reason`.
    Skipped,
}

/// One page's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageResult {
    /// The page's identity in the snapshot store.
    pub url: String,
    /// What happened.
    pub status: PageStatus,
    /// Why a page was skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<SkipReason>,
    /// The result, for `extracted` and `reused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Where the result came from, for `extracted` and `reused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
    /// The failure, for `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Pages per status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    /// Model calls made.
    pub extracted: u64,
    /// Results reused from the store.
    pub reused: u64,
    /// Failures.
    pub failed: u64,
    /// Pages not extracted.
    pub skipped: u64,
}

/// The extraction of one snapshot run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunExtraction {
    /// The run extracted.
    pub run: SnapshotRun,
    /// Pages per status.
    pub summary: RunSummary,
    /// One result per page of the run, by URL.
    pub pages: Vec<PageResult>,
    /// Pages purged from the snapshot store (in any run) whose stored
    /// results were deleted from the extraction store by this call.
    pub purged: Vec<PurgeReport>,
}

/// How to extract a run.
pub struct RunOptions<'a> {
    /// The `MudFish` snapshot store directory.
    pub snapshot_store: &'a Path,
    /// A run id, unique prefix, `latest` or `previous`.
    pub run: &'a str,
    /// Ask the model even for unchanged requests.
    pub refresh: bool,
    /// Simultaneous extractions (minimum 1).
    pub concurrency: usize,
}

fn page_result(url: &str, status: PageStatus) -> PageResult {
    PageResult {
        url: url.to_owned(),
        status,
        reason: None,
        data: None,
        provenance: None,
        error: None,
    }
}

/// Carries every erasure in the snapshot store into the extraction store,
/// under every URL the page may be stored as. Returns what was purged now.
fn carry_over_purges(reader: &SnapshotReader, store: &ExtractionStore) -> Result<Vec<PurgeReport>> {
    let mut purged = Vec::new();
    for page in reader.purged_pages()? {
        for url in std::iter::once(&page.url).chain(&page.final_urls) {
            if !store.is_purged(url)? {
                purged.push(store.purge_page(url)?);
            }
        }
    }
    Ok(purged)
}

/// Extracts every HTML page of a `MudFish` snapshot run, reading pages from
/// the snapshot store and answering unchanged requests from `store`.
///
/// # Errors
/// Fails when the snapshot store cannot be read or the run is unknown;
/// per-page failures are reported in the result.
pub async fn extract_run<M: ChatModel>(
    extractor: &LlmExtractor<M>,
    identity: &RequestIdentity,
    llm: &LlmProvenance,
    structural: &StructuralExtractor,
    store: &ExtractionStore,
    options: &RunOptions<'_>,
) -> Result<RunExtraction> {
    let reader = SnapshotReader::open(options.snapshot_store)?;
    let run = reader.resolve_run(options.run)?;
    let pages = reader.pages(&run.run_id)?;
    let blobs = reader.blobs();
    let purged = carry_over_purges(&reader, store)?;
    drop(reader);

    let cache = CacheUse {
        store,
        refresh: options.refresh,
        source_ref: Some(format!("mudfish:{}", run.run_id)),
    };
    let (cache, blobs) = (&cache, &blobs);

    let results: Vec<PageResult> = futures_util::stream::iter(pages)
        .map(|page| async move {
            if let Some(reason) = page.skip_reason() {
                let mut out = page_result(&page.url, PageStatus::Skipped);
                out.reason = Some(reason);
                return out;
            }
            let attempt = async {
                let Some(html) = blobs.html(&page)? else {
                    return Ok(None);
                };
                let source_url = Url::parse(page.effective_url())?;
                let content = structural.extract(&html, &source_url)?;
                let mut provenance = Provenance::for_supplied_html(
                    source_url,
                    &html,
                    Some(page.observed_at_ms),
                    page.status_code,
                );
                let mut llm = llm.clone();
                let data = extract_cached(
                    extractor,
                    identity,
                    &mut llm,
                    &content.text,
                    &PageRef {
                        url: &provenance.source_url,
                        content_sha256: &provenance.content_sha256,
                    },
                    Some(cache),
                )
                .await?;
                provenance.llm = Some(llm);
                Ok::<_, ScrapeError>(Some((data, provenance)))
            };
            match attempt.await {
                Ok(Some((data, provenance))) => {
                    let reused = provenance.llm.as_ref().is_some_and(|l| l.reused);
                    let mut out = page_result(
                        &page.url,
                        if reused {
                            PageStatus::Reused
                        } else {
                            PageStatus::Extracted
                        },
                    );
                    out.data = Some(data);
                    out.provenance = Some(provenance);
                    out
                }
                Ok(None) => {
                    let mut out = page_result(&page.url, PageStatus::Skipped);
                    out.reason = Some(SkipReason::Purged);
                    out
                }
                Err(err) => {
                    let mut out = page_result(&page.url, PageStatus::Failed);
                    out.error = Some(err.to_string());
                    out
                }
            }
        })
        .buffered(options.concurrency.max(1))
        .collect()
        .await;

    let mut summary = RunSummary::default();
    for result in &results {
        *match result.status {
            PageStatus::Extracted => &mut summary.extracted,
            PageStatus::Reused => &mut summary.reused,
            PageStatus::Failed => &mut summary.failed,
            PageStatus::Skipped => &mut summary.skipped,
        } += 1;
    }
    Ok(RunExtraction {
        run,
        summary,
        pages: results,
        purged,
    })
}
