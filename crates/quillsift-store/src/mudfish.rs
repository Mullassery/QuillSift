//! Read-only access to a `MudFish` snapshot store, through `MudFish`'s
//! `docs/SNAPSHOT_FORMAT.md` (version 1) rather than its Rust crates.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use quillsift_core::{Result, ScrapeError};

use crate::db_err;

/// The snapshot format version this reader understands.
pub const SNAPSHOT_FORMAT_VERSION: &str = "1";

/// A crawl run recorded in the snapshot store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRun {
    /// The crawl's id.
    pub run_id: String,
    /// `complete`, `truncated`, `failed` or `running`.
    pub status: String,
    /// Why a truncated run stopped.
    pub truncated_by: Option<String>,
    /// Unix ms.
    pub started_at_ms: u64,
}

/// Why a page of a run is not extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// Status 404 or 410.
    Gone,
    /// Another status, a fetch error, or the host was unavailable.
    Unavailable,
    /// robots.txt forbids it.
    Blocked,
    /// Fetched successfully, but not HTML.
    NotHtml,
    /// Its body was purged from the snapshot store.
    Purged,
    /// An outcome this reader does not know.
    NotObserved,
}

impl SkipReason {
    /// The reason as written in results.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gone => "gone",
            Self::Unavailable => "unavailable",
            Self::Blocked => "blocked",
            Self::NotHtml => "not_html",
            Self::Purged => "purged",
            Self::NotObserved => "not_observed",
        }
    }
}

/// One page of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotPage {
    /// The page's identity in the snapshot store.
    pub url: String,
    /// Where the page ended after redirects.
    pub final_url: Option<String>,
    /// `MudFish`'s `outcome`.
    pub outcome: String,
    /// HTTP status, `304` for `not_modified`.
    pub status_code: Option<u16>,
    /// Response content type.
    pub content_type: Option<String>,
    /// When the crawler observed the page (Unix ms).
    pub observed_at_ms: u64,
    /// SHA-256 of the raw body.
    pub body_sha256: Option<String>,
    /// SHA-256 of the rendered DOM, when the page was rendered.
    pub rendered_sha256: Option<String>,
}

impl SnapshotPage {
    /// `None` when the page should be extracted; otherwise why not. Does not
    /// check whether the body is still stored (see [`SnapshotReader::html`]).
    pub fn skip_reason(&self) -> Option<SkipReason> {
        let ok = match self.outcome.as_str() {
            "not_modified" => true,
            "fetched" => match self.status_code {
                Some(200..=299) => true,
                Some(404 | 410) => return Some(SkipReason::Gone),
                _ => return Some(SkipReason::Unavailable),
            },
            "fetch_error" | "host_unavailable" => return Some(SkipReason::Unavailable),
            "robots_disallowed" => return Some(SkipReason::Blocked),
            _ => return Some(SkipReason::NotObserved),
        };
        let html = self
            .content_type
            .as_deref()
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("html"));
        (ok && !html).then_some(SkipReason::NotHtml)
    }

    /// The URL to resolve links against and to record as `source_url`.
    pub fn effective_url(&self) -> &str {
        self.final_url.as_deref().unwrap_or(&self.url)
    }
}

/// A `MudFish` snapshot store, opened read-only.
pub struct SnapshotReader {
    dir: PathBuf,
    conn: Connection,
}

impl SnapshotReader {
    /// Opens the store in `dir`.
    ///
    /// # Errors
    /// [`ScrapeError::Config`] when `dir` is not a snapshot store of a
    /// supported version.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        let db = dir.join("snapshots.sqlite");
        if !db.is_file() {
            return Err(ScrapeError::Config(format!(
                "{} is not a MudFish snapshot store",
                dir.display()
            )));
        }
        let conn = Connection::open_with_flags(
            &db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| db_err(&e))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))
            .map_err(|e| db_err(&e))?;
        let version: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'format_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| db_err(&e))?;
        if version.as_deref() != Some(SNAPSHOT_FORMAT_VERSION) {
            return Err(ScrapeError::Config(format!(
                "snapshot store format version {} is not supported (expected {SNAPSHOT_FORMAT_VERSION})",
                version.as_deref().unwrap_or("<missing>")
            )));
        }
        Ok(Self { dir, conn })
    }

    /// All runs, oldest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub fn runs(&self) -> Result<Vec<SnapshotRun>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT run_id, status, truncated_by, started_at_ms FROM runs \
                 ORDER BY started_at_ms, run_id",
            )
            .map_err(|e| db_err(&e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SnapshotRun {
                    run_id: row.get(0)?,
                    status: row.get(1)?,
                    truncated_by: row.get(2)?,
                    started_at_ms: u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                })
            })
            .map_err(|e| db_err(&e))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| db_err(&e))
    }

    /// Resolves a run id, a unique prefix of one, `latest` or `previous`.
    ///
    /// # Errors
    /// [`ScrapeError::Config`] when nothing or more than one run matches.
    pub fn resolve_run(&self, reference: &str) -> Result<SnapshotRun> {
        let runs = self.runs()?;
        let found: Vec<&SnapshotRun> = match reference {
            "latest" => runs.last().into_iter().collect(),
            "previous" => runs.iter().rev().nth(1).into_iter().collect(),
            "" => Vec::new(),
            prefix => match runs.iter().find(|r| r.run_id == prefix) {
                Some(exact) => vec![exact],
                None => runs
                    .iter()
                    .filter(|r| r.run_id.starts_with(prefix))
                    .collect(),
            },
        };
        match found.as_slice() {
            [run] => Ok((*run).clone()),
            [] => Err(ScrapeError::Config(format!(
                "no snapshot run matches `{reference}`"
            ))),
            many => Err(ScrapeError::Config(format!(
                "`{reference}` matches {} snapshot runs; use more of the run id",
                many.len()
            ))),
        }
    }

    /// Every page of `run_id`, ordered by URL.
    ///
    /// # Errors
    /// Fails on a database error.
    pub fn pages(&self, run_id: &str) -> Result<Vec<SnapshotPage>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT url, final_url, outcome, status_code, content_type, observed_at_ms, \
                 body_sha256, rendered_sha256 FROM snapshots WHERE run_id = ?1 ORDER BY url",
            )
            .map_err(|e| db_err(&e))?;
        let rows = stmt
            .query_map(params![run_id], |row| {
                Ok(SnapshotPage {
                    url: row.get(0)?,
                    final_url: row.get(1)?,
                    outcome: row.get(2)?,
                    status_code: row
                        .get::<_, Option<i64>>(3)?
                        .and_then(|code| u16::try_from(code).ok()),
                    content_type: row.get(4)?,
                    observed_at_ms: u64::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
                    body_sha256: row.get(6)?,
                    rendered_sha256: row.get(7)?,
                })
            })
            .map_err(|e| db_err(&e))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| db_err(&e))
    }

    /// A handle for reading page bodies; it does not use the database, so
    /// it can be shared across concurrent tasks.
    pub fn blobs(&self) -> Blobs {
        Blobs {
            dir: self.dir.join("blobs"),
        }
    }
}

/// Reads stored page bodies of a snapshot store.
#[derive(Debug, Clone)]
pub struct Blobs {
    dir: PathBuf,
}

impl Blobs {
    /// The HTML `MudFish` parsed for `page` (the rendered DOM when there is
    /// one), or `None` when it was purged. Invalid UTF-8 is replaced.
    ///
    /// # Errors
    /// Fails on an I/O error other than a missing file.
    pub fn html(&self, page: &SnapshotPage) -> Result<Option<String>> {
        let Some(sha) = page
            .rendered_sha256
            .as_deref()
            .or(page.body_sha256.as_deref())
        else {
            return Ok(None);
        };
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        match std::fs::read(self.dir.join(&sha[..2]).join(sha)) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(outcome: &str, status: Option<u16>, ct: &str) -> SnapshotPage {
        SnapshotPage {
            url: "https://e.com/".into(),
            final_url: None,
            outcome: outcome.into(),
            status_code: status,
            content_type: Some(ct.into()),
            observed_at_ms: 1,
            body_sha256: None,
            rendered_sha256: None,
        }
    }

    #[test]
    fn classifies_snapshots_like_the_format_says() {
        let html = "text/html; charset=utf-8";
        assert_eq!(page("fetched", Some(200), html).skip_reason(), None);
        assert_eq!(page("not_modified", Some(304), html).skip_reason(), None);
        assert_eq!(
            page("fetched", Some(200), "application/pdf").skip_reason(),
            Some(SkipReason::NotHtml)
        );
        assert_eq!(
            page("fetched", Some(410), html).skip_reason(),
            Some(SkipReason::Gone)
        );
        assert_eq!(
            page("fetched", Some(503), html).skip_reason(),
            Some(SkipReason::Unavailable)
        );
        assert_eq!(
            page("fetch_error", None, html).skip_reason(),
            Some(SkipReason::Unavailable)
        );
        assert_eq!(
            page("robots_disallowed", None, html).skip_reason(),
            Some(SkipReason::Blocked)
        );
        assert_eq!(
            page("something_new", None, html).skip_reason(),
            Some(SkipReason::NotObserved)
        );
    }

    #[test]
    fn rejects_directories_that_are_not_stores() {
        let dir =
            std::env::temp_dir().join(format!("quillsift-not-a-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(matches!(
            SnapshotReader::open(&dir),
            Err(ScrapeError::Config(_))
        ));
        let _ = std::fs::remove_dir_all(dir);
    }
}
