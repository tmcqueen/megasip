//! Text to speech for agents (`speak_text`): Kokoro on ONNX Runtime, with misaki as the
//! phonemizer.
//!
//! Text is spoken a sentence at a time: each sentence is phonemized and synthesized, and
//! handed on as soon as it's ready, so a long reply starts playing after the first
//! sentence (about a second) rather than after the whole thing. Synthesis runs on its own
//! thread and only ever fills a queue; the RTP side never waits on it.

pub mod kokoro;
pub mod phonemes;
mod vocab;
pub mod voices;

use super::models::{self, Engine, ModelInfo};
use std::sync::{Arc, Mutex, OnceLock};

/// Kokoro's output rate.
pub const RATE: u32 = 24_000;

pub const NO_MODEL: &str =
    "No voice model installed: download one in MegaSIP's Preferences > Agents > Text to Speech.";

/// Phonemes in, audio (RATE, mono, -1..1) out. Loaded once and shared.
pub trait Synthesizer: Send + Sync {
    fn model(&self) -> &str;
    fn has_voice(&self, voice: &str) -> bool;
    fn synthesize(&self, phonemes: &str, voice: &str, speed: f32) -> Result<Vec<f32>, String>;
}

/// Load `m` with the engine it needs. Slow (the runtime, then the model): call it off any
/// UI or audio thread.
pub fn load(m: &'static ModelInfo, runtime: &str) -> Result<Arc<dyn Synthesizer>, String> {
    if !models::installed(m) {
        return Err(NO_MODEL.into());
    }
    match m.engine {
        Engine::Kokoro => Ok(Arc::new(kokoro::Kokoro::load(m, runtime)?)),
        _ => Err(format!("{} is not a voice model", m.id)),
    }
}

/// The loaded synthesizer, kept for the session.
#[derive(Default)]
struct Loaded {
    synth: Option<Arc<dyn Synthesizer>>,
    loading: Option<&'static str>,
    error: Option<(String, String)>,
}

fn loaded() -> &'static Mutex<Loaded> {
    static L: OnceLock<Mutex<Loaded>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// The synthesizer for `model_id`, loading it (blocking) if it isn't loaded yet.
pub fn synthesizer(model_id: &str, runtime: &str) -> Result<Arc<dyn Synthesizer>, String> {
    let m = models::find(model_id)
        .filter(|m| m.engine.is_synthesizer())
        .ok_or_else(|| {
            format!("Unknown voice model \"{model_id}\"; pick one in Preferences > Agents > Text to Speech")
        })?;
    {
        let g = loaded().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = g.synth.as_ref().filter(|s| s.model() == m.id) {
            return Ok(s.clone());
        }
    }
    let s = load(m, runtime);
    let mut g = loaded().lock().unwrap_or_else(|e| e.into_inner());
    g.loading = None;
    match s {
        Ok(s) => {
            g.synth = Some(s.clone());
            g.error = None;
            Ok(s)
        }
        Err(e) => {
            g.error = Some((m.id.to_string(), e.clone()));
            Err(e)
        }
    }
}

/// Start loading in the background (an agent joined and preload is on), with the
/// dictionaries for the voice's accent. Does nothing if the model isn't installed.
pub fn preload(model_id: String, voice: String, runtime: String) {
    let Some(m) = models::find(&model_id).filter(|m| models::installed(m)) else {
        return;
    };
    {
        let mut g = loaded().lock().unwrap_or_else(|e| e.into_inner());
        if g.loading.is_some() || g.synth.as_ref().is_some_and(|s| s.model() == m.id) {
            return;
        }
        g.loading = Some(m.id);
    }
    let _ = std::thread::Builder::new()
        .name("megasip-tts-load".into())
        .spawn(move || {
            phonemes::warm(is_british(&voice));
            if let Err(e) = synthesizer(&model_id, &runtime) {
                tracing::warn!("voice model {model_id}: {e}");
            }
        });
}

/// Drop the loaded synthesizer (its model is being deleted, or the agent left).
pub fn unload() {
    let mut g = loaded().lock().unwrap_or_else(|e| e.into_inner());
    g.synth = None;
    g.error = None;
}

/// Preferences > Agents > Text to Speech: the voice models, ONNX Runtime (MegaSIP's own
/// download and what would be loaded), the voices and what's loaded, as JSON.
pub fn preferences_json(downloads: &models::Downloads, runtime_setting: &str) -> serde_json::Value {
    let all = models::catalog_json(downloads);
    let synths: Vec<serde_json::Value> = all
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|m| m["synthesizer"].as_bool() == Some(true))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let runtime = models::find(models::RUNTIME_ID).map(|m| {
        serde_json::json!({
            "id": m.id,
            "sizeMib": m.size_mib,
            "note": m.note,
            "installed": models::installed(m),
            "download": downloads.progress(m.id),
        })
    });
    serde_json::json!({
        "models": synths,
        "runtime": runtime,
        "runtimeStatus": crate::onnx::status(runtime_setting),
        "runtimeDir": crate::onnx::own_dir().display().to_string(),
        "minRuntime": crate::onnx::MIN_VERSION,
        "voices": voices::VOICES,
        "state": state(),
    })
}

/// Say `text` on this computer's speaker (Preferences' voice preview): loads the model if
/// needed, so run it off the UI thread. `play` gets 48 kHz audio.
pub fn preview(
    model_id: &str,
    runtime: &str,
    text: &str,
    voice: &str,
    speed: f32,
    play: impl Fn(&[i16]),
) -> Result<(), String> {
    let synth = synthesizer(model_id, runtime)?;
    let mut up = crate::media::dsp::Resampler::new(RATE, 48_000);
    speak(&*synth, text, voice, speed.clamp(0.5, 2.0), |pcm| {
        play(&up.process(&pcm));
        true
    })
    .map(|_| ())
}

/// "loaded", "loading", "not loaded", or the load error: for speech_status and Preferences.
pub fn state() -> serde_json::Value {
    let g = loaded().lock().unwrap_or_else(|e| e.into_inner());
    serde_json::json!({
        "loaded": g.synth.as_ref().map(|s| s.model().to_string()),
        "loading": g.loading,
        "error": g.error.as_ref().map(|(_, e)| e.clone()),
    })
}

/// The bf_ and bm_ voices are British; they need UK phonemes.
pub fn is_british(voice: &str) -> bool {
    voice.starts_with('b')
}

/// Split text into sentences to synthesize one at a time. Keeps the punctuation (Kokoro
/// uses it for intonation); a sentence ends at . ! ? or a line break followed by space.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '\n' {
            push_sentence(&mut out, &mut cur);
            continue;
        }
        cur.push(c);
        let ends = matches!(c, '.' | '!' | '?' | '…')
            && chars.get(i + 1).is_none_or(|n| n.is_whitespace())
            // "Dr." "e.g." "3.5": a lone capital or a short abbreviation isn't an end.
            && !is_abbreviation(&cur);
        if ends {
            push_sentence(&mut out, &mut cur);
        }
    }
    push_sentence(&mut out, &mut cur);
    out
}

fn push_sentence(out: &mut Vec<String>, cur: &mut String) {
    let s = cur.trim();
    if s.chars().any(|c| c.is_alphanumeric()) {
        out.push(s.to_string());
    }
    cur.clear();
}

fn is_abbreviation(sentence: &str) -> bool {
    let last = sentence
        .trim_end_matches(['.', '!', '?', '…'])
        .rsplit(|c: char| c.is_whitespace())
        .next()
        .unwrap_or("");
    matches!(
        last.to_ascii_lowercase().as_str(),
        "mr" | "mrs" | "ms" | "dr" | "st" | "vs" | "etc" | "e.g" | "i.e" | "no" | "ext"
    ) || (last.len() == 1 && last.chars().all(|c| c.is_ascii_uppercase()))
}

/// What speaking one piece of text produced, for the tool's result.
#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spoken {
    pub phonemes: String,
    pub unknown_words: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown_via: Option<&'static str>,
    pub sentences: usize,
    /// Milliseconds of audio made, and how long making it took.
    pub audio_ms: u64,
    pub synth_ms: u64,
}

/// Speak `text`: each sentence's audio (RATE, i16) goes to `out` as soon as it's made.
/// `out` returns false to stop (the call ended, or the agent called stop_audio).
pub fn speak(
    synth: &dyn Synthesizer,
    text: &str,
    voice: &str,
    speed: f32,
    mut out: impl FnMut(Vec<i16>) -> bool,
) -> Result<Spoken, String> {
    if !synth.has_voice(voice) {
        return Err(format!(
            "No voice called \"{voice}\"; voices are: {}",
            voices::VOICES
                .iter()
                .map(|v| v.id)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let british = is_british(voice);
    let mut r = Spoken::default();
    let mut samples = 0u64;
    for s in sentences(text) {
        let started = std::time::Instant::now();
        let p = phonemes::phonemize(&s, british)?;
        let audio = synth.synthesize(&p.phonemes, voice, speed)?;
        r.synth_ms += started.elapsed().as_millis() as u64;
        if !r.phonemes.is_empty() {
            r.phonemes.push(' ');
        }
        r.phonemes.push_str(&p.phonemes);
        r.unknown_words.extend(p.unknown);
        r.unknown_via = r.unknown_via.or(p.unknown_via);
        r.sentences += 1;
        samples += audio.len() as u64;
        let pcm: Vec<i16> = audio
            .iter()
            .map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
        if !out(pcm) {
            break;
        }
    }
    r.audio_ms = samples * 1000 / RATE as u64;
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_sentences() {
        assert_eq!(
            sentences("Hello there. I'd like billing, please!  Is Dr. Smith in?\nThanks"),
            vec![
                "Hello there.",
                "I'd like billing, please!",
                "Is Dr. Smith in?",
                "Thanks"
            ]
        );
        assert_eq!(
            sentences("Pi is 3.14 exactly."),
            vec!["Pi is 3.14 exactly."]
        );
        assert_eq!(sentences("Press 1. ..."), vec!["Press 1."]);
        assert!(sentences("  ").is_empty());
    }

    struct Fake;
    impl Synthesizer for Fake {
        fn model(&self) -> &str {
            "fake"
        }
        fn has_voice(&self, v: &str) -> bool {
            v == "af_heart"
        }
        fn synthesize(&self, p: &str, _: &str, _: f32) -> Result<Vec<f32>, String> {
            Ok(vec![0.5; p.chars().count() * 100])
        }
    }

    #[test]
    fn speaks_a_sentence_at_a_time_and_stops_when_told() {
        let mut chunks = 0;
        let r = speak(&Fake, "One. Two. Three.", "af_heart", 1.0, |pcm| {
            assert_eq!(pcm[0], 16383);
            chunks += 1;
            chunks < 2
        })
        .unwrap();
        assert_eq!(chunks, 2);
        assert_eq!(r.sentences, 2);
        assert!(speak(&Fake, "Hi.", "zz_nobody", 1.0, |_| true).is_err());
    }
}
