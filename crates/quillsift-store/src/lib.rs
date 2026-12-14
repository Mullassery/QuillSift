//! # quillsift-store
//!
//! An extraction store remembers every validated LLM extraction result,
//! keyed by the exact request the model received, so an unchanged page is
//! answered without calling the model again. It also reads `MudFish` snapshot
//! stores, so a crawl's pages can be extracted without fetching them.
//!
//! The on-disk format is specified in `docs/EXTRACTION_STORE_FORMAT.md`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod diff;
mod mudfish;
mod run;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use quillsift_core::{sha256_hex, LlmProvenance, Result, ScrapeError, EXTRACTOR};
use quillsift_extract::LlmExtractor;
use quillsift_llm::{ChatModel, ChatRequest};

pub use diff::{
    causes, diff_runs, diff_values, history, Cause, ExtractionChange, ExtractionDiffSummary,
    ExtractionRunDiff, ExtractionSetup, FieldChange, FieldChangeKind, HistoryEntry, MissingReason,
    PageExtractionDiff, ResultRecord, RunDiffOptions,
};
pub use mudfish::{Blobs, PurgedPage, SkipReason, SnapshotPage, SnapshotReader, SnapshotRun};
pub use run::{extract_run, PageResult, PageStatus, RunExtraction, RunOptions, RunSummary};

/// The format version this crate reads and writes.
pub const FORMAT_VERSION: u32 = 1;

const DB_FILE: &str = "extractions.sqlite";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn db_err(err: &rusqlite::Error) -> ScrapeError {
    ScrapeError::Unsupported(format!("extraction store: {err}"))
}

/// SHA-256 of a schema as recorded in provenance and the store: compact
/// JSON with sorted keys.
pub fn schema_sha256(schema: &Value) -> String {
    sha256_hex(schema.to_string().as_bytes())
}

/// The temperature as the shortest string that round-trips an `f32`.
fn temperature_text(temperature: f32) -> String {
    format!("{temperature}")
}

/// What identifies one model request; see the format document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestIdentity {
    /// `openai` or `ollama`.
    pub provider: String,
    /// The model name as sent to the provider.
    pub model: String,
    /// The LLM base URL, trailing `/` removed.
    pub endpoint: String,
}

impl RequestIdentity {
    /// Builds an identity, normalizing the endpoint.
    pub fn new(provider: &str, model: &str, endpoint: &str) -> Self {
        Self {
            provider: provider.to_owned(),
            model: model.to_owned(),
            endpoint: endpoint.trim().trim_end_matches('/').to_owned(),
        }
    }

    /// The cache key of `request` sent to this provider, model and endpoint.
    pub fn cache_key(&self, request: &ChatRequest) -> String {
        // serde_json's map keeps keys sorted, as the format requires.
        let key = serde_json::json!({
            "endpoint": self.endpoint,
            "max_tokens": request.max_tokens,
            "model": self.model,
            "provider": self.provider,
            "system": request.system,
            "temperature": temperature_text(request.temperature),
            "user": request.user,
        });
        sha256_hex(key.to_string().as_bytes())
    }
}

/// One stored extraction result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredExtraction {
    /// `ex_` followed by 24 hex characters.
    pub extraction_id: String,
    /// The request's cache key.
    pub cache_key: String,
    /// When the model produced the result (Unix ms).
    pub created_at_ms: u64,
    /// SHA-256 of the schema (compact JSON, sorted keys).
    pub schema_sha256: String,
    /// SHA-256 of the page text given to the extractor.
    pub input_sha256: String,
    /// `quillsift/<version>` that made the call.
    pub extractor: String,
    /// The validated result.
    pub data: Value,
}

/// One use of the store for a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    /// When the call happened (Unix ms).
    pub observed_at_ms: u64,
    /// The page the result is for.
    pub page_url: String,
    /// The stored result used.
    pub extraction_id: String,
    /// The stored result was returned without calling the model.
    pub reused: bool,
    /// SHA-256 of the page HTML.
    pub content_sha256: String,
    /// Where the page came from, e.g. `mudfish:<run_id>`.
    pub source_ref: Option<String>,
}

/// What [`ExtractionStore::purge_page`] removed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeReport {
    /// The page, as recorded in the store.
    pub page_url: String,
    /// Observations of the page deleted.
    pub observations_deleted: u64,
    /// Stored results deleted.
    pub extractions_deleted: u64,
    /// Stored results kept because another page with identical text still
    /// uses them.
    pub extractions_shared: u64,
    /// The write-ahead log was emptied, so no copy of the deleted rows is
    /// left in it. `false` when another connection was reading the store;
    /// the next purge or checkpoint completes it.
    pub wal_checkpointed: bool,
}

/// The form a page URL takes in the store: parsed and serialized when it
/// parses, as given otherwise.
fn page_key(url: &str) -> String {
    Url::parse(url.trim()).map_or_else(|_| url.trim().to_owned(), |u| u.to_string())
}

/// An extraction store directory. Safe to share across threads.
pub struct ExtractionStore {
    dir: PathBuf,
    conn: Mutex<Connection>,
    counter: AtomicU64,
}

impl ExtractionStore {
    /// Opens (creating if needed) the store in `dir`.
    ///
    /// # Errors
    /// Fails if the directory or database cannot be created, or the store
    /// has another format version.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let conn = Connection::open(dir.join(DB_FILE)).map_err(|e| db_err(&e))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| db_err(&e))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))
            .map_err(|e| db_err(&e))?;
        // Deleted rows are overwritten, not just unlinked, so a purge
        // leaves no readable copy in the database file.
        conn.pragma_update(None, "secure_delete", "ON")
            .map_err(|e| db_err(&e))?;
        conn.execute_batch(SCHEMA).map_err(|e| db_err(&e))?;
        let version: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'format_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| db_err(&e))?;
        match version {
            None => {
                conn.execute(
                    "INSERT INTO meta (key, value) VALUES ('format_version', ?1)",
                    params![FORMAT_VERSION.to_string()],
                )
                .map_err(|e| db_err(&e))?;
            }
            Some(v) if v == FORMAT_VERSION.to_string() => {}
            Some(v) => {
                return Err(ScrapeError::Config(format!(
                "extraction store format version {v} is not supported (expected {FORMAT_VERSION})"
            )))
            }
        }
        Ok(Self {
            dir,
            conn: Mutex::new(conn),
            counter: AtomicU64::new(0),
        })
    }

    /// The store directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        // Each statement is atomic; a panic elsewhere cannot leave the
        // connection half-written.
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The newest stored result for `cache_key`.
    ///
    /// # Errors
    /// Fails on a database error or a corrupt row.
    pub fn lookup(&self, cache_key: &str) -> Result<Option<StoredExtraction>> {
        let row = self
            .conn()
            .query_row(
                "SELECT extraction_id, cache_key, created_at_ms, schema_sha256, input_sha256, \
                 extractor, data_json FROM extractions WHERE cache_key = ?1 \
                 ORDER BY created_at_ms DESC, rowid DESC LIMIT 1",
                params![cache_key],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| db_err(&e))?;
        row.map(
            |(extraction_id, cache_key, created, schema_sha256, input_sha256, extractor, data)| {
                Ok(StoredExtraction {
                    extraction_id,
                    cache_key,
                    created_at_ms: u64::try_from(created).unwrap_or(0),
                    schema_sha256,
                    input_sha256,
                    extractor,
                    data: serde_json::from_str(&data).map_err(|err| {
                        ScrapeError::Parse(format!("stored extraction is not JSON: {err}"))
                    })?,
                })
            },
        )
        .transpose()
    }

    /// Stores a new validated result and returns it.
    ///
    /// # Errors
    /// Fails on a database error.
    #[allow(clippy::too_many_arguments)]
    pub fn insert(
        &self,
        cache_key: &str,
        identity: &RequestIdentity,
        request: &ChatRequest,
        schema_sha256: &str,
        input_sha256: &str,
        data: &Value,
    ) -> Result<StoredExtraction> {
        let created_at_ms = now_ms();
        let seed = format!(
            "{cache_key}:{created_at_ms}:{}:{}",
            std::process::id(),
            self.counter.fetch_add(1, Ordering::Relaxed)
        );
        let extraction_id = format!("ex_{}", &sha256_hex(seed.as_bytes())[..24]);
        self.conn()
            .execute(
                "INSERT INTO extractions (extraction_id, cache_key, created_at_ms, provider, \
                 model, endpoint, temperature, max_tokens, schema_sha256, input_sha256, \
                 extractor, data_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    extraction_id,
                    cache_key,
                    i64::try_from(created_at_ms).unwrap_or(i64::MAX),
                    identity.provider,
                    identity.model,
                    identity.endpoint,
                    temperature_text(request.temperature),
                    request.max_tokens,
                    schema_sha256,
                    input_sha256,
                    EXTRACTOR,
                    data.to_string(),
                ],
            )
            .map_err(|e| db_err(&e))?;
        Ok(StoredExtraction {
            extraction_id,
            cache_key: cache_key.to_owned(),
            created_at_ms,
            schema_sha256: schema_sha256.to_owned(),
            input_sha256: input_sha256.to_owned(),
            extractor: EXTRACTOR.to_owned(),
            data: data.clone(),
        })
    }

    /// Records one use of a stored result.
    ///
    /// # Errors
    /// Fails on a database error.
    pub fn observe(&self, observation: &Observation) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO observations (observed_at_ms, page_url, extraction_id, reused, \
                 content_sha256, source_ref) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    i64::try_from(observation.observed_at_ms).unwrap_or(i64::MAX),
                    observation.page_url,
                    observation.extraction_id,
                    observation.reused,
                    observation.content_sha256,
                    observation.source_ref,
                ],
            )
            .map_err(|e| db_err(&e))?;
        Ok(())
    }

    /// Whether `page_url` was purged. Results for a purged page are never
    /// stored or reused again.
    ///
    /// # Errors
    /// Fails on a database error.
    pub fn is_purged(&self, page_url: &str) -> Result<bool> {
        self.conn()
            .query_row(
                "SELECT 1 FROM purged_pages WHERE page_url = ?1",
                params![page_key(page_url)],
                |_| Ok(()),
            )
            .optional()
            .map(|row| row.is_some())
            .map_err(|e| db_err(&e))
    }

    /// Deletes everything stored about `page_url` (an erasure request):
    /// its observations, and every stored result made from its text unless
    /// another page with identical text still uses that result. The URL is
    /// kept as a tombstone, so later calls neither store nor reuse results
    /// for it. Purging a page the store has never seen records the tombstone.
    ///
    /// # Errors
    /// Fails on a database error; nothing is deleted then.
    pub fn purge_page(&self, page_url: &str) -> Result<PurgeReport> {
        let key = page_key(page_url);
        let mut conn = self.conn();
        let tx = conn.transaction().map_err(|e| db_err(&e))?;
        let report = (|| -> rusqlite::Result<PurgeReport> {
            // Every result this page's text produced, including refreshed
            // and never-observed rows with the same cache key.
            let keys: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT DISTINCT e.cache_key FROM observations o \
                     JOIN extractions e ON e.extraction_id = o.extraction_id \
                     WHERE o.page_url = ?1",
                )?;
                let rows = stmt.query_map(params![key], |row| row.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let observations_deleted =
                tx.execute("DELETE FROM observations WHERE page_url = ?1", params![key])?;
            let mut extractions_deleted = 0;
            let mut extractions_shared = 0;
            for cache_key in &keys {
                extractions_deleted += tx.execute(
                    "DELETE FROM extractions WHERE cache_key = ?1 AND extraction_id NOT IN \
                     (SELECT extraction_id FROM observations)",
                    params![cache_key],
                )?;
                extractions_shared += tx.query_row(
                    "SELECT COUNT(*) FROM extractions WHERE cache_key = ?1",
                    params![cache_key],
                    |row| row.get::<_, i64>(0),
                )?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO purged_pages (page_url, purged_at_ms) VALUES (?1, ?2)",
                params![key, i64::try_from(now_ms()).unwrap_or(i64::MAX)],
            )?;
            Ok(PurgeReport {
                page_url: key.clone(),
                observations_deleted: observations_deleted as u64,
                extractions_deleted: extractions_deleted as u64,
                extractions_shared: u64::try_from(extractions_shared).unwrap_or(0),
                wal_checkpointed: false,
            })
        })()
        .map_err(|e| db_err(&e))?;
        tx.commit().map_err(|e| db_err(&e))?;
        // The log still holds the pages as they were before the purge.
        let busy: i64 = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .map_err(|e| db_err(&e))?;
        Ok(PurgeReport {
            wal_checkpointed: busy == 0,
            ..report
        })
    }

    fn records(&self, filter: &str, value: &str) -> Result<Vec<diff::ResultRecord>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT o.observed_at_ms, o.page_url, o.reused, o.content_sha256, o.source_ref, \
                 e.extraction_id, e.cache_key, e.created_at_ms, e.input_sha256, e.provider, \
                 e.model, e.endpoint, e.temperature, e.max_tokens, e.schema_sha256, \
                 e.extractor, e.data_json FROM observations o \
                 JOIN extractions e ON e.extraction_id = o.extraction_id \
                 WHERE {filter} = ?1 ORDER BY o.observed_at_ms, o.rowid"
            ))
            .map_err(|e| db_err(&e))?;
        let rows = stmt
            .query_map(params![value], |row| {
                let data: String = row.get(16)?;
                Ok((
                    diff::ResultRecord {
                        observed_at_ms: u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
                        page_url: row.get(1)?,
                        reused: row.get(2)?,
                        content_sha256: row.get(3)?,
                        source_ref: row.get(4)?,
                        extraction_id: row.get(5)?,
                        cache_key: row.get(6)?,
                        extracted_at_ms: u64::try_from(row.get::<_, i64>(7)?).unwrap_or(0),
                        input_sha256: row.get(8)?,
                        setup: diff::ExtractionSetup {
                            provider: row.get(9)?,
                            model: row.get(10)?,
                            endpoint: row.get(11)?,
                            temperature: row.get(12)?,
                            max_tokens: row.get(13)?,
                            schema_sha256: row.get(14)?,
                            extractor: row.get(15)?,
                        },
                        data: Value::Null,
                    },
                    data,
                ))
            })
            .map_err(|e| db_err(&e))?;
        rows.map(|row| {
            let (mut record, data) = row.map_err(|e| db_err(&e))?;
            record.data = serde_json::from_str(&data).map_err(|err| {
                ScrapeError::Parse(format!("stored extraction is not JSON: {err}"))
            })?;
            Ok(record)
        })
        .collect()
    }

    /// Every use of the store for `page_url`, with its result, oldest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub fn records_for_page(&self, page_url: &str) -> Result<Vec<diff::ResultRecord>> {
        self.records("o.page_url", &page_key(page_url))
    }

    /// Every use of the store recorded with `source_ref` (e.g.
    /// `mudfish:<run_id>`), with its result, oldest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub fn records_for_source(&self, source_ref: &str) -> Result<Vec<diff::ResultRecord>> {
        self.records("o.source_ref", source_ref)
    }

    /// Every observation of `page_url`, oldest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub fn observations(&self, page_url: &str) -> Result<Vec<Observation>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT observed_at_ms, page_url, extraction_id, reused, content_sha256, \
                 source_ref FROM observations WHERE page_url = ?1 ORDER BY observed_at_ms, rowid",
            )
            .map_err(|e| db_err(&e))?;
        let rows = stmt
            .query_map(params![page_url], |row| {
                Ok(Observation {
                    observed_at_ms: u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
                    page_url: row.get(1)?,
                    extraction_id: row.get(2)?,
                    reused: row.get(3)?,
                    content_sha256: row.get(4)?,
                    source_ref: row.get(5)?,
                })
            })
            .map_err(|e| db_err(&e))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| db_err(&e))
    }
}

const SCHEMA: &str = r"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS extractions (
    extraction_id TEXT PRIMARY KEY,
    cache_key TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    endpoint TEXT NOT NULL,
    temperature TEXT NOT NULL,
    max_tokens INTEGER,
    schema_sha256 TEXT NOT NULL,
    input_sha256 TEXT NOT NULL,
    extractor TEXT NOT NULL,
    data_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_extractions_key ON extractions(cache_key, created_at_ms);
CREATE TABLE IF NOT EXISTS observations (
    observed_at_ms INTEGER NOT NULL,
    page_url TEXT NOT NULL,
    extraction_id TEXT NOT NULL,
    reused INTEGER NOT NULL,
    content_sha256 TEXT NOT NULL,
    source_ref TEXT
);
CREATE INDEX IF NOT EXISTS idx_observations_page ON observations(page_url, observed_at_ms);
CREATE INDEX IF NOT EXISTS idx_observations_extraction ON observations(extraction_id);
CREATE INDEX IF NOT EXISTS idx_observations_source ON observations(source_ref, observed_at_ms);
CREATE TABLE IF NOT EXISTS purged_pages (
    page_url TEXT PRIMARY KEY,
    purged_at_ms INTEGER NOT NULL
);
";

/// How a cached extraction call uses the store.
pub struct CacheUse<'a> {
    /// The store.
    pub store: &'a ExtractionStore,
    /// Ask the model even when a stored result exists, and store the new one.
    pub refresh: bool,
    /// Recorded on the observation, e.g. `mudfish:<run_id>`.
    pub source_ref: Option<String>,
}

/// The page an extraction is for, as recorded in observations.
pub struct PageRef<'a> {
    /// The page's URL (provenance `source_url`).
    pub url: &'a Url,
    /// SHA-256 of the page HTML (provenance `content_sha256`).
    pub content_sha256: &'a str,
}

/// Runs `extractor` on `text`, answering from `cache` when the same request
/// was answered before. Fills the store fields of `llm`.
///
/// Without a cache this is a plain extraction.
///
/// # Errors
/// The extractor's errors, or a store error.
pub async fn extract_cached<M: ChatModel>(
    extractor: &LlmExtractor<M>,
    identity: &RequestIdentity,
    llm: &mut LlmProvenance,
    text: &str,
    page: &PageRef<'_>,
    cache: Option<&CacheUse<'_>>,
) -> Result<Value> {
    let Some(cache) = cache else {
        return extractor.extract(text).await;
    };
    if cache.store.is_purged(page.url.as_str())? {
        // An erased page: extract, but keep nothing.
        return extractor.extract(text).await;
    }
    let request = extractor.prompt(text);
    let key = identity.cache_key(&request);
    let mut reused = false;
    let stored = match cache.store.lookup(&key)? {
        Some(stored) if !cache.refresh => {
            reused = true;
            stored
        }
        _ => {
            let data = extractor.extract(text).await?;
            cache.store.insert(
                &key,
                identity,
                &request,
                &llm.schema_sha256,
                &sha256_hex(text.as_bytes()),
                &data,
            )?
        }
    };
    cache.store.observe(&Observation {
        observed_at_ms: now_ms(),
        page_url: page.url.to_string(),
        extraction_id: stored.extraction_id.clone(),
        reused,
        content_sha256: page.content_sha256.to_owned(),
        source_ref: cache.source_ref.clone(),
    })?;
    llm.extraction_id = Some(stored.extraction_id);
    llm.extracted_at_ms = Some(stored.created_at_ms);
    llm.reused = reused;
    Ok(stored.data)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use async_trait::async_trait;
    use quillsift_extract::ExtractionConfig;
    use serde_json::json;

    use super::*;

    struct Counting {
        calls: AtomicUsize,
        reply: String,
    }

    #[async_trait]
    impl ChatModel for Counting {
        fn provider(&self) -> &'static str {
            "test"
        }
        fn model(&self) -> &'static str {
            "m"
        }
        async fn complete(&self, _request: &ChatRequest) -> Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.reply.clone())
        }
    }

    fn temp_dir() -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "quillsift-store-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn schema() -> Value {
        json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]})
    }

    fn extractor(reply: &str, temperature: f32) -> LlmExtractor<Counting> {
        LlmExtractor::new(
            Counting {
                calls: AtomicUsize::new(0),
                reply: reply.to_owned(),
            },
            schema(),
            ExtractionConfig {
                temperature,
                ..ExtractionConfig::default()
            },
        )
        .unwrap()
    }

    fn llm() -> LlmProvenance {
        LlmProvenance::new("ollama", "m", sha256_hex(schema().to_string().as_bytes()))
    }

    fn file_contains(dir: &Path, needle: &str) -> bool {
        std::fs::read_dir(dir).unwrap().any(|entry| {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
        })
    }

    #[tokio::test]
    async fn purge_erases_a_page_and_keeps_shared_results() {
        let dir = temp_dir();
        let store = ExtractionStore::open(&dir).unwrap();
        let id = RequestIdentity::new("ollama", "m", "http://h");
        let (a, b) = (
            Url::parse("https://e.com/a").unwrap(),
            Url::parse("https://e.com/b").unwrap(),
        );
        let cache = CacheUse {
            store: &store,
            refresh: false,
            source_ref: None,
        };
        let private = extractor(r#"{"name":"Jane Private Doe"}"#, 0.0);
        let shared = extractor(r#"{"name":"Shared"}"#, 0.0);
        let page = |url| PageRef {
            url,
            content_sha256: "h",
        };
        // `a` alone has the private text, refreshed once (two rows); `a` and
        // `b` both have the shared text.
        for refresh in [false, true] {
            let cache = CacheUse {
                store: &store,
                refresh,
                source_ref: None,
            };
            extract_cached(
                &private,
                &id,
                &mut llm(),
                "private text",
                &page(&a),
                Some(&cache),
            )
            .await
            .unwrap();
        }
        for url in [&a, &b] {
            extract_cached(
                &shared,
                &id,
                &mut llm(),
                "shared text",
                &page(url),
                Some(&cache),
            )
            .await
            .unwrap();
        }
        assert!(file_contains(&dir, "Jane Private Doe"));

        let report = store.purge_page("https://e.com/a").unwrap();
        assert_eq!(
            report,
            PurgeReport {
                page_url: "https://e.com/a".into(),
                observations_deleted: 3,
                extractions_deleted: 2,
                extractions_shared: 1,
                wal_checkpointed: true,
            }
        );
        assert_eq!(store.observations("https://e.com/a").unwrap(), []);
        assert_eq!(store.observations("https://e.com/b").unwrap().len(), 1);
        assert!(store.is_purged("https://e.com/a").unwrap());
        assert!(!store.is_purged("https://e.com/b").unwrap());
        assert!(
            !file_contains(&dir, "Jane Private Doe"),
            "no copy left in the database or its log"
        );

        // Later calls for `a` neither reuse nor store anything.
        let mut prov = llm();
        extract_cached(
            &shared,
            &id,
            &mut prov,
            "shared text",
            &page(&a),
            Some(&cache),
        )
        .await
        .unwrap();
        assert_eq!(prov.extraction_id, None);
        assert!(!prov.reused);
        assert_eq!(shared.model().calls.load(Ordering::SeqCst), 2);
        assert_eq!(store.observations("https://e.com/a").unwrap(), []);

        // Purging again, or a page never seen, only records the tombstone.
        let again = store.purge_page("https://e.com/a").unwrap();
        assert_eq!(
            (again.observations_deleted, again.extractions_deleted),
            (0, 0)
        );
        let unseen = store.purge_page("https://e.com/new").unwrap();
        assert_eq!(unseen.page_url, "https://e.com/new");
        assert!(store.is_purged("https://e.com/new").unwrap());
        drop(store);
        let reopened = ExtractionStore::open(&dir).unwrap();
        assert!(
            reopened.is_purged("https://e.com/a").unwrap(),
            "tombstone persists"
        );
    }

    #[test]
    fn cache_key_covers_every_request_input() {
        let id = RequestIdentity::new("ollama", "m", "http://h:11434/");
        assert_eq!(id.endpoint, "http://h:11434");
        let base = ChatRequest::new("sys", "user");
        let key = id.cache_key(&base);
        assert_eq!(key, id.cache_key(&base.clone()), "deterministic");
        assert_eq!(
            key,
            sha256_hex(
                br#"{"endpoint":"http://h:11434","max_tokens":null,"model":"m","provider":"ollama","system":"sys","temperature":"0","user":"user"}"#
            ),
            "matches the documented form"
        );
        let variants = [
            id.cache_key(&ChatRequest::new("sys2", "user")),
            id.cache_key(&ChatRequest::new("sys", "user2")),
            id.cache_key(&base.clone().with_temperature(0.7)),
            id.cache_key(&base.clone().with_max_tokens(10)),
            RequestIdentity::new("openai", "m", "http://h:11434").cache_key(&base),
            RequestIdentity::new("ollama", "m2", "http://h:11434").cache_key(&base),
            RequestIdentity::new("ollama", "m", "http://other").cache_key(&base),
        ];
        for variant in &variants {
            assert_ne!(variant, &key);
        }
        assert_eq!(temperature_text(0.7), "0.7");
    }

    #[tokio::test]
    async fn unchanged_input_is_answered_from_the_store() {
        let dir = temp_dir();
        let store = ExtractionStore::open(&dir).unwrap();
        let id = RequestIdentity::new("ollama", "m", "http://h");
        let url = Url::parse("https://e.com/p").unwrap();
        let page = PageRef {
            url: &url,
            content_sha256: "abc",
        };
        let cache = CacheUse {
            store: &store,
            refresh: false,
            source_ref: Some("mudfish:r1".into()),
        };
        let ex = extractor(r#"{"name":"Widget"}"#, 0.0);

        let mut first = llm();
        let a = extract_cached(&ex, &id, &mut first, "page text", &page, Some(&cache))
            .await
            .unwrap();
        let mut second = llm();
        let b = extract_cached(&ex, &id, &mut second, "page text", &page, Some(&cache))
            .await
            .unwrap();
        assert_eq!(a, json!({"name": "Widget"}));
        assert_eq!(a, b);
        assert_eq!(
            ex.model().calls.load(Ordering::SeqCst),
            1,
            "second call reused"
        );
        assert!(!first.reused && second.reused);
        assert_eq!(first.extraction_id, second.extraction_id);
        assert_eq!(first.extracted_at_ms, second.extracted_at_ms);

        // Changed text: the model is asked again.
        let mut third = llm();
        extract_cached(&ex, &id, &mut third, "new text", &page, Some(&cache))
            .await
            .unwrap();
        assert_eq!(ex.model().calls.load(Ordering::SeqCst), 2);
        assert_ne!(third.extraction_id, first.extraction_id);

        // A different temperature is a different request.
        let warm = extractor(r#"{"name":"Widget"}"#, 0.5);
        let mut fourth = llm();
        extract_cached(&warm, &id, &mut fourth, "page text", &page, Some(&cache))
            .await
            .unwrap();
        assert_eq!(warm.model().calls.load(Ordering::SeqCst), 1);

        // Refresh asks the model and the new row becomes the one reused.
        let refresh = CacheUse {
            store: &store,
            refresh: true,
            source_ref: None,
        };
        let mut fifth = llm();
        extract_cached(&ex, &id, &mut fifth, "page text", &page, Some(&refresh))
            .await
            .unwrap();
        assert_eq!(ex.model().calls.load(Ordering::SeqCst), 3);
        assert!(!fifth.reused);
        let mut sixth = llm();
        extract_cached(&ex, &id, &mut sixth, "page text", &page, Some(&cache))
            .await
            .unwrap();
        assert_eq!(sixth.extraction_id, fifth.extraction_id);

        let history = store.observations("https://e.com/p").unwrap();
        assert_eq!(history.len(), 6);
        assert_eq!(
            history.iter().map(|o| o.reused).collect::<Vec<_>>(),
            [false, true, false, false, false, true]
        );
        assert_eq!(history[0].source_ref.as_deref(), Some("mudfish:r1"));
        assert_eq!(history[0].content_sha256, "abc");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn failed_extractions_are_not_stored() {
        let dir = temp_dir();
        let store = ExtractionStore::open(&dir).unwrap();
        let id = RequestIdentity::new("ollama", "m", "http://h");
        let url = Url::parse("https://e.com/p").unwrap();
        let page = PageRef {
            url: &url,
            content_sha256: "abc",
        };
        let cache = CacheUse {
            store: &store,
            refresh: false,
            source_ref: None,
        };
        let bad = extractor("not json", 0.0);
        let mut prov = llm();
        assert!(
            extract_cached(&bad, &id, &mut prov, "t", &page, Some(&cache))
                .await
                .is_err()
        );
        assert_eq!(store.observations("https://e.com/p").unwrap(), []);
        let key = id.cache_key(&bad.prompt("t"));
        assert!(store.lookup(&key).unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reopening_keeps_rows_and_rejects_other_versions() {
        let dir = temp_dir();
        let store = ExtractionStore::open(&dir).unwrap();
        let id = RequestIdentity::new("ollama", "m", "http://h");
        let request = ChatRequest::new("s", "u");
        let key = id.cache_key(&request);
        let stored = store
            .insert(&key, &id, &request, "s1", "i1", &json!({"a": 1}))
            .unwrap();
        assert!(stored.extraction_id.starts_with("ex_") && stored.extraction_id.len() == 27);
        drop(store);
        let store = ExtractionStore::open(&dir).unwrap();
        assert_eq!(store.lookup(&key).unwrap().unwrap(), stored);
        store
            .conn()
            .execute(
                "UPDATE meta SET value = '9' WHERE key = 'format_version'",
                [],
            )
            .unwrap();
        drop(store);
        assert!(ExtractionStore::open(&dir).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
