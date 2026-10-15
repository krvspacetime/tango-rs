//! Rolling-caption deduplication, ported from
//! `yt_subs/extensions/cleaner/dedup.py`.
//!
//! YouTube's auto-generated captions roll. Consecutive cues are not
//! independent: each restates the whole of the previous one and appends the
//! words just spoken, so a transcript looks like
//!
//! ```text
//! 105040-107190  "Dragons Dogma. Dogma is sliding."
//! 107190-107200  "Dogma is sliding."
//! 107200-109910  "Dogma is sliding. Dark, dude. Woo!"
//! 109910-109920  "Dark, dude. Woo!"
//! 109920-112069  "Dark, dude. Woo! Holy hell."
//! ```
//!
//! The overlap is found by comparing the tail of what has accumulated against
//! the head of the next block, longest match first, and only what follows it
//! is appended.
//!
//! It is applied in two places, because the repetition costs twice.
//! [`deduplicate_blocks`] produces the single body stored in
//! `video_transcript_documents`, and [`deduplicate_cues`] produces the
//! per-cue rows in `video_transcripts`. On this corpus the cue rows are
//! duplicated *wholly* - the second cue above adds no words and spans ten
//! milliseconds - and of 193,495 stored cues, 97,551 begin with the whole of
//! the cue before them. Stored verbatim, every phrase a search finds comes back
//! two or three times, at two or three different positions, and half the rows
//! carry nothing a reader has not already been shown.
//!
//! An earlier version deduplicated only the body, on the reasoning that the cue
//! rows should keep the repetition so a match maps to an exact `start_ms`.
//! That reasoning does not survive contact with the data: the wholly-repeated
//! cues span ten milliseconds and carry no timing information at all, so
//! dropping them costs no precision whatsoever. What remains is a cue per thing
//! actually said, starting where the previous one ended.

use crate::transcript::vtt::ParsedCue;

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

/// How many words at the end of `tail` match how many at the start of `head`.
///
/// Longest match wins, so the greedy merge takes the most it can.
///
/// A word that sanitizes to nothing — punctuation only, like `...` or YouTube's
/// `[ __ ]` redaction — never matches anything, itself included. Comparing two
/// of them as equal would let unrelated blocks merge and silently lose words:
/// `["... one two", "-- one two"]` shares a leading empty key, so the whole of
/// the second block matches the tail of the first and the result is `"one two"`.
/// The reference fixed this the same way; see the note above on the port.
fn overlap_words(tail: &[&str], head: &[&str]) -> usize {
    let window = tail.len().min(head.len());
    let clean_tail: Vec<String> = tail[tail.len() - window..]
        .iter()
        .map(|w| sanitize_word(w))
        .collect();
    let clean_head: Vec<String> = head[..window].iter().map(|w| sanitize_word(w)).collect();

    (1..=window)
        .rev()
        .find(|k| {
            clean_tail[clean_tail.len() - k..]
                .iter()
                .zip(&clean_head[..*k])
                .all(|(t, h)| !t.is_empty() && t == h)
        })
        .unwrap_or(0)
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
        let overlap = overlap_words(&accumulated, &block_words);

        match overlap {
            0 => accumulated.extend_from_slice(&block_words),
            k => accumulated.extend_from_slice(&block_words[k..]),
        }
    }

    accumulated.join(" ")
}

/// Drops the rolling repetition from the per-cue rows.
///
/// Each cue keeps only the words the previous cue had not already said, and
/// spans from where the previous cue ended to where this one ends - which is
/// when those words were actually spoken. A cue that adds nothing is dropped,
/// because it is a restatement rather than a moment.
///
/// `index` is renumbered from zero, so `cue_index` stays contiguous over what
/// is stored rather than over what arrived. Anything counting cues, the
/// transcript search included, is better served by a dense sequence.
pub fn deduplicate_cues(cues: &[ParsedCue]) -> Vec<ParsedCue> {
    let mut out: Vec<ParsedCue> = Vec::with_capacity(cues.len());
    // The words every kept cue has contributed so far, which is what the next
    // cue is compared against. Trimmed to the last `MAX_CONTEXT` words: an
    // overlap longer than that would be a restatement of the whole transcript,
    // and holding all of it would make the comparison quadratic on a long one.
    let mut spoken: Vec<&str> = Vec::new();

    for cue in cues {
        let words: Vec<&str> = cue.text.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }

        let overlap = if spoken.is_empty() {
            0
        } else {
            let tail = &spoken[spoken.len().saturating_sub(MAX_CONTEXT)..];
            overlap_words(tail, &words)
        };

        let fresh = &words[overlap..];
        if fresh.is_empty() {
            // Wholly repeated. Nothing was said in this span that the previous
            // cue did not already carry.
            continue;
        }

        // The new words were spoken after the previous cue finished. When this
        // cue's own start is later than that - a pause, or a cue that skipped
        // ahead - the later of the two is the honest beginning.
        let start_ms = match out.last() {
            Some(previous) => previous.end_ms.max(cue.start_ms),
            None => cue.start_ms,
        };

        out.push(ParsedCue {
            index: out.len() as i32,
            start_ms,
            end_ms: cue.end_ms.max(start_ms),
            text: fresh.join(" "),
        });

        spoken.extend_from_slice(fresh);
        if spoken.len() > MAX_CONTEXT * 2 {
            spoken.drain(..spoken.len() - MAX_CONTEXT);
        }
    }

    out
}

/// How much context a cue is compared against.
///
/// Long enough that any real rolling overlap is found, short enough that a
/// three-hour transcript does not turn the comparison into a quadratic scan.
const MAX_CONTEXT: usize = 64;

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

    #[test]
    fn punctuation_only_tokens_never_match() {
        // "..." and "--" both sanitize to "", so comparing them as equal lets
        // two *unrelated* blocks match on the punctuation and merge into one,
        // losing "one two" the second time. Ported from the reference's test of
        // the same name.
        assert_eq!(
            deduplicate_blocks(&blocks(&["... one two", "-- one two"])),
            "... one two -- one two"
        );
    }

    #[test]
    fn a_redaction_marker_does_not_bridge_two_restatements() {
        // The same hazard in the shape this corpus actually has: YouTube's
        // auto-captions emit "[ __ ]" for a censored word, and its three tokens
        // all sanitize to empty. 1,330 stored cues contain one.
        assert_eq!(
            deduplicate_blocks(&blocks(&[
                "and it was so [ __ ] good.",
                "[ __ ] good. And it was",
            ])),
            "and it was so [ __ ] good. [ __ ] good. And it was"
        );
    }

    // --- the cue rows ---

    fn cue(index: i32, start_ms: i32, end_ms: i32, text: &str) -> ParsedCue {
        ParsedCue {
            index,
            start_ms,
            end_ms,
            text: text.to_string(),
        }
    }

    /// The four real cues behind the `dark root basin` results, verbatim.
    fn rolling() -> Vec<ParsedCue> {
        vec![
            cue(72, 107_200, 109_910, "Dogma is sliding. Dark, dude. Woo!"),
            cue(73, 109_910, 109_920, "Dark, dude. Woo!"),
            cue(74, 109_920, 112_069, "Dark, dude. Woo! Holy hell."),
            cue(75, 112_069, 112_079, "Holy hell."),
        ]
    }

    #[test]
    fn a_wholly_repeated_cue_disappears() {
        // Cue 73 adds nothing: same words as 72, ten milliseconds long. It was
        // the reason one search moment came back three times.
        let kept = deduplicate_cues(&rolling());
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].text, "Dogma is sliding. Dark, dude. Woo!");
        assert_eq!(kept[1].text, "Holy hell.");
    }

    #[test]
    fn a_cue_keeps_only_what_the_previous_cue_did_not_say() {
        // Cue 74 repeats 72 verbatim and then adds two words; those two words
        // are what it should carry. Cue 72 keeps its own text, obviously - it
        // is the first time the transcript said them.
        let kept = deduplicate_cues(&rolling());
        assert_eq!(kept[0].text, "Dogma is sliding. Dark, dude. Woo!");
        assert_eq!(kept[1].text, "Holy hell.");
        assert!(
            !kept[1..].iter().any(|c| c.text.contains("Dark, dude")),
            "a repeated phrase must not survive into the next cue"
        );
    }

    #[test]
    fn a_kept_cue_starts_where_the_previous_one_ended() {
        // The new words were spoken after the previous cue finished, so the cue
        // must not start before them - seeking to it should land on the words,
        // not before them.
        let kept = deduplicate_cues(&rolling());
        assert_eq!(kept[0].start_ms, 107_200);
        assert_eq!(kept[0].end_ms, 109_910);
        assert_eq!(kept[1].start_ms, 109_920);
        assert_eq!(kept[1].end_ms, 112_069);
        assert!(kept[1].start_ms >= kept[0].end_ms);
    }

    #[test]
    fn a_kept_cue_does_not_outlive_its_own_span() {
        // The wholly-repeated cue ended 10ms after the next one started, which
        // would invert the order; the kept span has to be a real interval.
        for cue in deduplicate_cues(&rolling()) {
            assert!(cue.end_ms >= cue.start_ms, "{cue:?}");
        }
    }

    #[test]
    fn indexes_are_contiguous_over_what_is_stored() {
        // Not over what arrived: a caller counting cues should not have to know
        // that the source rolled.
        let kept = deduplicate_cues(&rolling());
        assert_eq!(kept.iter().map(|c| c.index).collect::<Vec<_>>(), vec![0, 1]);
    }

    #[test]
    fn a_partial_rolling_overlap_keeps_the_tail() {
        // The common shape rather than a whole restatement: the new cue
        // restates the last few words and carries on.
        let kept = deduplicate_cues(&[
            cue(0, 0, 2_000, "the largest spider"),
            cue(1, 2_000, 4_000, "spider silk of the world"),
        ]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[1].text, "silk of the world");
    }

    #[test]
    fn unrelated_cues_are_all_kept_unchanged() {
        let cues = vec![
            cue(0, 0, 1_000, "alpha beta"),
            cue(1, 1_000, 2_000, "gamma delta"),
        ];
        let kept = deduplicate_cues(&cues);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[1].text, "gamma delta");
        assert_eq!(kept[1].start_ms, 1_000);
    }

    #[test]
    fn a_pause_before_a_cue_is_respected() {
        // A gap in the timestamps is silence, not an overlap: the cue must start
        // where the caption said it starts, not where the previous one ended.
        let kept = deduplicate_cues(&[
            cue(0, 0, 1_000, "one two"),
            cue(1, 5_000, 6_000, "three four"),
        ]);
        assert_eq!(kept[1].start_ms, 5_000);
    }

    #[test]
    fn punctuation_differences_do_not_defeat_the_match() {
        let kept = deduplicate_cues(&[
            cue(0, 0, 1_000, "So this is the thing."),
            cue(1, 1_000, 2_000, "this is the thing and more"),
        ]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[1].text, "and more");
    }

    #[test]
    fn an_empty_cue_is_skipped() {
        let kept = deduplicate_cues(&[cue(0, 0, 1_000, "hello"), cue(1, 1_000, 2_000, "  ")]);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn a_restatement_of_everything_produces_nothing_new() {
        // One cue repeated for its whole length: the transcript said one thing.
        let cues: Vec<ParsedCue> = (0..5)
            .map(|i: i32| cue(i, i * 1_000, (i + 1) * 1_000, "the same words"))
            .collect();
        assert_eq!(deduplicate_cues(&cues).len(), 1);
    }

    #[test]
    fn no_cues_gives_an_empty_result() {
        assert!(deduplicate_cues(&[]).is_empty());
    }

    #[test]
    fn the_body_is_the_concatenation_of_the_kept_cues() {
        // The invariant that makes the two tables agree: joining the deduped
        // cues must give exactly what deduplicate_blocks gave from the raw ones,
        // so a document and its cues never tell different stories.
        let raw: Vec<String> = rolling().iter().map(|c| c.text.clone()).collect();
        let from_cues = deduplicate_cues(&rolling())
            .iter()
            .map(|c| c.text.clone())
            .collect::<Vec<_>>();
        assert_eq!(deduplicate_blocks(&from_cues), deduplicate_blocks(&raw));
    }
}
