//! Command-line surface.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use url::Url;

/// `QuillSift` command-line interface.
#[derive(Debug, Parser)]
#[command(
    name = "quillsift",
    version,
    about = "Self-hosted deterministic scraping and schema-validated LLM extraction"
)]
pub struct Cli {
    /// Subcommand to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Available subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Fetch a URL and print deterministic content.
    Fetch(FetchArgs),
    /// Fetch a URL and extract schema-validated JSON with an LLM.
    Extract(ExtractArgs),
    /// Legacy bounded crawl; prefer `MudFish` for new crawling and JS rendering.
    Crawl(CrawlArgs),
}

/// Output formats for `fetch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Markdown rendering of the main content.
    Markdown,
    /// Normalized visible text.
    Text,
    /// Full structured result as JSON.
    Json,
}

/// Which part of the page `text` and `markdown` cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Content {
    /// The main content, without navigation, sidebars and banners.
    Main,
    /// The whole page.
    Full,
}

impl From<Content> for quillsift_html::ContentScope {
    fn from(content: Content) -> Self {
        match content {
            Content::Main => Self::Main,
            Content::Full => Self::FullPage,
        }
    }
}

/// Arguments for `fetch`.
#[derive(Debug, Args)]
pub struct FetchArgs {
    /// URL to fetch.
    pub url: Url,
    /// Allow loopback/private destinations (trusted deployments only).
    #[arg(long)]
    pub allow_private: bool,
    /// Output format.
    #[arg(long, value_enum, default_value_t = Format::Markdown)]
    pub format: Format,
    /// Part of the page that text and Markdown cover.
    #[arg(long, value_enum, default_value_t = Content::Main)]
    pub content: Content,
}

/// Arguments for `crawl`.
#[derive(Debug, Args)]
pub struct CrawlArgs {
    /// Seed URL.
    pub url: Url,
    /// Maximum link-following depth from the seed.
    #[arg(long, default_value_t = 1)]
    pub max_depth: u32,
    /// Maximum number of pages fetched in one job.
    #[arg(long, default_value_t = 50)]
    pub max_pages: usize,
    /// Allow links and redirects to leave the seed origin.
    #[arg(long)]
    pub cross_origin: bool,
    /// Ignore `robots.txt` rules.
    #[arg(long)]
    pub ignore_robots: bool,
    /// Delay between requests to the same host, in milliseconds.
    #[arg(long)]
    pub crawl_delay_ms: Option<u64>,
    /// Maximum number of in-flight requests.
    #[arg(long, default_value_t = 4)]
    pub concurrency: usize,
    /// Allow loopback/private destinations (trusted deployments only).
    #[arg(long)]
    pub allow_private: bool,
    /// Output format.
    #[arg(long, value_enum, default_value_t = Format::Json)]
    pub format: Format,
}

/// Supported LLM providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Provider {
    /// `OpenAI` `/chat/completions` protocol.
    Openai,
    /// Local Ollama `/api/chat` protocol.
    Ollama,
}

/// Arguments for `extract`.
#[derive(Debug, Args)]
pub struct ExtractArgs {
    /// URL to fetch; with `--html-file`, the page's URL (not fetched).
    pub url: Url,
    /// Extract from this HTML file instead of fetching the URL, e.g. a page
    /// saved by a crawler. Capped at the same size as a fetched page.
    #[arg(long)]
    pub html_file: Option<PathBuf>,
    /// Path to a JSON Schema file (at most 256 KiB).
    #[arg(long)]
    pub schema: PathBuf,
    /// LLM provider protocol.
    #[arg(long, value_enum, default_value_t = Provider::Openai)]
    pub provider: Provider,
    /// Provider base URL (no credentials).
    #[arg(long, default_value = "https://api.openai.com/v1")]
    pub base_url: String,
    /// Model identifier.
    #[arg(long)]
    pub model: String,
    /// Environment variable holding the bearer token (`OpenAI` provider only).
    #[arg(long, default_value = "OPENAI_API_KEY")]
    pub api_key_env: String,
    /// Allow loopback/private destinations (trusted deployments only).
    #[arg(long)]
    pub allow_private: bool,
    /// Total model calls, including the first attempt.
    #[arg(long, default_value_t = 3)]
    pub max_attempts: u32,
    /// Sampling temperature (defaults to 0.0).
    #[arg(long)]
    pub temperature: Option<f32>,
    /// Maximum document characters sent to the model.
    #[arg(long)]
    pub max_input_chars: Option<usize>,
    /// Part of the page sent to the model.
    #[arg(long, value_enum, default_value_t = Content::Main)]
    pub content: Content,
    /// Print `{"data": ..., "provenance": ...}` with the source URL, fetch
    /// time, content hash, extractor version and model.
    #[arg(long)]
    pub provenance: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn parses_fetch_with_defaults() {
        let cli = Cli::try_parse_from(["quillsift", "fetch", "https://example.com"]).unwrap();
        match cli.command {
            Command::Fetch(args) => {
                assert_eq!(args.format, Format::Markdown);
                assert!(!args.allow_private);
                assert_eq!(args.content, Content::Main);
                assert_eq!(args.url.as_str(), "https://example.com/");
            }
            Command::Extract(_) | Command::Crawl(_) => panic!("expected fetch"),
        }
    }

    #[test]
    fn parses_fetch_full_page_content() {
        let cli = Cli::try_parse_from([
            "quillsift",
            "fetch",
            "https://example.com",
            "--content",
            "full",
        ])
        .unwrap();
        match cli.command {
            Command::Fetch(args) => assert_eq!(args.content, Content::Full),
            Command::Extract(_) | Command::Crawl(_) => panic!("expected fetch"),
        }
        assert!(Cli::try_parse_from([
            "quillsift",
            "fetch",
            "https://example.com",
            "--content",
            "all",
        ])
        .is_err());
    }

    #[test]
    fn parses_crawl_options() {
        let cli = Cli::try_parse_from([
            "quillsift",
            "crawl",
            "https://example.com",
            "--max-depth",
            "2",
            "--max-pages",
            "5",
            "--cross-origin",
            "--ignore-robots",
            "--crawl-delay-ms",
            "250",
            "--concurrency",
            "2",
            "--format",
            "text",
        ])
        .unwrap();
        match cli.command {
            Command::Crawl(args) => {
                assert_eq!(args.max_depth, 2);
                assert_eq!(args.max_pages, 5);
                assert!(args.cross_origin);
                assert!(args.ignore_robots);
                assert_eq!(args.crawl_delay_ms, Some(250));
                assert_eq!(args.concurrency, 2);
                assert_eq!(args.format, Format::Text);
            }
            Command::Fetch(_) | Command::Extract(_) => panic!("expected crawl"),
        }
    }

    #[test]
    fn parses_extract_options() {
        let cli = Cli::try_parse_from([
            "quillsift",
            "extract",
            "https://example.com",
            "--schema",
            "schema.json",
            "--provider",
            "ollama",
            "--base-url",
            "http://localhost:11434",
            "--model",
            "llama3",
            "--allow-private",
            "--max-attempts",
            "5",
            "--temperature",
            "0.2",
        ])
        .unwrap();
        match cli.command {
            Command::Extract(args) => {
                assert_eq!(args.provider, Provider::Ollama);
                assert_eq!(args.model, "llama3");
                assert_eq!(args.max_attempts, 5);
                assert!(args.allow_private);
                assert_eq!(args.temperature, Some(0.2));
                assert!(args.html_file.is_none());
            }
            Command::Fetch(_) | Command::Crawl(_) => panic!("expected extract"),
        }
    }

    #[test]
    fn parses_extract_from_html_file() {
        let cli = Cli::try_parse_from([
            "quillsift",
            "extract",
            "https://example.com/page",
            "--html-file",
            "page.html",
            "--schema",
            "schema.json",
            "--model",
            "m",
        ])
        .unwrap();
        match cli.command {
            Command::Extract(args) => {
                assert_eq!(args.html_file, Some(PathBuf::from("page.html")));
                assert_eq!(args.url.as_str(), "https://example.com/page");
            }
            Command::Fetch(_) | Command::Crawl(_) => panic!("expected extract"),
        }
    }

    #[test]
    fn extract_requires_schema_and_model() {
        assert!(Cli::try_parse_from(["quillsift", "extract", "https://example.com"]).is_err());
        assert!(Cli::try_parse_from([
            "quillsift",
            "extract",
            "https://example.com",
            "--schema",
            "schema.json"
        ])
        .is_err());
    }

    #[test]
    fn rejects_unknown_provider_and_format() {
        assert!(Cli::try_parse_from([
            "quillsift",
            "extract",
            "https://example.com",
            "--schema",
            "schema.json",
            "--model",
            "m",
            "--provider",
            "unknown"
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "quillsift",
            "fetch",
            "https://example.com",
            "--format",
            "xml"
        ])
        .is_err());
    }
}
