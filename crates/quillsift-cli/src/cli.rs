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
    /// Extract every page of a `MudFish` snapshot run, calling the model only
    /// for pages whose input changed. Prints one JSON object per page, then a
    /// summary line.
    ExtractChanged(ExtractChangedArgs),
    /// Delete everything an extraction store holds about pages (erasure
    /// requests). Purged URLs are never stored or reused again.
    PurgeExtractions(PurgeExtractionsArgs),
    /// Compare two `MudFish` runs' extraction results: which fields changed,
    /// and whether the page or the extraction setup caused it.
    DiffExtractions(DiffExtractionsArgs),
    /// Every stored result for a page, oldest first, each compared with the
    /// one before. One JSON object per line.
    ExtractionHistory(ExtractionHistoryArgs),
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

/// The model side of `extract` and `extract-changed`.
#[derive(Debug, Args)]
pub struct LlmArgs {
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
    /// Model, schema and content options.
    #[command(flatten)]
    pub llm: LlmArgs,
    /// Print `{"data": ..., "provenance": ...}` with the source URL, fetch
    /// time, content hash, extractor version and model.
    #[arg(long)]
    pub provenance: bool,
    /// Extraction store directory (created if needed): reuse the stored
    /// result when the model would get exactly the same request, and store
    /// new results.
    #[arg(long)]
    pub cache: Option<PathBuf>,
    /// With `--cache`, ask the model even when a stored result exists.
    #[arg(long, requires = "cache")]
    pub refresh: bool,
}

/// Arguments for `extract-changed`.
#[derive(Debug, Args)]
pub struct ExtractChangedArgs {
    /// `MudFish` snapshot store directory (from `mudfish crawl --snapshot-store`).
    #[arg(long)]
    pub snapshots: PathBuf,
    /// Extraction store directory (created if needed).
    #[arg(long)]
    pub cache: PathBuf,
    /// The run: an id, a unique prefix of one, `latest` or `previous`.
    #[arg(long, default_value = "latest")]
    pub run: String,
    /// Model, schema and content options.
    #[command(flatten)]
    pub llm: LlmArgs,
    /// Ask the model even for pages whose request is stored.
    #[arg(long)]
    pub refresh: bool,
    /// Simultaneous extractions.
    #[arg(long, default_value_t = 4)]
    pub concurrency: usize,
}

/// Output of `diff-extractions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DiffOutput {
    /// Readable lines.
    Summary,
    /// The whole comparison as one JSON object.
    Json,
}

/// Arguments for `diff-extractions`.
#[derive(Debug, Args)]
pub struct DiffExtractionsArgs {
    /// `MudFish` snapshot store directory.
    #[arg(long)]
    pub snapshots: PathBuf,
    /// Extraction store directory both runs were extracted into.
    #[arg(long)]
    pub cache: PathBuf,
    /// The earlier run: an id, a unique prefix, `latest` or `previous`.
    #[arg(default_value = "previous")]
    pub before: String,
    /// The later run.
    #[arg(default_value = "latest")]
    pub after: String,
    /// Only results for this JSON Schema file (when a run was extracted
    /// with several schemas).
    #[arg(long)]
    pub schema: Option<PathBuf>,
    /// List unchanged pages too.
    #[arg(long)]
    pub include_unchanged: bool,
    /// Output format.
    #[arg(long, value_enum, default_value_t = DiffOutput::Summary)]
    pub output: DiffOutput,
}

/// Arguments for `extraction-history`.
#[derive(Debug, Args)]
pub struct ExtractionHistoryArgs {
    /// Extraction store directory.
    #[arg(long)]
    pub cache: PathBuf,
    /// The page URL.
    pub url: String,
    /// Only results for this JSON Schema file.
    #[arg(long)]
    pub schema: Option<PathBuf>,
}

/// Arguments for `purge-extractions`.
#[derive(Debug, Args)]
pub struct PurgeExtractionsArgs {
    /// Extraction store directory.
    #[arg(long)]
    pub cache: PathBuf,
    /// Page URLs to purge.
    #[arg(required = true)]
    pub urls: Vec<String>,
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
            _ => panic!("expected fetch"),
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
            _ => panic!("expected fetch"),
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
            _ => panic!("expected crawl"),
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
                assert_eq!(args.llm.provider, Provider::Ollama);
                assert_eq!(args.llm.model, "llama3");
                assert_eq!(args.llm.max_attempts, 5);
                assert!(args.llm.allow_private);
                assert_eq!(args.llm.temperature, Some(0.2));
                assert!(args.html_file.is_none());
                assert!(args.cache.is_none() && !args.refresh);
            }
            _ => panic!("expected extract"),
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
            _ => panic!("expected extract"),
        }
    }

    #[test]
    fn parses_extract_cache_and_extract_changed() {
        let cli = Cli::try_parse_from([
            "quillsift",
            "extract",
            "https://example.com",
            "--schema",
            "s.json",
            "--model",
            "m",
            "--cache",
            "ex",
            "--refresh",
        ])
        .unwrap();
        match cli.command {
            Command::Extract(args) => {
                assert_eq!(args.cache, Some(PathBuf::from("ex")));
                assert!(args.refresh);
            }
            _ => panic!("expected extract"),
        }
        assert!(
            Cli::try_parse_from([
                "quillsift",
                "extract",
                "https://example.com",
                "--schema",
                "s.json",
                "--model",
                "m",
                "--refresh",
            ])
            .is_err(),
            "--refresh needs --cache"
        );
        let cli = Cli::try_parse_from([
            "quillsift",
            "extract-changed",
            "--snapshots",
            "snaps",
            "--cache",
            "ex",
            "--schema",
            "s.json",
            "--model",
            "m",
            "--provider",
            "ollama",
        ])
        .unwrap();
        match cli.command {
            Command::ExtractChanged(args) => {
                assert_eq!(args.snapshots, PathBuf::from("snaps"));
                assert_eq!(args.run, "latest");
                assert_eq!(args.concurrency, 4);
                assert_eq!(args.llm.provider, Provider::Ollama);
            }
            _ => panic!("expected extract-changed"),
        }
        assert!(
            Cli::try_parse_from([
                "quillsift",
                "extract-changed",
                "--snapshots",
                "s",
                "--schema",
                "s.json",
                "--model",
                "m",
            ])
            .is_err(),
            "--cache is required"
        );
    }

    #[test]
    fn parses_diff_extractions_and_history() {
        let cli = Cli::try_parse_from([
            "quillsift",
            "diff-extractions",
            "--snapshots",
            "s",
            "--cache",
            "c",
        ])
        .unwrap();
        match cli.command {
            Command::DiffExtractions(args) => {
                assert_eq!(
                    (args.before.as_str(), args.after.as_str()),
                    ("previous", "latest")
                );
                assert_eq!(args.output, DiffOutput::Summary);
                assert!(!args.include_unchanged && args.schema.is_none());
            }
            _ => panic!("expected diff-extractions"),
        }
        let cli = Cli::try_parse_from([
            "quillsift",
            "diff-extractions",
            "--snapshots",
            "s",
            "--cache",
            "c",
            "r1",
            "r2",
            "--output",
            "json",
            "--schema",
            "x.json",
        ])
        .unwrap();
        match cli.command {
            Command::DiffExtractions(args) => {
                assert_eq!((args.before.as_str(), args.after.as_str()), ("r1", "r2"));
                assert_eq!(args.output, DiffOutput::Json);
                assert_eq!(args.schema, Some(PathBuf::from("x.json")));
            }
            _ => panic!("expected diff-extractions"),
        }
        let cli = Cli::try_parse_from([
            "quillsift",
            "extraction-history",
            "--cache",
            "c",
            "https://e.com",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::ExtractionHistory(a) if a.url == "https://e.com"));
    }

    #[test]
    fn parses_purge_extractions() {
        let cli = Cli::try_parse_from([
            "quillsift",
            "purge-extractions",
            "--cache",
            "c",
            "https://e.com/a",
            "https://e.com/b",
        ])
        .unwrap();
        match cli.command {
            Command::PurgeExtractions(args) => {
                assert_eq!(args.cache, PathBuf::from("c"));
                assert_eq!(args.urls, ["https://e.com/a", "https://e.com/b"]);
            }
            _ => panic!("expected purge-extractions"),
        }
        assert!(
            Cli::try_parse_from(["quillsift", "purge-extractions", "--cache", "c"]).is_err(),
            "a URL is required"
        );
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
