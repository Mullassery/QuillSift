//! Choosing which part of a page the text and Markdown cover.
//!
//! [`ContentScope::Main`] runs a Readability-style extractor
//! ([`dom_smoothie`], a Rust port of Mozilla Readability) to find the content
//! a reader came for, and drops navigation, sidebars, related-story lists and
//! cookie notices. Readability is tuned for articles: on listings, forums and
//! other pages without a dominant block of prose it can keep a fragment. Its
//! result is only used when it holds a real share of the page; otherwise the
//! largest semantic container (`<article>`, `<main>`, …) is used, and then the
//! whole page.

use std::panic::{self, AssertUnwindSafe};
use std::str::FromStr;

use dom_smoothie::dom_query::Document;
use dom_smoothie::{Config, Readability};
use scraper::{ElementRef, Html};
use url::Url;

use quillsift_core::ScrapeError;

use crate::text;

/// Which part of a document `text` and `markdown` cover.
///
/// Links, images and metadata always come from the whole document.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ContentScope {
    /// The main content only, without navigation, sidebars, banners and
    /// other boilerplate.
    #[default]
    Main,
    /// Everything visible on the page except scripts, styles, `<nav>`,
    /// `<header>`, `<footer>`, `<aside>` and forms in the text; Markdown
    /// covers the whole document.
    FullPage,
}

impl ContentScope {
    /// The name used by the CLI and the Python bindings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::FullPage => "full",
        }
    }
}

impl FromStr for ContentScope {
    type Err = ScrapeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "main" => Ok(Self::Main),
            "full" => Ok(Self::FullPage),
            other => Err(ScrapeError::Config(format!(
                "unknown content scope `{other}`; expected `main` or `full`"
            ))),
        }
    }
}

/// Cookie and consent notices. They sit outside the article but often next
/// to it, where Readability's sibling pass would pick them up.
const CONSENT_SELECTOR: &str = "[id*=cookie i], [class*=cookie i], [id*=consent i], \
     [class*=consent i], [id*=gdpr i], [class*=gdpr i]";

/// Documents with more elements than this skip Readability and use the
/// container heuristic, which is linear in the document size.
const MAX_ELEMENTS: usize = 100_000;

/// Readability's own threshold: a result this long is accepted outright.
const MIN_MAIN_CHARS: usize = 500;

/// A shorter Readability result must hold at least 1/`MIN_MAIN_SHARE` of the
/// page text, or it is taken to be a fragment of a non-article page.
const MIN_MAIN_SHARE: usize = 4;

/// The part of the document that `text` and `markdown` are built from.
pub(crate) struct Selection {
    /// HTML to convert to Markdown.
    pub html: String,
    /// Visible text, whitespace-normalized.
    pub text: String,
}

/// Selects the HTML and text for `scope`.
pub(crate) fn select(html: &str, base: &Url, scope: ContentScope) -> Selection {
    match scope {
        ContentScope::FullPage => Selection {
            html: html.to_owned(),
            text: text::page_text(&Html::parse_document(html)),
        },
        ContentScope::Main => select_main(html, base),
    }
}

fn select_main(html: &str, base: &Url) -> Selection {
    let document = Document::from(html);
    document.select(CONSENT_SELECTOR).remove();
    let cleaned = document.html().to_string();

    let page = Html::parse_document(&cleaned);
    let page_text = text::page_text(&page);

    if let Some(article_html) = readability(document, base) {
        let article_text = text::visible_text(&Html::parse_document(&article_html));
        if is_main_content(article_text.len(), page_text.len()) {
            return Selection {
                html: article_html,
                text: article_text,
            };
        }
    }

    if let Some((container, container_text)) = text::main_container(&page) {
        if is_main_content(container_text.len(), page_text.len()) {
            return Selection {
                html: ElementRef::html(&container),
                text: container_text,
            };
        }
    }

    Selection {
        html: cleaned,
        text: page_text,
    }
}

fn is_main_content(main_len: usize, page_len: usize) -> bool {
    main_len > 0 && (main_len >= MIN_MAIN_CHARS || main_len * MIN_MAIN_SHARE >= page_len)
}

/// Runs Readability, returning the article HTML. Any failure, including a
/// panic inside the extractor, means "no article": the caller falls back.
fn readability(document: Document, base: &Url) -> Option<String> {
    let config = Config {
        max_elements_to_parse: MAX_ELEMENTS,
        ..Config::default()
    };
    panic::catch_unwind(AssertUnwindSafe(|| {
        let mut readability =
            Readability::with_document(document, Some(base.as_str()), Some(config)).ok()?;
        readability
            .parse()
            .ok()
            .map(|article| article.content.to_string())
    }))
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    fn base() -> Url {
        Url::parse("https://example.com/post").unwrap()
    }

    const PROSE: &str = "<p>The actual article body starts here, with a full sentence of \
        meaningful prose that a reader came for, and it keeps going for a while.</p>\
        <p>A second paragraph continues the story with more substantive detail, so the \
        extractor has enough text to work with and score this block above the rest.</p>\
        <p>A third paragraph adds still more prose, which is what article pages are made \
        of and what boilerplate around them usually lacks entirely.</p>";

    #[test]
    fn main_scope_drops_sidebars_and_cookie_notices() {
        let html = format!(
            r#"<html><body>
              <div class="sidebar"><h3>Related</h3><ul>
                <li><a href="/a">Ten other stories you may like</a></li>
                <li><a href="/b">Subscribe now for more</a></li>
              </ul></div>
              <article><h1>Real title</h1>{PROSE}</article>
              <div class="cookie-banner">We use cookies to improve your experience.</div>
            </body></html>"#
        );
        let selection = select(&html, &base(), ContentScope::Main);
        assert!(selection.text.contains("Real title"));
        assert!(selection.text.contains("third paragraph"));
        assert!(!selection.text.contains("other stories"));
        assert!(!selection.text.contains("cookies"));
        assert!(!selection.html.contains("other stories"));
        assert!(!selection.html.contains("cookies"));
    }

    #[test]
    fn article_header_stays_in_the_text() {
        let html = format!(
            r"<html><body><nav>Site menu</nav>
               <section><div><header><h2>Get started</h2></header>{PROSE}</div></section>
               </body></html>"
        );
        let selection = select(&html, &base(), ContentScope::Main);
        assert!(
            selection.text.starts_with("Get started"),
            "{}",
            selection.text
        );
        assert!(!selection.text.contains("Site menu"));
    }

    #[test]
    fn full_page_scope_keeps_everything_visible() {
        let html = format!(
            r#"<html><body><div class="sidebar">Ten other stories</div>
               <article>{PROSE}</article></body></html>"#
        );
        let selection = select(&html, &base(), ContentScope::FullPage);
        assert!(selection.text.contains("Ten other stories"));
        assert!(selection.html.contains("Ten other stories"));
    }

    #[test]
    fn short_readability_fragment_falls_back_to_the_page() {
        // A listing-style page: many short items, no prose block. Readability
        // keeps a sliver of it; the fallback keeps the page.
        let mut items = String::new();
        for i in 0..30 {
            write!(
                items,
                "<tr><td><a href=\"/item/{i}\">Item number {i}</a></td><td>{i} points</td></tr>"
            )
            .unwrap();
        }
        let html = format!(
            "<html><body><table>{items}</table><p>\"a short quote\" -someone</p></body></html>"
        );
        let selection = select(&html, &base(), ContentScope::Main);
        assert!(selection.text.contains("Item number 0"));
        assert!(selection.text.contains("Item number 29"));
    }

    #[test]
    fn scope_parses_from_its_names() {
        assert_eq!("main".parse::<ContentScope>().unwrap(), ContentScope::Main);
        assert_eq!(
            "full".parse::<ContentScope>().unwrap(),
            ContentScope::FullPage
        );
        assert!("all".parse::<ContentScope>().is_err());
        assert_eq!(ContentScope::FullPage.as_str(), "full");
    }

    #[test]
    fn share_rule() {
        assert!(!is_main_content(0, 0));
        assert!(is_main_content(MIN_MAIN_CHARS, 100_000));
        assert!(is_main_content(100, 400));
        assert!(!is_main_content(68, 400));
    }
}
