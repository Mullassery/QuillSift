//! Deterministic main-content text extraction.

use ego_tree::NodeRef;
use scraper::node::Node;
use scraper::{ElementRef, Html, Selector};

/// Elements whose text is never visible.
const INVISIBLE_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "canvas", "iframe",
];

/// Elements whose text is never part of the main content.
const NOISE_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "canvas", "iframe", "nav", "footer",
    "header", "aside", "form",
];

/// Containers that mark the main content. The one with the most text wins;
/// `body` is only the fallback when none of them has any text, because it
/// contains every other candidate and would otherwise always win.
const CANDIDATES: &[&str] = &[
    "article",
    "main",
    "[role=\"main\"]",
    "[role=\"article\"]",
    "#content",
    ".content",
];

fn collect(node: NodeRef<'_, Node>, skip: &[&str], out: &mut String) {
    match node.value() {
        Node::Text(text) => {
            out.push_str(&text.text);
            out.push(' ');
        }
        Node::Element(element) => {
            if skip.contains(&element.name()) {
                return;
            }
            for child in node.children() {
                collect(child, skip, out);
            }
        }
        _ => {}
    }
}

/// Returns the visible text of an element, without noise elements.
pub(crate) fn element_text(element: &ElementRef<'_>) -> String {
    let mut out = String::new();
    collect(**element, NOISE_TAGS, &mut out);
    normalize_whitespace(&out)
}

/// Returns all visible text of a document, skipping only scripts, styles and
/// other elements that never render as text. Used for content that an
/// extractor has already cleaned, where a `<header>` holds the title.
pub(crate) fn visible_text(doc: &Html) -> String {
    let mut out = String::new();
    collect(*doc.root_element(), INVISIBLE_TAGS, &mut out);
    normalize_whitespace(&out)
}

/// Collapses runs of whitespace into single spaces and trims the result.
pub fn normalize_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out.trim_end().to_string()
}

/// Returns the semantic container (`<article>`, `<main>`, `role="main"`, …)
/// with the most text, if any has text.
pub(crate) fn main_container<'a>(doc: &'a Html) -> Option<(ElementRef<'a>, String)> {
    let mut best: Option<(ElementRef<'a>, String)> = None;
    for candidate in CANDIDATES {
        let Ok(selector) = Selector::parse(candidate) else {
            continue;
        };
        for element in doc.select(&selector) {
            let text = element_text(&element);
            if text.len() > best.as_ref().map_or(0, |(_, best)| best.len()) {
                best = Some((element, text));
            }
        }
    }
    best
}

/// Returns the visible text of the whole page: the `<body>` without
/// navigation, headers, footers, sidebars, forms and scripts.
pub fn page_text(doc: &Html) -> String {
    let Ok(selector) = Selector::parse("body") else {
        return String::new();
    };
    match doc.select(&selector).next() {
        Some(body) => element_text(&body),
        None => String::new(),
    }
}

/// Extracts the main text of a document using a deterministic container
/// heuristic: the semantic container with the most text, or the page text
/// when the document has none. No JavaScript is executed and no network is
/// used.
///
/// [`crate::StructuralExtractor`] uses a Readability-style extractor first and
/// falls back to this heuristic.
pub fn main_text(doc: &Html) -> String {
    main_container(doc).map_or_else(|| page_text(doc), |(_, text)| text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_article_over_body_and_drops_noise() {
        let html = r"
            <html><body>
              <nav>navigation links</nav>
              <article><h1>Real title</h1><p>The actual article body text.</p></article>
              <footer>footer text</footer>
              <script>var secret = 1;</script>
            </body></html>";
        let doc = Html::parse_document(html);
        let text = main_text(&doc);
        assert!(text.contains("Real title"));
        assert!(text.contains("actual article body"));
        assert!(!text.contains("navigation"));
        assert!(!text.contains("footer text"));
        assert!(!text.contains("secret"));
    }

    #[test]
    fn article_wins_over_body_with_other_text() {
        // Regression: `body` contains the article, so "most text wins" over a
        // list that included `body` always returned the whole page.
        let html = r#"
            <html><body>
              <div class="sidebar">Ten other stories you may like</div>
              <article><h1>Real title</h1><p>The actual article body text.</p></article>
              <div class="banner">Subscribe now</div>
            </body></html>"#;
        let doc = Html::parse_document(html);
        let text = main_text(&doc);
        assert_eq!(text, "Real title The actual article body text.");
        assert!(page_text(&doc).contains("Ten other stories"));
    }

    #[test]
    fn falls_back_to_body_when_no_main_container() {
        let html = "<html><body><div>plain content here</div></body></html>";
        let doc = Html::parse_document(html);
        assert_eq!(main_text(&doc), "plain content here");
    }

    #[test]
    fn visible_text_keeps_headers_and_skips_scripts() {
        let doc = Html::parse_document(
            "<div><header><h2>Title</h2></header><p>Body</p><script>x()</script></div>",
        );
        assert_eq!(visible_text(&doc), "Title Body");
    }

    #[test]
    fn whitespace_is_collapsed() {
        assert_eq!(normalize_whitespace("  a\n\n   b\tc  "), "a b c");
    }
}
