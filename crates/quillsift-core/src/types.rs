//! Domain types shared across `QuillSift` crates.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

/// Name and version of this extractor, recorded in [`Provenance`].
pub const EXTRACTOR: &str = concat!("quillsift/", env!("CARGO_PKG_VERSION"));

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// A successfully fetched document.
#[derive(Debug, Clone)]
pub struct Document {
    /// The final URL after redirects.
    pub url: Url,
    /// The HTTP status code.
    pub status: u16,
    /// The `Content-Type` header, when present.
    pub content_type: Option<String>,
    /// The document body (HTML or other text).
    pub html: String,
    /// When the document was fetched.
    pub fetched_at: SystemTime,
}

impl Document {
    /// Creates a new document.
    pub fn new(url: Url, status: u16, content_type: Option<String>, html: String) -> Self {
        Self {
            url,
            status,
            content_type,
            html,
            fetched_at: SystemTime::now(),
        }
    }

    /// Where this document came from and how it was processed.
    pub fn provenance(&self) -> Provenance {
        Provenance {
            source_url: self.url.clone(),
            fetched_at_ms: Some(
                self.fetched_at
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            ),
            http_status: Some(self.status),
            content_sha256: sha256_hex(self.html.as_bytes()),
            extractor: EXTRACTOR.to_owned(),
            llm: None,
        }
    }
}

/// Where extracted content came from, so downstream systems can trace it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// The final URL after redirects, or the page URL the caller gave for
    /// HTML it supplied.
    pub source_url: Url,
    /// Fetch time, milliseconds since the Unix epoch. Absent for
    /// caller-supplied HTML unless the caller passed it (for example from
    /// the crawler that fetched the page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at_ms: Option<u64>,
    /// The HTTP status code of the fetch. Absent for caller-supplied HTML
    /// unless the caller passed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// SHA-256 of the fetched body (or of the caller-supplied HTML),
    /// lowercase hex.
    pub content_sha256: String,
    /// The extractor and its version, e.g. `quillsift/0.4.0`.
    pub extractor: String,
    /// Set when an LLM produced the output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm: Option<LlmProvenance>,
}

impl Provenance {
    /// Provenance for HTML that `QuillSift` did not fetch: the caller supplied
    /// it, along with the page URL and, when known, when and with what status
    /// it was fetched. `content_sha256` hashes `html` as given, so for pages
    /// fetched over plain HTTP it matches a crawler's hash of the same body.
    pub fn for_supplied_html(
        source_url: Url,
        html: &str,
        fetched_at_ms: Option<u64>,
        http_status: Option<u16>,
    ) -> Self {
        Self {
            source_url,
            fetched_at_ms,
            http_status,
            content_sha256: sha256_hex(html.as_bytes()),
            extractor: EXTRACTOR.to_owned(),
            llm: None,
        }
    }
}

/// The model call behind an LLM extraction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProvenance {
    /// `openai` (or a compatible API) or `ollama`.
    pub provider: String,
    /// The model name as sent to the provider.
    pub model: String,
    /// SHA-256 of the JSON schema as compact JSON with sorted keys, lowercase hex.
    pub schema_sha256: String,
    /// With an extraction store: the stored result returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_id: Option<String>,
    /// With an extraction store: when the model produced the result,
    /// milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extracted_at_ms: Option<u64>,
    /// `true` when the stored result was returned without calling the model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reused: bool,
}

impl LlmProvenance {
    /// The provenance of a model call; the extraction-store fields start
    /// empty.
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        schema_sha256: String,
    ) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            schema_sha256,
            extraction_id: None,
            extracted_at_ms: None,
            reused: false,
        }
    }
}

/// Deterministic, LLM-free metadata extracted from a document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metadata {
    /// The document `<title>`.
    pub title: Option<String>,
    /// The `meta[name=description]` value.
    pub description: Option<String>,
    /// The declared canonical URL, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical: Option<Url>,
    /// The document language (`<html lang>`), if present.
    pub language: Option<String>,
    /// The declared author, if present.
    pub author: Option<String>,
}

/// The result of deterministically processing a document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Extracted {
    /// The URL the content came from.
    pub url: Url,
    /// Normalized visible text.
    pub text: String,
    /// Markdown rendering of the content.
    pub markdown: String,
    /// Outbound links, absolutized against `url`.
    pub links: Vec<Url>,
    /// Image URLs, absolutized against `url`.
    pub images: Vec<Url>,
    /// Deterministic metadata.
    pub metadata: Metadata,
    /// Fetch provenance; absent for caller-supplied HTML.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provenance_hashes_the_fetched_body() {
        let doc = Document::new(
            Url::parse("https://example.com/").unwrap(),
            200,
            None,
            "abc".into(),
        );
        let p = doc.provenance();
        assert_eq!(
            p.content_sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(p.http_status, Some(200));
        assert!(p.fetched_at_ms.is_some_and(|ms| ms > 0));
        assert!(p.extractor.starts_with("quillsift/"));
        let json = serde_json::to_value(&p).unwrap();
        assert!(json.get("llm").is_none());
    }

    #[test]
    fn supplied_html_provenance_omits_unknown_fetch_fields() {
        let url = Url::parse("https://example.com/page").unwrap();
        let p = Provenance::for_supplied_html(url.clone(), "abc", None, None);
        assert_eq!(p.source_url, url);
        assert_eq!(
            p.content_sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let json = serde_json::to_value(&p).unwrap();
        assert!(json.get("fetched_at_ms").is_none());
        assert!(json.get("http_status").is_none());

        let p = Provenance::for_supplied_html(url, "abc", Some(1_700_000_000_000), Some(200));
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["fetched_at_ms"], 1_700_000_000_000_u64);
        assert_eq!(json["http_status"], 200);
    }

    #[test]
    fn document_records_fetch_time() {
        let url = Url::parse("https://example.com/").unwrap();
        let doc = Document::new(url, 200, Some("text/html".into()), "<html></html>".into());
        assert_eq!(doc.status, 200);
        assert!(doc.fetched_at <= SystemTime::now());
    }

    #[test]
    fn metadata_omits_absent_canonical_when_serialized() {
        let meta = Metadata::default();
        let json = serde_json::to_string(&meta).unwrap();
        assert!(!json.contains("canonical"));
        assert!(json.contains("\"title\":null"));
    }

    #[test]
    fn metadata_roundtrips() {
        let meta = Metadata {
            title: Some("Example".into()),
            description: Some("desc".into()),
            canonical: Some(Url::parse("https://example.com/").unwrap()),
            language: Some("en".into()),
            author: None,
        };
        let json = serde_json::to_string(&meta).unwrap();
        let back: Metadata = serde_json::from_str(&json).unwrap();
        assert_eq!(meta, back);
    }
}
