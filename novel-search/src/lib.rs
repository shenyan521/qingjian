//! Local millisecond full-text search & pure-Rust multi-format reader engine.
//!
//! Architecture:
//! - [`charset`]: UTF-8 / GB18030 fast decoding, searchable-character filtering,
//!   and packed `u64` Unigram/Bigram feature keys.
//! - [`query`]: Structured query parser supporting exact quoted phrases,
//!   scene proximity windows (`~N`), ordering (`>>`), and plot/literal exclusions (`-` / `--`).
//! - [`reality`]: Zero-model pure-Rust narrative reality & anti-banter state machine
//!   distinguishing core narration and factual dialogue from banter, sarcasm,
//!   metaphor, hypotheticals, negation, and author notes.
//! - [`format`]: Zero-external-dependency pure-Rust multi-format parser
//!   (TXT with UTF-8/GB18030/Big5/UTF-16/mixed-line/dirty-byte recovery,
//!   EPUB, DOCX, OLE2 DOC/WPS, ODT, HTML/XHTML, Markdown, RTF, FB2, PDF, ZIP).
//! - [`manifest`]: Zero-copy `rkyv` metadata manifest, 12KB head/mid/tail XXH3-64
//!   content fingerprinting, and 3-tier anti-false-positive change detection.
//! - [`indexer`]: Batched `rayon` full indexing with crash-resume checkpoints,
//!   append-only `delta.bin` patches, `deleted.roaring` tombstones, and automatic compaction.
//! - [`searcher`]: Two-stage paginated search (FST + RoaringBitmap coarse filter < 1ms,
//!   followed by `rayon` + `memmap2` + `memchr`/`aho-corasick` SIMD proximity & anti-banter scan).

pub mod charset;
pub mod format;
pub mod indexer;
pub mod manifest;
pub mod query;
pub mod reality;
pub mod searcher;

pub use charset::{
    decode_novel_bytes, extract_document_keys, extract_query_keys, is_searchable_char,
    pack_bigram_key, pack_unigram_key,
};
pub use format::{
    clean_book_stem, decode_text_smart, detect_book_format, extract_for_reader, extract_index_text,
    extract_zip_member, is_supported_book_extension, list_zip_members, BookFormat,
    ExtractedIndexText, ParsedBook, ReaderSection, TextEncoding, ZipBookMember,
    SUPPORTED_EXTENSIONS,
};
pub use indexer::{
    IndexConfig, NovelSearchEngine, SyncReport, COMPACTION_THRESHOLD, DEFAULT_BATCH_SIZE,
    DELETED_FILE, DELTA_FILE, DICT_FILE, MANIFEST_FILE, POSTINGS_FILE,
};
pub use manifest::{
    compute_sample_hash, load_manifest, save_manifest, ArchivedManifestView, BookMeta,
    LibraryManifest, ScannedFile,
};
pub use query::{
    parse_query, ExclusionStrictness, ExclusionTerm, ParsedQuery, DEFAULT_SCENE_WINDOW_CHARS,
    MAX_WINDOW_CHARS, MIN_WINDOW_CHARS,
};
pub use reality::{
    assess_hit_reality, assess_intro_reality, is_author_note_paragraph, HitRealityKind,
    RealityAssessment,
};
pub use searcher::{
    AdvancedSearchPageResult, BanterFilterMode, BookSearchMatch, CandidatePassage, ConceptGroup,
    ProximityMode, SearchHitSnippet, SearchOptions, SearchPageResult, SnippetEvidence,
    WeightedBookMatch, WeightedSearchPageResult,
};
