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
            fetched_at_ms: self
                .fetched_at
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            http_status: self.status,
            content_sha256: sha256_hex(self.html.as_bytes()),
            extractor: EXTRACTOR.to_owned(),
            llm: None,
        }
    }
}

/// Where extracted content came from, so downstream systems can trace it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// The final URL after redirects.
    pub source_url: Url,
    /// Fetch time, milliseconds since the Unix epoch.
    pub fetched_at_ms: u64,
    /// The HTTP status code of the fetch.
    pub http_status: u16,
    /// SHA-256 of the fetched body, lowercase hex.
    pub content_sha256: String,
    /// The extractor and its version, e.g. `quillsift/0.4.0`.
    pub extractor: String,
    /// Set when an LLM produced the output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm: Option<LlmProvenance>,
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
        assert_eq!(p.http_status, 200);
        assert!(p.fetched_at_ms > 0);
        assert!(p.extractor.starts_with("quillsift/"));
        let json = serde_json::to_value(&p).unwrap();
        assert!(json.get("llm").is_none());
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
