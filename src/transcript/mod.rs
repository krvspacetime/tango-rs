//! Turning a WebVTT file into the two rows tango-rs stores.
//!
//! Ported from `yt_subs/extensions/cleaner/` and deliberately laid out to
//! mirror it, so a future change upstream is a file-by-file diff rather than a
//! hunt. Only the pieces tango-rs needs are here:
//!
//!   normalize  - strip markup and stage directions, keep the spoken words
//!   vtt        - parse cues out of a WebVTT file
//!   dedup      - collapse the rolling repetition ASR captions produce
//!
//! `parsers/srt.py` is not ported. tango-rs asks yt-dlp for `--sub-format vtt`
//! and therefore controls the format it receives, so an SRT parser would be
//! dead code. Add it if that ever stops being true.
//!
//! The pipeline is the one from `export_transcript_index_from_path`, which is
//! the index half of the reference and the half that feeds a database:
//!
//!   1. parse, which normalises each cue's text as it goes
//!   2. store the per-cue rows, undeduplicated, so every hit maps to a
//!      `start_ms`
//!   3. deduplicate the cue texts into the single document body
//!
//! Step 2 keeps the repetition and step 3 removes it. That is the whole point:
//! searching deduplicated prose finds a whole-transcript match, searching cues
//! finds a position to seek to.

// Landed ahead of its caller: the `transcript` command that will drive this
// does not exist yet, and in a binary crate test-only use does not count, so
// everything below reads as dead. Remove this with the command.
#![allow(dead_code)]
#![allow(unused_imports)]

pub mod dedup;
pub mod normalize;
pub mod vtt;

pub use dedup::deduplicate_blocks;
pub use normalize::normalize_caption_text;
pub use vtt::{ParsedCue, parse_vtt_cues, timestamp_to_ms};
