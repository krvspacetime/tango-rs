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
/// `[ __ ]` redaction — is compared by its raw text, not by its empty key.
/// Comparing empty keys alone would let unrelated blocks merge and silently lose
/// words: `["... one two", "-- one two"]` shares a leading empty key, so the
/// whole of the second block matches the tail of the first and the result is
/// `"one two"`.
///
/// A punctuation-only word matches another punctuation-only word only when
/// they are *literally the same token*. Both sanitise to the empty string, so
/// comparing keys alone would let `...` merge with `--` and swallow a whole
/// block - but it would also stop YouTube's `[ __ ]` redaction marker, which
/// splits into three such tokens (`[`, `__`, `]`), from ever matching itself.
///
/// That second failure is not theoretical. With the strict rule, a rolling
/// caption whose restatement *begins* with a redaction marker found no overlap
/// at all, so the restatement survived whole - and then the utterance merge
/// joined the copies into a single cue that said the same phrase three times.
/// Measured on the sample, `ts_rank_cd` counts occurrences, so that cue also
/// ranked first for `dark root basin`: a dedup bug presenting as a relevance
/// problem.
///
/// So: non-empty keys compare by key, empty ones by raw token.
fn tokens_match(a_raw: &str, a_key: &str, b_raw: &str, b_key: &str) -> bool {
    if a_key.is_empty() {
        a_key == b_key && a_raw.eq_ignore_ascii_case(b_raw)
    } else {
        a_key == b_key
    }
}

fn overlap_words(tail: &[&str], head: &[&str]) -> usize {
    let window = tail.len().min(head.len());
    let tail_pairs: Vec<(&str, String)> = tail[tail.len() - window..]
        .iter()
        .map(|w| (*w, sanitize_word(w)))
        .collect();
    let head_pairs: Vec<(&str, String)> = head[..window]
        .iter()
        .map(|w| (*w, sanitize_word(w)))
        .collect();

    (1..=window)
        .rev()
        .find(|k| {
            tail_pairs[tail_pairs.len() - k..]
                .iter()
                .zip(&head_pairs[..*k])
                .all(|(a, b)| tokens_match(a.0, &a.1, b.0, &b.1))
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

/// The most words one stored cue may hold.
///
/// A YouTube caption line is about six words, which is a fragment rather than a
/// thought: `deduplicate_cues` produces lines like `"racing. Obviously, the pod
/// racing is the"`, and a search result quoting one is unreadable out of
/// context. Four of them is roughly a sentence, and a sentence is the smallest
/// thing worth quoting.
const MAX_WORDS_PER_CUE: usize = 24;

/// The longest a stored cue may last, in milliseconds.
///
/// A bound on the other axis from `MAX_WORDS_PER_CUE`, because a speaker can
/// say twenty short words very slowly: without this, one unpunctuated run
/// becomes a cue nobody would sit through.
const MAX_CUE_MS: i32 = 15_000;

/// The fewest words an utterance may hold before a sentence end may cut it.
///
/// Without this, the orphan left behind by a cut is itself a cue that "contains
/// a sentence end" - `"racing. Obviously, the pod racing is the"` opens with the
/// remainder of the previous sentence - so it is emitted on its own and never
/// grows into anything readable. Requiring some length first absorbs it into the
/// sentence it actually starts.
const MIN_WORDS_PER_UTTERANCE: usize = 10;

/// The longest silence that does not end a cue.
///
/// Speech has gaps - a thought, a sip of coffee, someone else answering - and
/// carrying a cue across one of those makes a passage claim continuity that was
/// not there. Beyond this the speaker has clearly moved on.
const MAX_GAP_MS: i32 = 2_500;

/// Whether `text` contains the end of a sentence anywhere in it.
///
/// Anywhere, not only at the end, and that is the whole subtlety: a caption line
/// runs to whatever the rolling window ended on, so the period that finishes a
/// thought is usually in the middle of one - `"...and it just felt so nice. It"`
/// ends in `It`. Testing only the last character means almost no cue ever looks
/// like it finishes anything, which is why this is a `contains`.
///
/// The cost is that the words *after* the period ride along with the sentence
/// they do not belong to, and open the next one mid-thought. Fixing that means
/// splitting inside a cue, which needs the per-word timestamps YouTube embeds
/// in the WebVTT (`Hello<00:00:19.199><c> and</c>`) and this parser does not
/// currently keep. Worth doing; not worth inventing timings for.
fn contains_a_sentence_end(text: &str) -> bool {
    text.contains(['.', '?', '!'])
}

/// Groups deduplicated cues into quotable utterances.
///
/// The unit YouTube gives us is a caption line: about six words, cut wherever
/// the rolling window happened to end, usually mid-sentence. That is fine for
/// knowing *when* something was said and useless for *quoting* it, which is
/// what a search result has to do. This joins consecutive cues until one of
/// three things happens - the text finishes a sentence, the word cap is reached,
/// or a silence longer than `MAX_GAP_MS` says the speaker moved on.
///
/// Spans are exact rather than invented: an utterance runs from the first cue's
/// `start_ms` to the last one's `end_ms`, so seeking to it lands on the words
/// and stopping it ends when the speaker did.
pub fn merge_cues_into_utterances(cues: &[ParsedCue]) -> Vec<ParsedCue> {
    let mut out: Vec<ParsedCue> = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    let mut start_ms = 0;
    let mut end_ms = 0;

    for cue in cues {
        if cue.text.trim().is_empty() {
            continue;
        }

        let gap = if words.is_empty() {
            0
        } else {
            (cue.start_ms - end_ms).max(0)
        };
        let over_time = !words.is_empty() && cue.end_ms - start_ms > MAX_CUE_MS;

        if !words.is_empty() && (gap > MAX_GAP_MS || over_time) {
            push_utterance(&mut out, &mut words, start_ms, end_ms);
        }
        if words.is_empty() {
            start_ms = cue.start_ms;
        }

        end_ms = cue.end_ms.max(end_ms);
        words.extend(cue.text.split_whitespace());

        // A sentence finishing in this cue ends the utterance, but only once
        // there is enough of one to be worth keeping - see
        // `MIN_WORDS_PER_UTTERANCE`. The caps are checked between cues, so
        // either can overshoot by the length of one cue, which is the price of
        // never inventing a split inside one.
        let long_enough = words.len() >= MIN_WORDS_PER_UTTERANCE;
        if (contains_a_sentence_end(&cue.text) && long_enough)
            || words.len() >= MAX_WORDS_PER_CUE
            || cue.end_ms - start_ms > MAX_CUE_MS
        {
            push_utterance(&mut out, &mut words, start_ms, end_ms);
        }
    }
    push_utterance(&mut out, &mut words, start_ms, end_ms);

    for (index, utterance) in out.iter_mut().enumerate() {
        utterance.index = index as i32;
    }
    out
}

/// Emits the utterance in progress, if it has any words, and empties it.
fn push_utterance(out: &mut Vec<ParsedCue>, words: &mut Vec<&str>, start_ms: i32, end_ms: i32) {
    if words.is_empty() {
        return;
    }
    out.push(ParsedCue {
        index: 0, // Renumbered once the whole set is built.
        start_ms,
        end_ms: end_ms.max(start_ms),
        text: words.join(" "),
    });
    words.clear();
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
    fn a_redaction_marker_still_bridges_a_restatement() {
        // The counterpart to `punctuation_only_tokens_never_match`. A real
        // restatement that begins with YouTube's `[ __ ]` marker: the marker
        // sanitises to nothing, and when empty keys were refused outright this
        // found no overlap at all and kept both copies.
        assert_eq!(
            deduplicate_blocks(&blocks(&[
                "and it was so [ __ ] good.",
                "[ __ ] good. And it was",
            ])),
            "and it was so [ __ ] good. And it was"
        );
    }

    #[test]
    fn a_rolling_restatement_behind_a_redaction_marker_collapses() {
        // The exact shape that put "you can't help but like root for" three
        // times inside one stored cue, in `cCVWQMxGE68` at 7356s. The
        // restatement opens with the marker, so the strict rule missed it, and
        // the utterance merge then joined the surviving copies together.
        assert_eq!(
            deduplicate_blocks(&blocks(&[
                "[ __ ] you can't help but like root for",
                "[ __ ] you can't help but like root for these characters",
            ])),
            "[ __ ] you can't help but like root for these characters"
        );
    }

    #[test]
    fn different_punctuation_marks_still_do_not_merge() {
        // The case the guard exists for, now that identical marks are allowed:
        // `...` and `--` are both empty keys but not the same token.
        assert_eq!(
            deduplicate_blocks(&blocks(&["... one two", "-- one two"])),
            "... one two -- one two"
        );
        assert_eq!(
            deduplicate_blocks(&blocks(&["... one two", "... one three"])),
            "... one two ... one three"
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
        // so a document and its cues cannot end up telling different stories.
        let raw: Vec<String> = rolling().iter().map(|c| c.text.clone()).collect();
        let from_cues = deduplicate_cues(&rolling())
            .iter()
            .map(|c| c.text.clone())
            .collect::<Vec<_>>();
        assert_eq!(deduplicate_blocks(&from_cues), deduplicate_blocks(&raw));
    }

    // --- utterance merge ---

    /// The real, deduplicated rows from `-ds7oPer7tw`, which is what made a cue
    /// unreadable: every one is a fragment, and 141 - the row a search for
    /// "racing" returns - starts mid-sentence.
    fn fragments() -> Vec<ParsedCue> {
        vec![
            cue(
                139,
                292_000,
                294_310,
                "Yeah. Yeah. And it just felt so nice. It",
            ),
            cue(
                140,
                294_320,
                296_950,
                "felt so good. There's more than just pod",
            ),
            cue(
                141,
                296_960,
                298_870,
                "racing. Obviously, the pod racing is the",
            ),
            cue(
                142,
                298_880,
                301_909,
                "main event to me because uh you know,",
            ),
            cue(
                143,
                301_919,
                304_390,
                "Lucas Film loves to forget that it even",
            ),
            cue(144, 304_400, 304_790, "exists."),
        ]
    }

    #[test]
    fn fragments_are_joined_into_something_quotable() {
        let utterances = merge_cues_into_utterances(&fragments());
        // Six six-word fragments become two utterances of eighteen and
        // twenty-two words. Both still open on an orphan - "racing." leads the
        // second, the tail of the sentence before it - because cutting inside a
        // cue needs the per-word timestamps this parser does not keep. See
        // `contains_a_sentence_end`.
        assert_eq!(
            utterances
                .iter()
                .map(|u| u.text.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Yeah. Yeah. And it just felt so nice. It felt so good. There's more than just pod",
                "racing. Obviously, the pod racing is the main event to me because uh you know, Lucas Film loves to forget that it even exists.",
            ]
        );
    }

    #[test]
    fn an_orphan_fragment_is_absorbed_rather_than_stored_alone() {
        // Cue 98 in `-ds7oPer7tw`, as stored before the minimum length existed:
        // it opens with the tail of the previous sentence, so it "contains a
        // sentence end" and was emitted on its own - seven words, still a
        // fragment. Given the following cue it becomes a sentence.
        let utterances = merge_cues_into_utterances(&[
            cue(97, 296_000, 296_960, "There's more than just pod"),
            cue(
                98,
                296_960,
                298_870,
                "racing. Obviously, the pod racing is the",
            ),
            cue(
                99,
                298_880,
                301_909,
                "main event to me because uh you know,",
            ),
            cue(
                100,
                301_919,
                304_390,
                "Lucas Film loves to forget that it even",
            ),
            cue(101, 304_400, 304_790, "exists."),
        ]);
        assert_eq!(utterances.len(), 2);
        assert_eq!(
            utterances[0].text,
            "There's more than just pod racing. Obviously, the pod racing is the"
        );
        assert_eq!(
            utterances[1].text,
            "main event to me because uh you know, Lucas Film loves to forget that it even exists."
        );
        assert!(
            utterances
                .iter()
                .all(|u| u.text.split_whitespace().count() >= 10),
            "no stored utterance should still be a fragment: {:?}",
            utterances.iter().map(|u| &u.text).collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_utterance_spans_exactly_what_it_merged() {
        let utterances = merge_cues_into_utterances(&fragments());
        // From the first cue's start to the last one's end: seeking lands on the
        // words and stopping it ends when the speaker did.
        assert_eq!(utterances[0].start_ms, 292_000);
        assert_eq!(utterances[0].end_ms, 296_950);
        assert_eq!(utterances[1].start_ms, 296_960);
        assert_eq!(utterances[1].end_ms, 304_790);
        // And no utterance is longer than the span of the cues it merged.
        for utterance in &utterances {
            assert!(utterance.end_ms > utterance.start_ms, "{utterance:?}");
        }
    }

    #[test]
    fn a_silence_ends_an_utterance() {
        let utterances = merge_cues_into_utterances(&[
            cue(0, 0, 1_000, "one two three"),
            cue(1, 20_000, 21_000, "four five six"),
        ]);
        assert_eq!(utterances.len(), 2);
        assert_eq!(utterances[0].text, "one two three");
        assert_eq!(utterances[1].text, "four five six");
    }

    #[test]
    fn a_long_unpunctuated_run_is_capped_by_word_count() {
        // One cue of twenty-five words, then another: the cap is enforced
        // between cues, so it overshoots by at most one cue rather than
        // inventing a split inside one.
        let first = (0..25)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let utterances =
            merge_cues_into_utterances(&[cue(0, 0, 2_000, &first), cue(1, 2_000, 3_000, "w25")]);
        assert_eq!(utterances.len(), 2);
        assert_eq!(utterances[1].text, "w25");
    }

    #[test]
    fn a_long_unpunctuated_run_is_capped_by_time() {
        let words = (0..20)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let utterances = merge_cues_into_utterances(&[
            cue(0, 0, 10_000, &words),
            cue(1, 10_000, 20_000, "w20 w21"),
        ]);
        assert_eq!(utterances.len(), 2);
        assert_eq!(utterances[0].end_ms, 10_000);
        assert_eq!(utterances[1].start_ms, 10_000);
    }

    #[test]
    fn an_utterance_never_says_the_same_thing_twice() {
        // The merge must not reintroduce what the dedup removed.
        let merged = merge_cues_into_utterances(&deduplicate_cues(&rolling()));
        let text = merged
            .iter()
            .map(|u| u.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(text.matches("Dark, dude").count(), 1);
    }

    #[test]
    fn indexes_stay_contiguous_across_the_merge() {
        let utterances = merge_cues_into_utterances(&fragments());
        assert_eq!(
            utterances.iter().map(|u| u.index).collect::<Vec<_>>(),
            vec![0, 1]
        );
    }

    #[test]
    fn an_utterance_never_ends_before_it_starts() {
        for utterance in merge_cues_into_utterances(&fragments()) {
            assert!(utterance.end_ms >= utterance.start_ms, "{utterance:?}");
        }
    }

    #[test]
    fn no_cues_gives_no_utterances() {
        assert!(merge_cues_into_utterances(&[]).is_empty());
    }

    #[test]
    fn empty_cues_are_dropped_rather_than_merged() {
        let utterances = merge_cues_into_utterances(&[
            cue(0, 0, 1_000, "hello"),
            cue(1, 1_000, 2_000, "   "),
            cue(2, 2_000, 3_000, "world"),
        ]);
        assert_eq!(utterances.len(), 1);
        assert_eq!(utterances[0].text, "hello world");
    }

    #[test]
    fn a_sentence_end_is_found_anywhere_in_a_cue() {
        assert!(contains_a_sentence_end("and that was that."));
        assert!(contains_a_sentence_end("was it?"));
        assert!(contains_a_sentence_end("wow!"));
        // The case that matters: the period is in the middle, not at the end.
        assert!(contains_a_sentence_end("it just felt so nice. It"));
        // Not a sentence end at all.
        assert!(!contains_a_sentence_end("and then he said,"));
        assert!(!contains_a_sentence_end("a long dash -"));
        assert!(!contains_a_sentence_end("no punctuation here"));
    }
}
