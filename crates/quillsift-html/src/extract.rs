//! The deterministic [`Extractor`] implementation.

use scraper::Html;
use url::Url;

use quillsift_core::{Extracted, Extractor, Result};

use crate::content::{self, ContentScope};
use crate::{canonical, links, markdown, metadata};

/// Extracts content from HTML without any LLM or network access.
///
/// By default `text` and `markdown` cover the page's main content
/// ([`ContentScope::Main`]); links, images and metadata always come from the
/// whole document.
#[derive(Debug, Default, Clone, Copy)]
pub struct StructuralExtractor {
    scope: ContentScope,
}

impl StructuralExtractor {
    /// Creates an extractor for the main content.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an extractor whose text and Markdown cover `scope`.
    pub fn with_scope(scope: ContentScope) -> Self {
        Self { scope }
    }

    /// Returns the content scope.
    pub fn scope(&self) -> ContentScope {
        self.scope
    }
}

impl Extractor for StructuralExtractor {
    fn extract(&self, html: &str, base: &Url) -> Result<Extracted> {
        let doc = Html::parse_document(html);
        let metadata = metadata::extract(&doc, base);
        let (links, images) = links::extract(&doc, base);
        let selection = content::select(html, base, self.scope);
        let text = selection.text;
        let markdown = markdown::to_markdown(&selection.html)?;

        Ok(Extracted {
            url: canonical::canonicalize(base),
            text,
            markdown,
            links,
            images,
            metadata,
            provenance: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_everything_in_one_pass() {
        let html = r#"<!doctype html>
          <html lang="en">
            <head>
              <title>Sample</title>
              <meta name="description" content="Sample page">
              <link rel="canonical" href="https://example.com/canonical">
            </head>
            <body>
              <main>
                <h1>Sample heading</h1>
                <p>Body text with a <a href="/link">link</a>.</p>
                <img src="/pic.png">
              </main>
              <script>ignore()</script>
            </body>
          </html>"#;
        let base = Url::parse("https://example.com/page").unwrap();
        let extracted = StructuralExtractor::new().extract(html, &base).unwrap();

        assert_eq!(extracted.metadata.title.as_deref(), Some("Sample"));
        assert_eq!(
            extracted.metadata.canonical.as_ref().map(Url::as_str),
            Some("https://example.com/canonical")
        );
        assert!(extracted.text.contains("Sample heading"));
        assert!(!extracted.text.contains("ignore"));
        assert!(extracted.markdown.contains("# Sample heading"));
        assert_eq!(extracted.links.len(), 1);
        assert_eq!(extracted.links[0].as_str(), "https://example.com/link");
        assert_eq!(extracted.images.len(), 1);
        assert_eq!(extracted.url.as_str(), "https://example.com/page");
    }

    const BOILERPLATE_PAGE: &str = r#"<html><head><title>Story</title></head><body>
        <header><a href="/">Home</a> <a href="/news">News</a></header>
        <div class="sidebar"><h3>Related</h3><ul>
          <li><a href="/a">Ten other stories you may like</a></li>
          <li><a href="/b">Trending today</a></li>
        </ul></div>
        <article><h1>Real title</h1>
          <p>The actual article body starts here, with a full sentence of meaningful
             prose that a reader came for, and it keeps going for a while longer.</p>
          <p>A second paragraph continues the story with more substantive detail, so
             there is a clear block of prose for the extractor to find.</p>
          <table><tr><th>Year</th><th>Value</th></tr><tr><td>2025</td><td>42</td></tr></table>
        </article>
        <div id="cookie-notice">We use cookies to improve your experience.</div>
        <footer>Copyright 2026</footer>
      </body></html>"#;

    #[test]
    fn main_content_excludes_boilerplate_from_text_and_markdown() {
        let base = Url::parse("https://example.com/story").unwrap();
        let extracted = StructuralExtractor::new()
            .extract(BOILERPLATE_PAGE, &base)
            .unwrap();

        for output in [&extracted.text, &extracted.markdown] {
            assert!(output.contains("Real title"), "{output}");
            assert!(output.contains("second paragraph"), "{output}");
            assert!(!output.contains("other stories"), "{output}");
            assert!(!output.contains("Trending"), "{output}");
            assert!(!output.contains("cookies"), "{output}");
            assert!(!output.contains("Copyright"), "{output}");
        }
        assert!(
            extracted.markdown.contains("| Year | Value |"),
            "{}",
            extracted.markdown
        );
        // Links and metadata still describe the whole page.
        assert!(extracted.links.iter().any(|link| link.path() == "/a"));
        assert_eq!(extracted.metadata.title.as_deref(), Some("Story"));
    }

    #[test]
    fn full_page_scope_keeps_the_whole_page() {
        let base = Url::parse("https://example.com/story").unwrap();
        let extracted = StructuralExtractor::with_scope(ContentScope::FullPage)
            .extract(BOILERPLATE_PAGE, &base)
            .unwrap();
        assert!(extracted.text.contains("other stories"));
        assert!(extracted.markdown.contains("other stories"));
        assert!(extracted.markdown.contains("Copyright"));
    }

    #[test]
    fn malformed_html_does_not_panic_and_drops_unsafe_links() {
        let html = "<html><body><p>unclosed <div><a href='javascript:alert(1)'>x</a>\
                    <a href='/ok'>ok</a> & <img src='data:image/png;base64,AA'>";
        let base = Url::parse("https://example.com/").unwrap();
        let extracted = StructuralExtractor::new().extract(html, &base).unwrap();

        assert_eq!(extracted.links.len(), 1);
        assert_eq!(extracted.links[0].as_str(), "https://example.com/ok");
        assert_eq!(extracted.images.len(), 0);
    }
}
