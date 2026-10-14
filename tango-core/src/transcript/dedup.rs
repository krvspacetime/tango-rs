//! Rolling-caption deduplication, ported from
//! `yt_subs/extensions/cleaner/dedup.py`.
//!
//! YouTube's auto-generated captions roll: the same words are repeated across
//! consecutive cues as the speaker talks over them. Indexing that verbatim
//! means every phrase appears two or three times, which both degrades ranking
//! and fills the index with near-duplicate matches.
//!
//! The fix is to merge each block into the accumulating text, dropping the
//! overlapping tail-and-head. That is what this produces, and it is the body
//! stored in `video_transcript_documents`.
//!
//! The per-cue rows are deliberately *not* deduplicated. They keep the rolling
//! repetition so that a match maps to an exact `start_ms`.

/// A comparison key: alphanumeric characters only, lowercased.
///
/// Punctuation and case are dropped so that a repeated phrase still matches
/// when the caption punctuates it differently between cues. Unicode-aware, as
/// the reference's `str.isalnum` is.
pub fn sanitize_word(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Merges blocks into one deduplicated transcript.
///
/// The overlap is found by comparing the tail of what has accumulated against
/// the head of the next block, longest match first, and appending only what
/// follows it.
pub fn deduplicate_blocks(blocks: &[String]) -> String {
    let mut accumulated: Vec<&str> = Vec::new();

    for block in blocks {
        let block_words: Vec<&str> = block.split_whitespace().collect();
        if block_words.is_empty() {
            continue;
        }

        if accumulated.is_empty() {
            accumulated = block_words;
            continue;
        }

        // Bounded by the shorter side, because an overlap cannot be longer
        // than either the accumulated text or the incoming block.
        let window = accumulated.len().min(block_words.len());
        let clean_tail: Vec<String> = accumulated[accumulated.len() - window..]
            .iter()
            .map(|w| sanitize_word(w))
            .collect();
        let clean_head: Vec<String> = block_words[..window]
            .iter()
            .map(|w| sanitize_word(w))
            .collect();

        // Longest overlap first, so the greedy match takes the most it can.
        let overlap = (1..=window)
            .rev()
            .find(|k| clean_tail[clean_tail.len() - k..] == clean_head[..*k]);

        match overlap {
            Some(k) => accumulated.extend_from_slice(&block_words[k..]),
            None => accumulated.extend_from_slice(&block_words),
        }
    }

    accumulated.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_single_block_passes_through_untouched() {
        assert_eq!(
            deduplicate_blocks(&blocks(&["hello there world"])),
            "hello there world"
        );
    }

    #[test]
    fn a_repeated_tail_and_head_collapses_to_one() {
        // The rolling case: the second cue restates the end of the first.
        assert_eq!(
            deduplicate_blocks(&blocks(&["the largest spider", "spider silk of the world"])),
            "the largest spider silk of the world"
        );
    }

    #[test]
    fn repeated_sentences_collapse_the_way_a_reader_expects() {
        assert_eq!(
            deduplicate_blocks(&blocks(&[
                "so this is the second part",
                "this is the second part of the video",
                "of the video and today we look at it",
            ])),
            "so this is the second part of the video and today we look at it"
        );
    }

    #[test]
    fn punctuation_and_case_do_not_defeat_the_match() {
        // Compared on sanitized words, so a differently punctuated repeat is
        // still recognised - at the cost of dropping the repeat's punctuation,
        // because the surviving words come from the earlier block. The
        // reference behaves identically; verified by hand against dedup.py.
        assert_eq!(
            deduplicate_blocks(&blocks(&["Hello, world", "world!"])),
            "Hello, world"
        );
        assert_eq!(
            deduplicate_blocks(&blocks(&["hello world", "HELLO world again"])),
            "hello world again"
        );
    }

    #[test]
    fn unrelated_blocks_are_all_retained() {
        assert_eq!(
            deduplicate_blocks(&blocks(&["alpha beta", "gamma delta"])),
            "alpha beta gamma delta"
        );
    }

    #[test]
    fn the_longest_overlap_wins() {
        // Both "a b" and "a b c" would match; the longer one is taken, so the
        // result is not left with a duplicated fragment.
        assert_eq!(
            deduplicate_blocks(&blocks(&["x a b c", "a b c y"])),
            "x a b c y"
        );
    }

    #[test]
    fn an_empty_block_is_skipped() {
        assert_eq!(
            deduplicate_blocks(&blocks(&["hello", "", "world"])),
            "hello world"
        );
    }

    #[test]
    fn an_identical_repeated_block_adds_nothing() {
        assert_eq!(
            deduplicate_blocks(&blocks(&["hello world", "hello world"])),
            "hello world"
        );
    }

    #[test]
    fn no_blocks_gives_an_empty_document() {
        assert_eq!(deduplicate_blocks(&[]), "");
    }

    #[test]
    fn a_block_longer_than_what_precedes_it_still_merges() {
        // The window is bounded by the shorter side; this is the case where the
        // incoming block is the longer one.
        assert_eq!(
            deduplicate_blocks(&blocks(&["end", "end of the whole sentence here"])),
            "end of the whole sentence here"
        );
    }

    #[test]
    fn sanitize_drops_punctuation_and_folds_case() {
        assert_eq!(sanitize_word("Spider's,"), "spiders");
        assert_eq!(sanitize_word("SILK"), "silk");
        assert_eq!(sanitize_word("..."), "");
    }
}
