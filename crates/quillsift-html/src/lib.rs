//! # quillsift-html
//!
//! Deterministic HTML processing for `QuillSift`: metadata, main-content text
//! and Markdown (Readability-style, with a container fallback), links and
//! images. No network access and no JavaScript execution.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod canonical;
pub mod content;
pub mod extract;
pub mod links;
pub mod markdown;
pub mod metadata;
pub mod text;

pub use canonical::canonicalize;
pub use content::ContentScope;
pub use extract::StructuralExtractor;
pub use text::normalize_whitespace;
