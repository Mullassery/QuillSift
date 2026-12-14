//! Comparing extraction results over time: which fields changed, and
//! whether the page or the extraction setup caused it.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use quillsift_core::{Result, ScrapeError};

use crate::{page_key, ExtractionStore, SkipReason, SnapshotPage, SnapshotReader, SnapshotRun};

/// How a stored result was produced, apart from the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionSetup {
    /// `openai` or `ollama`.
    pub provider: String,
    /// The model name.
    pub model: String,
    /// The LLM base URL.
    pub endpoint: String,
    /// Temperature, as in the cache key.
    pub temperature: String,
    /// Output token limit.
    pub max_tokens: Option<u32>,
    /// SHA-256 of the schema.
    pub schema_sha256: String,
    /// `quillsift/<version>` that made the call.
    pub extractor: String,
}

/// One use of a stored result for a page, with the result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultRecord {
    /// When the result was used (Unix ms).
    pub observed_at_ms: u64,
    /// The page.
    pub page_url: String,
    /// No model call was made for this use.
    pub reused: bool,
    /// SHA-256 of the page HTML.
    pub content_sha256: String,
    /// Where the page came from, e.g. `mudfish:<run_id>`.
    pub source_ref: Option<String>,
    /// The stored result.
    pub extraction_id: String,
    /// The request's cache key.
    pub cache_key: String,
    /// When the model produced the result (Unix ms).
    pub extracted_at_ms: u64,
    /// SHA-256 of the page text given to the model.
    pub input_sha256: String,
    /// How the result was produced.
    pub setup: ExtractionSetup,
    /// The result.
    pub data: Value,
}

/// Why two results for a page differ in how they were produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// The page HTML changed, and with it the text.
    Page,
    /// The HTML is the same but the text differs: another content scope, or
    /// the HTML-to-text conversion changed.
    TextExtraction,
    /// The schema changed.
    Schema,
    /// The provider, model or endpoint changed.
    Model,
    /// Temperature or output token limit changed.
    Settings,
    /// Nothing above, but the request differs: the prompt wording (a
    /// new `QuillSift` version) or the input limit changed.
    Prompt,
    /// The same request was answered again (`refresh`).
    Rerun,
}

impl Cause {
    /// The cause as written in results.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::TextExtraction => "text_extraction",
            Self::Schema => "schema",
            Self::Model => "model",
            Self::Settings => "settings",
            Self::Prompt => "prompt",
            Self::Rerun => "rerun",
        }
    }
}

/// What differs in how `after` was produced compared with `before`. Empty
/// when both are the same stored result.
pub fn causes(before: &ResultRecord, after: &ResultRecord) -> Vec<Cause> {
    if before.extraction_id == after.extraction_id {
        return Vec::new();
    }
    let (b, a) = (&before.setup, &after.setup);
    let mut out = Vec::new();
    if before.input_sha256 != after.input_sha256 {
        out.push(if before.content_sha256 == after.content_sha256 {
            Cause::TextExtraction
        } else {
            Cause::Page
        });
    }
    if b.schema_sha256 != a.schema_sha256 {
        out.push(Cause::Schema);
    }
    if (&b.provider, &b.model, &b.endpoint) != (&a.provider, &a.model, &a.endpoint) {
        out.push(Cause::Model);
    }
    if (&b.temperature, b.max_tokens) != (&a.temperature, a.max_tokens) {
        out.push(Cause::Settings);
    }
    if out.is_empty() {
        out.push(if before.cache_key == after.cache_key {
            Cause::Rerun
        } else {
            Cause::Prompt
        });
    }
    out
}

/// How one field differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldChangeKind {
    /// Present only after.
    Added,
    /// Present only before.
    Removed,
    /// Present in both with different values.
    Changed,
}

/// One differing field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldChange {
    /// JSON Pointer (RFC 6901) to the field, e.g. `/offers/0/price`. For an
    /// array whose length changed, the index is the item's position in the
    /// side it appears in.
    pub path: String,
    /// How it differs.
    pub change: FieldChangeKind,
    /// The value before, unless added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    /// The value after, unless removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
}

/// Equality that treats `10` and `10.0` as the same number.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn pointer_token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// The fields that differ between two results, in document order.
///
/// Objects are compared key by key. Arrays of equal length are compared
/// position by position; when the length changed, items are matched by
/// value, so inserting one item reports one `added` field rather than a
/// change at every later position.
pub fn diff_values(before: &Value, after: &Value) -> Vec<FieldChange> {
    let mut out = Vec::new();
    diff_into(&mut out, String::new(), before, after);
    out
}

fn diff_into(out: &mut Vec<FieldChange>, path: String, before: &Value, after: &Value) {
    if same(before, after) {
        return;
    }
    match (before, after) {
        (Value::Object(b), Value::Object(a)) => {
            for (key, bv) in b {
                let child = format!("{path}/{}", pointer_token(key));
                match a.get(key) {
                    Some(av) => diff_into(out, child, bv, av),
                    None => out.push(FieldChange {
                        path: child,
                        change: FieldChangeKind::Removed,
                        before: Some(bv.clone()),
                        after: None,
                    }),
                }
            }
            for (key, av) in a {
                if !b.contains_key(key) {
                    out.push(FieldChange {
                        path: format!("{path}/{}", pointer_token(key)),
                        change: FieldChangeKind::Added,
                        before: None,
                        after: Some(av.clone()),
                    });
                }
            }
        }
        (Value::Array(b), Value::Array(a)) if b.len() == a.len() => {
            for (index, (bv, av)) in b.iter().zip(a).enumerate() {
                diff_into(out, format!("{path}/{index}"), bv, av);
            }
        }
        (Value::Array(b), Value::Array(a)) => {
            let mut used = vec![false; a.len()];
            let mut kept = vec![false; b.len()];
            for (bi, bv) in b.iter().enumerate() {
                if let Some(ai) = (0..a.len()).find(|&ai| !used[ai] && same(bv, &a[ai])) {
                    used[ai] = true;
                    kept[bi] = true;
                }
            }
            for (bi, bv) in b.iter().enumerate().filter(|(bi, _)| !kept[*bi]) {
                out.push(FieldChange {
                    path: format!("{path}/{bi}"),
                    change: FieldChangeKind::Removed,
                    before: Some(bv.clone()),
                    after: None,
                });
            }
            for (ai, av) in a.iter().enumerate().filter(|(ai, _)| !used[*ai]) {
                out.push(FieldChange {
                    path: format!("{path}/{ai}"),
                    change: FieldChangeKind::Added,
                    before: None,
                    after: Some(av.clone()),
                });
            }
        }
        _ => out.push(FieldChange {
            path,
            change: FieldChangeKind::Changed,
            before: Some(before.clone()),
            after: Some(after.clone()),
        }),
    }
}

/// One entry of a page's history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// The use and its result.
    #[serde(flatten)]
    pub record: ResultRecord,
    /// Compared with the previous entry; absent on the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causes: Option<Vec<Cause>>,
    /// Fields that differ from the previous entry; absent on the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<FieldChange>>,
}

/// Every use of the store for `page_url`, oldest first, each compared with
/// the one before. Only entries with the given schema hash, when set.
///
/// # Errors
/// Fails on a database error.
pub fn history(
    store: &ExtractionStore,
    page_url: &str,
    schema_sha256: Option<&str>,
) -> Result<Vec<HistoryEntry>> {
    let records = store.records_for_page(page_url)?;
    let mut out: Vec<HistoryEntry> = Vec::new();
    for record in records
        .into_iter()
        .filter(|r| schema_sha256.is_none_or(|s| r.setup.schema_sha256 == s))
    {
        let (causes, fields) = match out.last() {
            Some(prev) => (
                Some(causes(&prev.record, &record)),
                Some(diff_values(&prev.record.data, &record.data)),
            ),
            None => (None, None),
        };
        out.push(HistoryEntry {
            record,
            causes,
            fields,
        });
    }
    Ok(out)
}

/// How a page's result differs between two runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractionChange {
    /// A result after, none before.
    Added,
    /// A result before, none after.
    Removed,
    /// Results in both, with different data.
    Changed,
    /// Results in both, with the same data.
    Unchanged,
}

/// Why a run has no result for a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    /// The crawl did not include the page.
    NotInRun,
    /// The page was skipped; see the snapshot's skip reasons.
    Gone,
    /// See [`SkipReason::Unavailable`].
    Unavailable,
    /// See [`SkipReason::Blocked`].
    Blocked,
    /// See [`SkipReason::NotHtml`].
    NotHtml,
    /// Purged (an erasure request).
    Purged,
    /// See [`SkipReason::NotObserved`].
    NotObserved,
    /// The page could be extracted but the store has no result: extraction
    /// failed, or the page was purged from the extraction store.
    NoResult,
}

impl From<SkipReason> for MissingReason {
    fn from(reason: SkipReason) -> Self {
        match reason {
            SkipReason::Gone => Self::Gone,
            SkipReason::Unavailable => Self::Unavailable,
            SkipReason::Blocked => Self::Blocked,
            SkipReason::NotHtml => Self::NotHtml,
            SkipReason::Purged => Self::Purged,
            SkipReason::NotObserved => Self::NotObserved,
        }
    }
}

/// One page of a run comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageExtractionDiff {
    /// The page's identity in the snapshot store.
    pub url: String,
    /// How its result differs.
    pub change: ExtractionChange,
    /// For `added`, why the earlier run has no result; for `removed`, why
    /// the later run has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<MissingReason>,
    /// For `changed` and `unchanged`: what differs in how the results were
    /// produced. Empty when both runs used the same stored result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub causes: Vec<Cause>,
    /// For `changed`: the differing fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldChange>,
    /// The earlier result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    /// The later result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
    /// The earlier stored result's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_extraction_id: Option<String>,
    /// The later stored result's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_extraction_id: Option<String>,
}

/// Counts for a run comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionDiffSummary {
    /// Pages with a result only in the later run.
    pub added: u64,
    /// Pages with a result only in the earlier run.
    pub removed: u64,
    /// Pages whose data changed.
    pub changed: u64,
    /// Pages whose data did not change.
    pub unchanged: u64,
    /// Changed pages per cause (a page can have several).
    pub changed_by: BTreeMap<String, u64>,
}

/// Two runs' extraction results compared page by page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractionRunDiff {
    /// The earlier run.
    pub before: SnapshotRun,
    /// The later run.
    pub after: SnapshotRun,
    /// Counts over all pages.
    pub summary: ExtractionDiffSummary,
    /// Pages ordered by URL; `unchanged` ones only when asked for.
    pub pages: Vec<PageExtractionDiff>,
}

/// How to compare two runs.
pub struct RunDiffOptions<'a> {
    /// The `MudFish` snapshot store directory.
    pub snapshot_store: &'a Path,
    /// The earlier run: an id, a unique prefix, `latest` or `previous`.
    pub before: &'a str,
    /// The later run.
    pub after: &'a str,
    /// Only results for this schema hash; needed when a run was extracted
    /// with several schemas.
    pub schema_sha256: Option<&'a str>,
    /// List unchanged pages too.
    pub include_unchanged: bool,
}

/// A run's latest result per page, keyed like observations.
fn run_results(
    store: &ExtractionStore,
    run: &SnapshotRun,
    schema_sha256: Option<&str>,
) -> Result<BTreeMap<String, ResultRecord>> {
    let records = store.records_for_source(&format!("mudfish:{}", run.run_id))?;
    if records.is_empty() {
        return Err(ScrapeError::Config(format!(
            "run {} has no extraction results in this store; run extract_changed on it first",
            run.run_id
        )));
    }
    let records: Vec<ResultRecord> = records
        .into_iter()
        .filter(|r| schema_sha256.is_none_or(|s| r.setup.schema_sha256 == s))
        .collect();
    if records.is_empty() {
        return Err(ScrapeError::Config(format!(
            "run {} has no extraction results for this schema",
            run.run_id
        )));
    }
    let mut schemas: Vec<&str> = records
        .iter()
        .map(|r| r.setup.schema_sha256.as_str())
        .collect();
    schemas.sort_unstable();
    schemas.dedup();
    if schemas.len() > 1 {
        return Err(ScrapeError::Config(format!(
            "run {} was extracted with {} schemas; pass the schema to compare",
            run.run_id,
            schemas.len()
        )));
    }
    // Oldest first, so the latest use of each page wins.
    Ok(records
        .into_iter()
        .map(|r| (r.page_url.clone(), r))
        .collect())
}

fn missing(page: Option<&SnapshotPage>) -> MissingReason {
    match page {
        None => MissingReason::NotInRun,
        Some(page) => page
            .skip_reason()
            .map_or(MissingReason::NoResult, MissingReason::from),
    }
}

/// Compares the extraction results of two `MudFish` runs page by page. Both
/// runs must have been extracted into `store` (`extract_changed`).
///
/// # Errors
/// Fails when a run is unknown or was not extracted, or on a database error.
pub fn diff_runs(
    store: &ExtractionStore,
    options: &RunDiffOptions<'_>,
) -> Result<ExtractionRunDiff> {
    let reader = SnapshotReader::open(options.snapshot_store)?;
    let before = reader.resolve_run(options.before)?;
    let after = reader.resolve_run(options.after)?;
    let pages_before: BTreeMap<String, SnapshotPage> = reader
        .pages(&before.run_id)?
        .into_iter()
        .map(|p| (p.url.clone(), p))
        .collect();
    let pages_after: BTreeMap<String, SnapshotPage> = reader
        .pages(&after.run_id)?
        .into_iter()
        .map(|p| (p.url.clone(), p))
        .collect();
    drop(reader);
    let mut results_before = run_results(store, &before, options.schema_sha256)?;
    let mut results_after = run_results(store, &after, options.schema_sha256)?;

    let mut urls: Vec<&String> = pages_before.keys().chain(pages_after.keys()).collect();
    urls.sort();
    urls.dedup();

    let mut summary = ExtractionDiffSummary::default();
    let mut pages = Vec::new();
    for url in urls {
        let (pb, pa) = (pages_before.get(url), pages_after.get(url));
        let rb = pb.and_then(|p| results_before.remove(&page_key(p.effective_url())));
        let ra = pa.and_then(|p| results_after.remove(&page_key(p.effective_url())));
        let mut diff = PageExtractionDiff {
            url: url.clone(),
            change: ExtractionChange::Unchanged,
            reason: None,
            causes: Vec::new(),
            fields: Vec::new(),
            before_extraction_id: rb.as_ref().map(|r| r.extraction_id.clone()),
            after_extraction_id: ra.as_ref().map(|r| r.extraction_id.clone()),
            before: None,
            after: None,
        };
        match (rb, ra) {
            (None, None) => continue,
            (None, Some(a)) => {
                diff.change = ExtractionChange::Added;
                diff.reason = Some(missing(pb));
                diff.after = Some(a.data);
                summary.added += 1;
            }
            (Some(b), None) => {
                diff.change = ExtractionChange::Removed;
                diff.reason = Some(missing(pa));
                diff.before = Some(b.data);
                summary.removed += 1;
            }
            (Some(b), Some(a)) => {
                diff.causes = causes(&b, &a);
                diff.fields = diff_values(&b.data, &a.data);
                if diff.fields.is_empty() {
                    summary.unchanged += 1;
                    if !options.include_unchanged {
                        continue;
                    }
                } else {
                    diff.change = ExtractionChange::Changed;
                    summary.changed += 1;
                    for cause in &diff.causes {
                        *summary
                            .changed_by
                            .entry(cause.as_str().to_owned())
                            .or_default() += 1;
                    }
                }
                diff.before = Some(b.data);
                diff.after = Some(a.data);
            }
        }
        pages.push(diff);
    }
    Ok(ExtractionRunDiff {
        before,
        after,
        summary,
        pages,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn record(id: &str, html: &str, text: &str, key: &str, data: Value) -> ResultRecord {
        ResultRecord {
            observed_at_ms: 1,
            page_url: "https://e.com/p".into(),
            reused: false,
            content_sha256: html.into(),
            source_ref: None,
            extraction_id: id.into(),
            cache_key: key.into(),
            extracted_at_ms: 1,
            input_sha256: text.into(),
            setup: ExtractionSetup {
                provider: "ollama".into(),
                model: "m".into(),
                endpoint: "http://h".into(),
                temperature: "0".into(),
                max_tokens: None,
                schema_sha256: "s".into(),
                extractor: "quillsift/0".into(),
            },
            data,
        }
    }

    #[test]
    fn attributes_each_difference_to_its_cause() {
        let base = record("ex_1", "h1", "t1", "k1", json!({}));
        let with = |f: &dyn Fn(&mut ResultRecord)| {
            let mut r = base.clone();
            r.extraction_id = "ex_2".into();
            f(&mut r);
            causes(&base, &r)
        };
        assert_eq!(causes(&base, &base), []);
        assert_eq!(
            with(&|r| {
                r.content_sha256 = "h2".into();
                r.input_sha256 = "t2".into();
                r.cache_key = "k2".into();
            }),
            [Cause::Page]
        );
        assert_eq!(
            with(&|r| {
                r.input_sha256 = "t2".into();
                r.cache_key = "k2".into();
            }),
            [Cause::TextExtraction],
            "same HTML, other text"
        );
        assert_eq!(
            with(&|r| {
                r.setup.schema_sha256 = "s2".into();
                r.setup.model = "m2".into();
                r.cache_key = "k2".into();
            }),
            [Cause::Schema, Cause::Model]
        );
        assert_eq!(
            with(&|r| {
                r.setup.temperature = "0.7".into();
                r.cache_key = "k2".into();
            }),
            [Cause::Settings]
        );
        assert_eq!(with(&|r| r.cache_key = "k2".into()), [Cause::Prompt]);
        assert_eq!(with(&|_| {}), [Cause::Rerun]);
        assert_eq!(
            with(&|r| {
                r.content_sha256 = "h2".into();
            }),
            [Cause::Rerun],
            "markup-only change: the request is the same"
        );
    }

    #[test]
    fn diffs_fields_by_json_pointer() {
        let before = json!({
            "name": "Widget",
            "price": 10,
            "tags": ["a", "b"],
            "offers": [{"seller": "x", "price": 10}],
            "a/b": 1,
            "gone": true
        });
        let after = json!({
            "name": "Widget",
            "price": 10.0,
            "tags": ["a", "new", "b"],
            "offers": [{"seller": "x", "price": 12}],
            "a/b": 2,
            "stock": 5
        });
        let fields = diff_values(&before, &after);
        let summary: Vec<(String, FieldChangeKind)> =
            fields.iter().map(|f| (f.path.clone(), f.change)).collect();
        assert_eq!(
            summary,
            [
                ("/a~1b".to_owned(), FieldChangeKind::Changed),
                ("/gone".to_owned(), FieldChangeKind::Removed),
                ("/offers/0/price".to_owned(), FieldChangeKind::Changed),
                ("/tags/1".to_owned(), FieldChangeKind::Added),
                ("/stock".to_owned(), FieldChangeKind::Added),
            ],
            "10 and 10.0 are equal; one inserted tag is one change"
        );
        let price = &fields[2];
        assert_eq!(
            (&price.before, &price.after),
            (&Some(json!(10)), &Some(json!(12)))
        );
        assert_eq!(diff_values(&before, &before), []);
        assert_eq!(
            diff_values(&json!({"x": [1, 2]}), &json!({"x": "text"})),
            [FieldChange {
                path: "/x".into(),
                change: FieldChangeKind::Changed,
                before: Some(json!([1, 2])),
                after: Some(json!("text")),
            }]
        );
        assert_eq!(
            diff_values(&json!(["a", "b", "b"]), &json!(["b"])),
            [
                FieldChange {
                    path: "/0".into(),
                    change: FieldChangeKind::Removed,
                    before: Some(json!("a")),
                    after: None,
                },
                FieldChange {
                    path: "/2".into(),
                    change: FieldChangeKind::Removed,
                    before: Some(json!("b")),
                    after: None,
                },
            ],
            "duplicates are matched one to one"
        );
    }
}
