//! Caption text normalisation, ported from
//! `yt_subs/extensions/cleaner/normalize.py`.
//!
//! Strips everything that is not speech: inline markup, stage directions,
//! speaker chevrons and music glyphs. What survives is what gets indexed, so
//! the order matters — markup goes before stage directions, because a
//! `[Music]` inside a tag would otherwise survive as text.
//!
//! The reference uses regular expressions throughout. This is hand-written
//! instead, because every pattern is a character class, a fixed prefix list or
//! a bounded `find`, and taking a regex engine for that would be a poor
//! trade against a dependency set this project keeps deliberately small.

/// Named entities handled here.
///
/// `html.unescape` in the reference resolves the full HTML5 table. These are
/// the ones that occur in caption text in practice — overwhelmingly `&amp;`,
/// with the rest appearing in titles and quoted speech. An unrecognised entity
/// is left as written rather than guessed at, which is what `html.unescape`
/// does too.
///
/// A deliberate, documented divergence: a caption containing, say, `&hellip;`
/// keeps the literal text where the reference would have turned it into an
/// ellipsis. That leaves six stray characters in an index rather than
/// corrupting the words around it.
const NAMED_ENTITIES: [(&str, char); 6] = [
    ("&amp;", '&'),
    ("&lt;", '<'),
    ("&gt;", '>'),
    ("&quot;", '"'),
    ("&apos;", '\''),
    ("&nbsp;", ' '),
];

/// Removes inline markup and collapses whitespace.
///
/// Two passes, mirroring the reference's two patterns: complete `<...>` tags,
/// then an unterminated one left dangling at the end of a truncated cue.
pub fn strip_inline_markup(text: &str) -> String {
    let mut without_tags = String::with_capacity(text.len());

    let mut rest = text;
    while let Some(open) = rest.find('<') {
        without_tags.push_str(&rest[..open]);
        match rest[open..].find('>') {
            // A complete tag. Drop it.
            Some(close) => rest = &rest[open + close + 1..],
            // An unterminated tag, running to end of string. The reference
            // drops it: `<[^>]*\s*$` matches everything after the `<` when no
            // `>` follows. Aggressive - a bare "3 < 5" would lose " 5" - but
            // faithful, and safe here because captions escape a real `<` to
            // `&lt;`, which survives: entities resolve after this pass.
            None => {
                rest = "";
                break;
            }
        }
    }
    without_tags.push_str(rest);

    // The reference collapses here, not only at the end of
    // `normalize_caption_text`. Doing it in both places is idempotent, and
    // doing it here keeps this function honest for a caller that uses it
    // directly.
    collapse_whitespace(&unescape_entities(&without_tags))
}

/// Resolves HTML entities in a single left-to-right pass.
///
/// Single pass matters: `&amp;lt;` must become the literal `&lt;` and stop
/// there. Resolving recursively would turn it into `<`.
fn unescape_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];

        if let Some((decoded, consumed)) = decode_entity(tail) {
            out.push(decoded);
            rest = &tail[consumed..];
        } else {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Decodes one entity at the start of `text`, returning it and its length.
fn decode_entity(text: &str) -> Option<(char, usize)> {
    for (name, ch) in NAMED_ENTITIES {
        if text.starts_with(name) {
            return Some((ch, name.len()));
        }
    }

    // Numeric: &#169; or &#xA9;
    let body = text.strip_prefix("&#")?;
    let (digits, radix, prefix_len) = match body.as_bytes().first() {
        Some(b'x') | Some(b'X') => (&body[1..], 16, 1),
        _ => (body, 10, 0),
    };
    let end = digits.find(';')?;
    let value = u32::from_str_radix(&digits[..end], radix).ok()?;
    let ch = char::from_u32(value)?;
    // "&#" + optional x + digits + ";"
    Some((ch, 2 + prefix_len + end + 1))
}

/// Removes stage directions and caption artifacts, keeping the spoken words.
///
/// Public because `cleaner.py` normalises each block *before* deduplicating, so
/// that a `[Laughter]` cannot break overlap detection. The parser here already
/// normalises as it builds each cue, but the ordering constraint is worth
/// keeping explicit for whoever assembles the pipeline.
pub fn normalize_caption_text(text: &str) -> String {
    let mut out = strip_inline_markup(text);

    // Music glyphs, as whole characters rather than a class of the BMP.
    out = out
        .chars()
        .filter(|c| !matches!(c, '\u{266A}' | '\u{266B}' | '\u{1F3B5}' | '\u{1F3B6}'))
        .collect();

    out = replace_speaker_chevrons(&out);
    out = remove_redaction_markers(&out);
    out = remove_stage_directions(&out);

    collapse_whitespace(&out)
}

/// Removes YouTube's `[ __ ]` redaction marker.
///
/// Not on the stage-direction keyword list, because it is not a stage direction:
/// it is what the auto-captions substitute for a word they would not write down.
/// 1,330 of the sample's cues carry one, and it is worth removing for three
/// reasons.
///
/// It is not speech, so it has no business in the index. It splits into three
/// whitespace tokens that all sanitize to nothing, so it sits in the text as a
/// barrier to overlap detection - which is how a restatement that began with a
/// redaction marker survived deduplication and ended up three times inside one
/// stored cue. And it is invisible in a snippet that otherwise reads cleanly:
/// *"you can't help but like root for"* followed by *"[ __ ] you can't help but
/// like root for"*.
///
/// What is lost is the fact that a word was censored, which the index could not
/// have searched for anyway - the censored word itself is already gone.
fn remove_redaction_markers(text: &str) -> String {
    // Replaced with a space rather than deleted, because the marker can sit at
    // the start or end of a cue as well as between words, and `collapse_whitespace`
    // afterwards tidies either case. Deleting outright would join the words
    // either side of it together.
    text.replace("[ __ ]", " ")
}

/// `>> Speaker:` becomes a space, not nothing.
///
/// Replaced with a space rather than deleted so that a chevron between two
/// words cannot merge them into one; the final whitespace collapse tidies up
/// whatever that leaves behind.
fn replace_speaker_chevrons(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at_word_start = true;

    for ch in text.chars() {
        if ch == '>' {
            if at_word_start {
                // Skip this chevron and any immediately following ones, then
                // the whitespace after them.
                at_word_start = true;
                continue;
            }
            out.push(ch);
            continue;
        }

        if ch.is_whitespace() {
            // Whitespace may be followed by chevrons; only then do they count
            // as a speaker prefix.
            at_word_start = true;
            out.push(ch);
            continue;
        }

        at_word_start = false;
        out.push(ch);
    }

    out
}

/// Word boundaries only, so a chevron inside a word survives.
fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Stage directions in square or round brackets.
///
/// The keyword list is fixed in the reference and the match is
/// case-insensitive, but anything up to the closing bracket is removed with
/// it, so `[Music playing]` and `[Applause]` both go.
fn remove_stage_directions(text: &str) -> String {
    const BRACKET_KEYWORDS: [&str; 6] = [
        "music",
        "applause",
        "laughter",
        "silence",
        "inaudible",
        "crowd",
    ];
    const PAREN_KEYWORDS: [&str; 5] = ["music", "applause", "laughter", "inaudible", "crowd noise"];

    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    loop {
        // Earliest bracket of either kind. Scanning for one type and then
        // restarting would skip a '(' that precedes a later '['.
        let square = rest.find('[');
        let round = rest.find('(');
        // Annotated because the two keyword tables have different lengths and
        // would otherwise not unify.
        let (at, close, keywords): (usize, char, &[&str]) = match (square, round) {
            (None, None) => {
                out.push_str(rest);
                return out;
            }
            (Some(b), None) => (b, ']', &BRACKET_KEYWORDS),
            (None, Some(p)) => (p, ')', &PAREN_KEYWORDS),
            (Some(b), Some(p)) if b <= p => (b, ']', &BRACKET_KEYWORDS),
            (Some(_), Some(p)) => (p, ')', &PAREN_KEYWORDS),
        };

        out.push_str(&rest[..at]);
        // '[' and '(' are one byte each in UTF-8, as are ']' and ')'.
        let after = &rest[at + 1..];
        let Some(end) = after.find(close) else {
            // Unclosed: the rest is content.
            out.push_str(&rest[at..]);
            return out;
        };

        if keyword_matches(&after[..end], keywords) {
            // Drop the whole direction, brackets included.
        } else {
            out.push_str(&rest[at..at + end + 2]);
        }
        rest = &after[end + 1..];
    }
}

/// The reference pattern requires the keyword to start immediately after the
/// opening bracket, so `[ Music]` is kept and only `[Music]` is removed. That
/// is reproduced rather than loosened.
fn keyword_matches(candidate: &str, keywords: &[&str]) -> bool {
    let lowered = candidate.to_lowercase();
    keywords.iter().any(|k| lowered.starts_with(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_inline_tags_are_removed() {
        assert_eq!(strip_inline_markup("<c>hello</c> world"), "hello world");
    }

    #[test]
    fn a_truncated_tag_is_removed_rather_than_indexed() {
        // A cue cut off mid-tag used to leak markup into the index.
        assert_eq!(strip_inline_markup("hello <b"), "hello");
    }

    #[test]
    fn an_escaped_less_than_survives_the_tag_passes() {
        // The ordering that makes dropping unterminated tags safe: a real
        // `<` in the caption is an entity, and entities are resolved after the
        // tag removal has already run.
        assert_eq!(normalize_caption_text("3 &lt; 5"), "3 < 5");
    }

    #[test]
    fn entities_are_resolved_in_one_pass() {
        assert_eq!(unescape_entities("a &amp; b"), "a & b");
        // Single pass: this must NOT become "<".
        assert_eq!(unescape_entities("&amp;lt;"), "&lt;");
    }

    #[test]
    fn numeric_entities_are_resolved() {
        assert_eq!(unescape_entities("it&#39;s"), "it's");
        assert_eq!(unescape_entities("it&#x27;s"), "it's");
        assert_eq!(unescape_entities("&#8230;"), "\u{2026}");
    }

    #[test]
    fn an_unknown_entity_is_left_alone() {
        // Documented divergence from the reference's full HTML5 table: a
        // leftover literal is better than a wrong character.
        assert_eq!(unescape_entities("a &hellip; b"), "a &hellip; b");
    }

    #[test]
    fn stage_directions_are_removed_from_both_bracket_styles() {
        assert_eq!(normalize_caption_text("hello [Music] world"), "hello world");
        assert_eq!(
            normalize_caption_text("hello (applause) world"),
            "hello world"
        );
        assert_eq!(normalize_caption_text("[Laughter] hello"), "hello");
    }

    #[test]
    fn stage_direction_matching_is_case_insensitive() {
        assert_eq!(normalize_caption_text("a [MUSIC] b"), "a b");
        assert_eq!(normalize_caption_text("a (Applause) b"), "a b");
    }

    #[test]
    fn a_bracket_that_is_not_a_stage_direction_survives() {
        // Not on the keyword list, so it is content, not a direction.
        assert_eq!(normalize_caption_text("see [note] here"), "see [note] here");
    }

    #[test]
    fn music_glyphs_are_removed() {
        assert_eq!(normalize_caption_text("a \u{266A} b"), "a b");
    }

    #[test]
    fn speaker_chevrons_become_a_space_not_nothing() {
        // Deleting rather than replacing would turn ">> John" into "John" but
        // "a >> b" into "a b" only by luck; a chevron mid-word must survive.
        assert_eq!(normalize_caption_text(">> John: hello"), "John: hello");
        assert_eq!(normalize_caption_text("a>>b"), "a>>b");
    }

    #[test]
    fn whitespace_is_collapsed() {
        assert_eq!(normalize_caption_text("  a \n\t b  "), "a b");
    }

    #[test]
    fn markup_is_stripped_before_stage_directions() {
        // Order matters: a direction inside a tag would otherwise survive.
        assert_eq!(normalize_caption_text("<c>[Music]</c>hello"), "hello");
    }

    #[test]
    fn an_unclosed_stage_direction_is_kept_verbatim() {
        assert_eq!(normalize_caption_text("hello [Music"), "hello [Music");
    }

    #[test]
    fn mixed_bracket_styles_are_both_handled() {
        // Scanning for one bracket type and restarting would miss the (applause)
        // that comes before the [Music].
        assert_eq!(normalize_caption_text("(applause) a [Music] b"), "a b");
    }

    #[test]
    fn a_keyword_must_follow_the_bracket_immediately() {
        // Faithful to the reference, which does not tolerate a leading space.
        assert_eq!(normalize_caption_text("a [ Music] b"), "a [ Music] b");
    }

    #[test]
    fn a_redaction_marker_is_removed() {
        // YouTube's stand-in for a censored word. It is not speech, and it
        // sanitizes to nothing, so leaving it in both pollutes the index and
        // blocks overlap detection.
        assert_eq!(
            normalize_caption_text("you can't [ __ ] root for"),
            "you can't root for"
        );
        assert_eq!(
            normalize_caption_text("[ __ ] you can't root for"),
            "you can't root for"
        );
        assert_eq!(
            normalize_caption_text("when you [ __ ] with us like this"),
            "when you with us like this"
        );
    }

    #[test]
    fn a_realistic_auto_caption_line_survives_intact() {
        let line = "<c.colorE5E5E5>so</c><c.colorE5E5E5>&nbsp;</c> \
                    <c.colorE5E5E5>the answer is</c> [Music]";
        assert_eq!(normalize_caption_text(line), "so the answer is");
    }
}
