//! Text to phonemes for Kokoro: misaki-rs, a Rust port of Kokoro's own English phonemizer
//! (dictionaries and part-of-speech tagger built in, so heteronyms like "record" come out
//! right).
//!
//! misaki leaves out a word it doesn't know (a brand, a surname). MegaSIP never sends that
//! silence without saying so: an unknown word goes to the `espeak-ng` program when it's
//! installed (run as a separate process; MegaSIP doesn't link espeak-ng), and otherwise is
//! spelled out letter by letter. Either way it's listed in [`Phonemes::unknown`], so the
//! agent can respell it.
//!
//! The espeak IPA to misaki conversion is ported from misaki-rs's `EspeakFallback` (MIT),
//! which is itself a port of `EspeakFallback` in hexgrad's Misaki (Apache-2.0); see the
//! notice above `espeak_to_misaki`.

use misaki_rs::fallback::{Fallback, FallbackError};
use misaki_rs::{Language, G2P};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Phonemes {
    pub phonemes: String,
    /// Words misaki didn't know, in order.
    pub unknown: Vec<String>,
    /// How the unknown words were said: "espeak-ng" or "spelled".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown_via: Option<&'static str>,
}

struct Engine {
    g2p: G2P,
    unknown: Arc<Mutex<Vec<String>>>,
    via: &'static str,
}

static US: OnceLock<Mutex<Engine>> = OnceLock::new();
static GB: OnceLock<Mutex<Engine>> = OnceLock::new();

fn engine(british: bool) -> &'static Mutex<Engine> {
    let cell = if british { &GB } else { &US };
    cell.get_or_init(|| {
        let unknown = Arc::new(Mutex::new(Vec::new()));
        let espeak = espeak_available();
        let fb = WordFallback {
            british,
            espeak,
            unknown: unknown.clone(),
        };
        let lang = if british {
            Language::EnglishGB
        } else {
            Language::EnglishUS
        };
        Mutex::new(Engine {
            g2p: G2P::with_fallback(lang, Some(Box::new(fb))),
            unknown,
            via: if espeak { "espeak-ng" } else { "spelled" },
        })
    })
}

/// Load the dictionaries ahead of time (a few hundred ms), so the first sentence isn't
/// late.
pub fn warm(british: bool) {
    let _ = engine(british);
}

/// `text` in misaki's phoneme notation. `british` picks UK English (the bf_/bm_ voices).
pub fn phonemize(text: &str, british: bool) -> Result<Phonemes, String> {
    let text = normalize(text);
    let e = engine(british).lock().unwrap_or_else(|e| e.into_inner());
    e.unknown.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let (ph, _) = e
        .g2p
        .g2p(&text)
        .map_err(|err| format!("Couldn't phonemize \"{text}\": {err}"))?;
    let unknown = std::mem::take(&mut *e.unknown.lock().unwrap_or_else(|e| e.into_inner()));
    Ok(Phonemes {
        phonemes: ph.replace('❓', "").trim().to_string(),
        unknown_via: (!unknown.is_empty()).then_some(e.via),
        unknown,
    })
}

/// What misaki reads badly: clock times ("3:30" became "three ❓ thirty").
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let digit_before = i > 0 && chars[i - 1].is_ascii_digit();
        let two_after = chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())
            && chars.get(i + 2).is_some_and(|c| c.is_ascii_digit())
            && !chars.get(i + 3).is_some_and(|c| c.is_ascii_digit());
        if c == ':' && digit_before && two_after {
            if chars[i + 1] == '0' && chars[i + 2] == '0' {
                out.push_str(" o'clock");
                i += 3;
                continue;
            }
            if chars[i + 1] == '0' {
                out.push_str(" oh ");
                out.push(chars[i + 2]);
                i += 3;
                continue;
            }
            out.push(' ');
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

struct WordFallback {
    british: bool,
    espeak: bool,
    unknown: Arc<Mutex<Vec<String>>>,
}

impl Fallback for WordFallback {
    fn phonemize(&self, word: &str) -> Result<String, FallbackError> {
        let no = || FallbackError::NoPhonemes {
            word: word.to_string(),
        };
        if !word.chars().any(|c| c.is_alphanumeric()) {
            return Err(no());
        }
        self.unknown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(word.to_string());
        if self.espeak {
            if let Some(ipa) = espeak_ipa(word, self.british) {
                let p = espeak_to_misaki(&ipa, self.british);
                if !p.trim().is_empty() {
                    return Ok(p);
                }
            }
        }
        let spelled = spell(word, self.british);
        if spelled.is_empty() {
            Err(no())
        } else {
            Ok(spelled)
        }
    }
}

/// Letter and digit names, in misaki notation.
fn spell(word: &str, british: bool) -> String {
    let parts: Vec<&str> = word
        .chars()
        .filter_map(|c| {
            Some(match c.to_ascii_lowercase() {
                'a' => "ˈA",
                'b' => "bˈi",
                'c' => "sˈi",
                'd' => "dˈi",
                'e' => "ˈi",
                'f' => "ˈɛf",
                'g' => "ʤˈi",
                'h' => "ˈAʧ",
                'i' => "ˈI",
                'j' => "ʤˈA",
                'k' => "kˈA",
                'l' => "ˈɛl",
                'm' => "ˈɛm",
                'n' => "ˈɛn",
                'o' if british => "ˈQ",
                'o' => "ˈO",
                'p' => "pˈi",
                'q' => "kjˈu",
                'r' if british => "ˈɑː",
                'r' => "ˈɑɹ",
                's' => "ˈɛs",
                't' => "tˈi",
                'u' => "jˈu",
                'v' => "vˈi",
                'w' => "dˈʌbᵊljˌu",
                'x' => "ˈɛks",
                'y' => "wˈI",
                'z' if british => "zˈɛd",
                'z' => "zˈi",
                '0' if british => "zˈɪəɹQ",
                '0' => "zˈɪɹO",
                '1' => "wˈʌn",
                '2' => "tˈu",
                '3' => "θɹˈi",
                '4' if british => "fˈɔː",
                '4' => "fˈɔɹ",
                '5' => "fˈIv",
                '6' => "sˈɪks",
                '7' => "sˈɛvən",
                '8' => "ˈAt",
                '9' => "nˈIn",
                _ => return None,
            })
        })
        .collect();
    parts.join(" ")
}

fn espeak_available() -> bool {
    std::process::Command::new(espeak_program())
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn espeak_program() -> String {
    std::env::var("MEGASIP_ESPEAK").unwrap_or_else(|_| "espeak-ng".into())
}

fn espeak_ipa(word: &str, british: bool) -> Option<String> {
    let out = std::process::Command::new(espeak_program())
        .args([
            "-q",
            "--ipa",
            "--tie=^",
            "-v",
            if british { "en" } else { "en-us" },
            "--",
        ])
        .arg(word)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!s.is_empty()).then_some(s)
}

// `espeak_to_misaki` (its `E2M` table and the replacements after it) is adapted from
// misaki-rs 0.11.0, `src/fallback.rs`, https://github.com/MicheleYin/misaki-rs
//
// Copyright (c) 2026 Michele Yin
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.
//
// misaki-rs ported it from Misaki, `misaki/espeak.py`, https://github.com/hexgrad/misaki,
// by hexgrad and the Misaki contributors, licensed under the Apache License, Version 2.0
// (see `LICENSES/Apache-2.0.txt`).
//
// Changes: translated from Python to Rust (by misaki-rs), then adapted for MegaSIP.
/// espeak-ng IPA to misaki's symbols (port of misaki's E2M table and post-passes).
fn espeak_to_misaki(ipa: &str, british: bool) -> String {
    const E2M: &[(&str, &str)] = &[
        ("ʔˌn\u{0329}", "ʔn"),
        ("ʔn\u{0329}", "ʔn"),
        ("a^ɪ", "I"),
        ("aɪ", "I"),
        ("a^ʊ", "W"),
        ("aʊ", "W"),
        ("d^ʒ", "ʤ"),
        ("dʒ", "ʤ"),
        ("e^ɪ", "A"),
        ("eɪ", "A"),
        ("t^ʃ", "ʧ"),
        ("tʃ", "ʧ"),
        ("ɔ^ɪ", "Y"),
        ("ɔɪ", "Y"),
        ("ə^l", "ᵊl"),
        ("ʲo", "jo"),
        ("ʲə", "jə"),
        ("ʲ", ""),
        ("ɚ", "əɹ"),
        ("r", "ɹ"),
        ("x", "k"),
        ("ç", "k"),
        ("ɐ", "ə"),
        ("ɬ", "l"),
        ("\u{0303}", ""),
    ];
    let mut ps = ipa.trim().to_string();
    for (old, new) in E2M {
        ps = ps.replace(old, new);
    }
    // A syllabic mark after a consonant becomes ᵊ before it.
    let chars: Vec<char> = ps.chars().collect();
    let mut out = String::with_capacity(ps.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i + 1] == '\u{0329}' && !chars[i].is_whitespace() {
            out.push('ᵊ');
            out.push(chars[i]);
            i += 2;
        } else {
            if chars[i] != '\u{0329}' {
                out.push(chars[i]);
            }
            i += 1;
        }
    }
    ps = out;
    if british {
        ps = ps
            .replace("e^ə", "ɛː")
            .replace("eə", "ɛː")
            .replace("iə", "ɪə")
            .replace("ə^ʊ", "Q")
            .replace("əʊ", "Q");
    } else {
        ps = ps
            .replace("o^ʊ", "O")
            .replace("oʊ", "O")
            .replace("ɜːɹ", "ɜɹ")
            .replace("ɜː", "ɜɹ")
            .replace("ɪə", "iə")
            .replace('ː', "");
    }
    ps.replace('o', "ɔ")
        .replace('ɾ', "T")
        .replace('ʔ', "t")
        .replace('^', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_times() {
        assert_eq!(normalize("at 3:30 PM"), "at 3 30 PM");
        assert_eq!(normalize("at 9:00"), "at 9 o'clock");
        assert_eq!(normalize("at 9:05"), "at 9 oh 5");
        assert_eq!(normalize("Note: 3 items"), "Note: 3 items");
        assert_eq!(normalize("ratio 16:9"), "ratio 16:9");
    }

    #[test]
    fn spells_letters_and_digits() {
        assert_eq!(spell("Ab1", false), "ˈA bˈi wˈʌn");
        assert_eq!(spell("z", true), "zˈɛd");
        assert_eq!(spell("--", false), "");
    }

    #[test]
    fn espeak_symbols_become_misaki() {
        assert_eq!(espeak_to_misaki("zˈa^ɪksɛl", false), "zˈIksɛl");
        assert_eq!(espeak_to_misaki("ɡˈo^ʊ", false), "ɡˈO");
        assert_eq!(espeak_to_misaki("bˈʌɾɚ", false), "bˈʌTəɹ");
    }

    #[test]
    fn known_words_and_unknown_ones() {
        // Without espeak-ng on the PATH the unknown word is spelled.
        std::env::set_var("MEGASIP_ESPEAK", "/nonexistent/espeak-ng");
        let p = phonemize("Please hold for Zyxel support.", false).unwrap();
        assert!(p.phonemes.starts_with("plˈiz hˈOld"), "{}", p.phonemes);
        assert_eq!(p.unknown, vec!["Zyxel"]);
        assert_eq!(p.unknown_via, Some("spelled"));
        assert!(p.phonemes.contains("zˈi wˈI ˈɛks"), "{}", p.phonemes);
        let again = phonemize("Thank you.", false).unwrap();
        assert!(again.unknown.is_empty());
    }
}
