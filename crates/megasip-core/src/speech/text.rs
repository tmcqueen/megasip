//! Text normalization and the `assert_prompt` check: pure functions, so they can be tested
//! without a call or a model.
//!
//! Both sides of a comparison go through [`normalize`]: lowercase, punctuation stripped,
//! number words turned into digits ("Press one" and "press 1." both read "press 1"), and
//! the DTMF symbols spelled out ("#" reads "pound", "*" reads "star").

use serde::Serialize;

/// How the expected text has to match what was heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchMode {
    /// The whole utterance, word for word (after normalization).
    Exact,
    /// The expected words appear in the utterance, in order and next to each other.
    Contains,
}

impl MatchMode {
    pub fn parse(s: Option<&str>) -> Result<MatchMode, String> {
        match s.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("exact") => Ok(MatchMode::Exact),
            Some("contains") => Ok(MatchMode::Contains),
            Some(other) => Err(format!(
                "Unknown match \"{other}\": use exact (default) or contains"
            )),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            MatchMode::Exact => "exact",
            MatchMode::Contains => "contains",
        }
    }
}

/// The outcome of one assertion: pass or fail, with both sides as given and as compared.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssertOutcome {
    pub pass: bool,
    #[serde(rename = "match")]
    pub mode: &'static str,
    pub expected: String,
    pub heard: String,
    pub expected_normalized: String,
    pub heard_normalized: String,
}

/// Check `heard` against `expected`. All or nothing: no similarity scores.
pub fn assert_text(heard: &str, expected: &str, mode: MatchMode) -> AssertOutcome {
    let h = normalize(heard);
    let e = normalize(expected);
    let pass = !e.is_empty()
        && match mode {
            MatchMode::Exact => h == e,
            MatchMode::Contains => {
                let hw: Vec<&str> = h.split(' ').collect();
                let ew: Vec<&str> = e.split(' ').collect();
                hw.windows(ew.len()).any(|w| w == ew.as_slice())
            }
        };
    AssertOutcome {
        pass,
        mode: mode.name(),
        expected: expected.to_string(),
        heard: heard.to_string(),
        expected_normalized: e,
        heard_normalized: h,
    }
}

/// Lowercase, strip punctuation, number words to digits, single spaces.
pub fn normalize(s: &str) -> String {
    let mut spaced = String::with_capacity(s.len() + 8);
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '#' => spaced.push_str(" pound "),
            '*' => spaced.push_str(" star "),
            '&' => spaced.push_str(" and "),
            '%' => spaced.push_str(" percent "),
            '+' => spaced.push_str(" plus "),
            // Apostrophes join: "you're" reads "youre" on both sides.
            '\'' | '’' | '‘' => {}
            // 1,000 and 3.5 stay one number.
            ',' | '.'
                if spaced.chars().last().is_some_and(|p| p.is_ascii_digit())
                    && chars.peek().is_some_and(|n| n.is_ascii_digit()) =>
            {
                if c == '.' {
                    spaced.push('.');
                }
            }
            c if c.is_alphanumeric() => spaced.extend(c.to_lowercase()),
            _ => spaced.push(' '),
        }
    }
    let words: Vec<&str> = spaced.split_whitespace().collect();
    let words: Vec<String> = words
        .iter()
        .map(|w| match *w {
            "hash" => "pound".to_string(),
            "asterisk" => "star".to_string(),
            w => w.to_string(),
        })
        .collect();
    numbers_to_digits(&words).join(" ")
}

fn unit(w: &str) -> Option<u64> {
    Some(match w {
        "zero" => 0,
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        _ => return None,
    })
}

fn tens(w: &str) -> Option<u64> {
    Some(match w {
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "seventy" => 70,
        "eighty" => 80,
        "ninety" => 90,
        _ => return None,
    })
}

fn scale(w: &str) -> Option<u64> {
    Some(match w {
        "hundred" => 100,
        "thousand" => 1_000,
        "million" => 1_000_000,
        _ => return None,
    })
}

/// Turn runs of number words into numbers: "twenty one" → "21", "one hundred" → "100",
/// "eight hundred" → "800". Digits said one at a time stay separate: "one two three" →
/// "1 2 3" (that's how IVRs read account numbers back, and how Whisper writes them).
fn numbers_to_digits(words: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        // A number phrase: units/tens/scales, with "and" allowed inside ("one hundred and five").
        let mut total: u64 = 0;
        let mut current: u64 = 0;
        let mut j = i;
        // What the last word was, to stop at "one two" (two numbers, not one).
        #[derive(PartialEq, Clone, Copy)]
        enum Last {
            None,
            Unit,
            Teen,
            Tens,
            Scale,
        }
        let mut last = Last::None;
        while j < words.len() {
            let w = words[j].as_str();
            if let Some(u) = unit(w) {
                let teen = u >= 10;
                let ok = match last {
                    Last::None | Last::Scale => true,
                    Last::Tens => !teen && u != 0,
                    Last::Unit | Last::Teen => false,
                };
                if !ok {
                    break;
                }
                current += u;
                last = if teen { Last::Teen } else { Last::Unit };
            } else if let Some(t) = tens(w) {
                if !matches!(last, Last::None | Last::Scale) {
                    break;
                }
                current += t;
                last = Last::Tens;
            } else if let Some(s) = scale(w) {
                if last == Last::None || last == Last::Scale {
                    break;
                }
                if s == 100 {
                    current *= 100;
                } else {
                    total += current * s;
                    current = 0;
                }
                last = Last::Scale;
            } else if w == "and"
                && last == Last::Scale
                && words
                    .get(j + 1)
                    .is_some_and(|n| unit(n).is_some() || tens(n).is_some())
            {
                // "one hundred and five"
            } else {
                break;
            }
            j += 1;
        }
        if j > i {
            out.push((total + current).to_string());
            i = j;
        } else {
            out.push(words[i].clone());
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_words_become_digits() {
        assert_eq!(normalize("Press one"), "press 1");
        assert_eq!(normalize("press 1."), "press 1");
        assert_eq!(normalize("Twenty-one"), "21");
        assert_eq!(normalize("one hundred and five"), "105");
        assert_eq!(normalize("one eight hundred"), "1 800");
        assert_eq!(normalize("one two three"), "1 2 3");
        assert_eq!(normalize("two thousand twenty six"), "2026");
        assert_eq!(normalize("1-800-555-1212"), "1 800 555 1212");
        assert_eq!(normalize("$1,000.50"), "1000.50");
        assert_eq!(normalize("for sales and service"), "for sales and service");
    }

    #[test]
    fn punctuation_case_and_symbols() {
        assert_eq!(
            normalize("Thank you for calling! For billing, press 1..."),
            "thank you for calling for billing press 1"
        );
        assert_eq!(normalize("Press #"), "press pound");
        assert_eq!(normalize("press the pound key"), "press the pound key");
        assert_eq!(normalize("press hash"), "press pound");
        assert_eq!(normalize("Press *9"), "press star 9");
        assert_eq!(normalize("You're"), "youre");
    }

    #[test]
    fn exact_is_all_or_nothing() {
        assert!(
            assert_text(
                "For billing, press one.",
                "for billing press 1",
                MatchMode::Exact
            )
            .pass
        );
        let r = assert_text(
            "For billing, press two.",
            "for billing press 1",
            MatchMode::Exact,
        );
        assert!(!r.pass);
        assert_eq!(r.heard, "For billing, press two.");
        assert_eq!(r.heard_normalized, "for billing press 2");
        assert!(
            !assert_text(
                "Welcome. For billing press 1",
                "for billing press 1",
                MatchMode::Exact
            )
            .pass
        );
    }

    #[test]
    fn contains_needs_whole_words_in_order() {
        let heard = "Thank you for calling. For billing, press one. For support, press two.";
        assert!(assert_text(heard, "for support press 2", MatchMode::Contains).pass);
        assert!(!assert_text(heard, "press 2 for support", MatchMode::Contains).pass);
        // Whole words: "press 1" is not inside "press 12".
        assert!(!assert_text("press twelve", "press 1", MatchMode::Contains).pass);
    }

    #[test]
    fn empty_expected_never_passes() {
        assert!(!assert_text("", "", MatchMode::Exact).pass);
        assert!(!assert_text("hello", " ... ", MatchMode::Contains).pass);
    }

    #[test]
    fn match_modes_parse() {
        assert_eq!(MatchMode::parse(None).unwrap(), MatchMode::Exact);
        assert_eq!(
            MatchMode::parse(Some("Contains")).unwrap(),
            MatchMode::Contains
        );
        assert!(MatchMode::parse(Some("fuzzy")).is_err());
    }
}
