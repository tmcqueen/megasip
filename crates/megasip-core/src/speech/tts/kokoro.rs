//! Kokoro-82M on ONNX Runtime: phoneme tokens, a voice's style vector and a speed in,
//! 24 kHz audio out.

use super::voices::Voices;
use super::{vocab, Synthesizer};
use crate::speech::models::{self, ModelInfo};
use ort::session::Session;
use ort::value::Tensor;
use std::sync::Mutex;

/// The most phoneme tokens Kokoro takes at once (its voices have a style for each count).
const MAX_TOKENS: usize = super::voices::ROWS;

pub struct Kokoro {
    id: &'static str,
    session: Mutex<Session>,
    /// "input_ids" in newer exports, "tokens" in older ones.
    tokens_input: String,
    voices: Voices,
}

impl Kokoro {
    pub fn load(m: &'static ModelInfo, runtime: &str) -> Result<Kokoro, String> {
        let env = crate::onnx::environment(runtime)?;
        let started = std::time::Instant::now();
        let path = models::file_path(&m.files[0]);
        let threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(1, 4))
            .unwrap_or(2);
        let fail = |e: String| format!("Couldn't load {}: {e}", path.display());
        let session = Session::builder(&env)
            .map_err(|e| fail(e.to_string()))?
            .with_intra_threads(threads)
            .map_err(|e| fail(e.to_string()))?
            .commit_from_file(&path)
            .map_err(|e| fail(e.to_string()))?;
        let tokens_input = if session.inputs().iter().any(|i| i.name() == "input_ids") {
            "input_ids"
        } else {
            "tokens"
        }
        .to_string();
        let voices = Voices::load(&models::file_path(&models::KOKORO_VOICES))?;
        tracing::info!(
            "voice model {} loaded in {} ms",
            m.id,
            started.elapsed().as_millis()
        );
        Ok(Kokoro {
            id: m.id,
            session: Mutex::new(session),
            tokens_input,
            voices,
        })
    }

    fn run(&self, ids: &[i64], voice: &str, speed: f32) -> Result<Vec<f32>, String> {
        let style = self
            .voices
            .style(voice, ids.len())
            .ok_or_else(|| format!("No voice called \"{voice}\""))?
            .to_vec();
        let mut tokens = Vec::with_capacity(ids.len() + 2);
        tokens.push(0);
        tokens.extend_from_slice(ids);
        tokens.push(0);
        let n = tokens.len();
        let t = Tensor::from_array(([1usize, n], tokens)).map_err(|e| e.to_string())?;
        let s = Tensor::from_array(([1usize, super::voices::STYLE], style))
            .map_err(|e| e.to_string())?;
        let sp = Tensor::from_array(([1usize], vec![speed])).map_err(|e| e.to_string())?;
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let out = session
            .run(ort::inputs![self.tokens_input.as_str() => t, "style" => s, "speed" => sp])
            .map_err(|e| format!("Speech synthesis failed: {e}"))?;
        let (_, audio) = out[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("Speech synthesis failed: {e}"))?;
        Ok(audio.to_vec())
    }
}

impl Synthesizer for Kokoro {
    fn model(&self) -> &str {
        self.id
    }

    fn has_voice(&self, voice: &str) -> bool {
        self.voices.has(voice)
    }

    fn synthesize(&self, phonemes: &str, voice: &str, speed: f32) -> Result<Vec<f32>, String> {
        let mut audio = Vec::new();
        for piece in split_tokens(phonemes) {
            if !piece.is_empty() {
                audio.extend(self.run(&piece, voice, speed)?);
            }
        }
        Ok(audio)
    }
}

/// Token ids for `phonemes` (symbols Kokoro doesn't know are dropped), in pieces of at most
/// MAX_TOKENS, broken after punctuation or a space where possible.
fn split_tokens(phonemes: &str) -> Vec<Vec<i64>> {
    let chars: Vec<char> = phonemes
        .chars()
        .filter(|c| vocab::id(*c).is_some())
        .collect();
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let mut end = (start + MAX_TOKENS).min(chars.len());
        if end < chars.len() {
            let window = &chars[start..end];
            let cut = window
                .iter()
                .rposition(|c| matches!(c, '.' | '!' | '?' | ';' | ':' | ','))
                .or_else(|| window.iter().rposition(|c| *c == ' '));
            if let Some(k) = cut.filter(|k| *k > 0) {
                end = start + k + 1;
            }
        }
        pieces.push(
            chars[start..end]
                .iter()
                .filter_map(|c| vocab::id(*c))
                .collect(),
        );
        start = end;
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_phoneme_strings_split_at_punctuation() {
        let one = "hˈɛlO, wˈɜɹld. ";
        let long: String = one.repeat(60);
        let pieces = split_tokens(&long);
        assert!(pieces.len() >= 2);
        assert!(pieces.iter().all(|p| p.len() <= MAX_TOKENS));
        let comma = vocab::id(',').unwrap();
        let stop = vocab::id('.').unwrap();
        let space = vocab::id(' ').unwrap();
        let last = *pieces[0].last().unwrap();
        assert!(last == comma || last == stop || last == space);
        assert_eq!(
            pieces.iter().map(Vec::len).sum::<usize>(),
            long.chars().count()
        );
        assert!(split_tokens("❓").is_empty());
    }
}
