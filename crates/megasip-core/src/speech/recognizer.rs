//! Recognizers: audio of one utterance in, text out. One trait so another engine
//! (Parakeet, a cloud service) can sit beside Whisper without touching the capture, VAD,
//! tools or model management.

use super::models::{self, Engine, ModelInfo};

/// Turns one utterance (16 kHz mono, i16) into text. Loaded once per session and shared;
/// calls may come from several threads, so implementations serialize as they need to.
pub trait Recognizer: Send + Sync {
    fn transcribe(&self, pcm: &[i16]) -> Result<String, String>;
    /// The model's id, as the catalog names it.
    fn model(&self) -> &str;
}

/// Load `m` with the recognizer its engine needs. Slow (seconds): call it off any UI or
/// audio thread.
/// `runtime` is the ONNX Runtime setting, for the engines that run on it (Parakeet).
pub fn load(m: &'static ModelInfo, runtime: &str) -> Result<Box<dyn Recognizer>, String> {
    if !models::installed(m) {
        return Err(super::NO_MODEL.into());
    }
    match m.engine {
        Engine::Whisper => Ok(Box::new(whisper::Whisper::load(m)?)),
        Engine::Parakeet => Ok(Box::new(super::parakeet::Parakeet::load(m, runtime)?)),
        Engine::Kokoro | Engine::OnnxRuntime => {
            Err(format!("{} is not a speech recognition model", m.id))
        }
    }
}

mod whisper {
    use super::super::models::{self, ModelInfo};
    use super::Recognizer;
    use std::sync::{Mutex, Once};
    use whisper_rs::{
        FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    };

    pub struct Whisper {
        id: &'static str,
        english_only: bool,
        /// One decoding state, reused; whisper.cpp decodes one utterance at a time anyway.
        state: Mutex<WhisperState>,
        _ctx: WhisperContext,
    }

    static LOG_HOOKS: Once = Once::new();

    impl Whisper {
        pub fn load(m: &'static ModelInfo) -> Result<Whisper, String> {
            // whisper.cpp and ggml print to stdout by default, which is the MCP channel in
            // headless mode: send them to tracing instead.
            LOG_HOOKS.call_once(whisper_rs::install_logging_hooks);
            let path = models::file_path(&m.files[0]);
            let started = std::time::Instant::now();
            let ctx = WhisperContext::new_with_params(&path, WhisperContextParameters::default())
                .map_err(|e| format!("Couldn't load {}: {e}", path.display()))?;
            let state = ctx
                .create_state()
                .map_err(|e| format!("Couldn't start {}: {e}", m.id))?;
            tracing::info!(
                "speech model {} loaded in {} ms",
                m.id,
                started.elapsed().as_millis()
            );
            Ok(Whisper {
                id: m.id,
                english_only: m.english_only,
                state: Mutex::new(state),
                _ctx: ctx,
            })
        }
    }

    /// Encoder frames for `secs` of audio (whisper's audio_ctx), from
    /// `MEGASIP_SPEECH_AUDIO_CTX`: unset or "auto" fits the window to the clip with some
    /// margin, "full" uses the whole 30 s window, a number sets it outright. Whisper
    /// always encodes its whole window, so for a 4 s prompt "full" did about 4 times the
    /// work (3.1 s against 0.7 s on CI, same words heard).
    fn audio_ctx(secs: f64) -> i32 {
        match std::env::var("MEGASIP_SPEECH_AUDIO_CTX").ok().as_deref() {
            None | Some("auto") => ((secs * 50.0).ceil() as i32 + 128).clamp(256, 1500),
            Some("full") => 0,
            Some(n) => n.trim().parse().unwrap_or(0),
        }
    }

    /// Recognition threads: `MEGASIP_SPEECH_THREADS`, else at most 4 (whisper.cpp's own
    /// default). More barely speeds up a short prompt on a laptop, whose logical cores are
    /// mostly hyperthreads, and leaves nothing for the call's audio or the voice.
    fn threads() -> i32 {
        std::env::var("MEGASIP_SPEECH_THREADS")
            .ok()
            .and_then(|n| n.trim().parse::<i32>().ok())
            .filter(|n| *n > 0)
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4)
                    .clamp(1, 4) as i32
            })
    }

    impl Recognizer for Whisper {
        fn model(&self) -> &str {
            self.id
        }

        fn transcribe(&self, pcm: &[i16]) -> Result<String, String> {
            let mut audio: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
            // whisper.cpp ignores anything under a second; pad short prompts ("Goodbye.")
            // with silence.
            let min = 16_000 + 1_600;
            if audio.len() < min {
                audio.resize(min, 0.0);
            }
            let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            let threads = threads();
            p.set_n_threads(threads);
            p.set_language(Some(if self.english_only { "en" } else { "auto" }));
            p.set_translate(false);
            p.set_no_context(true);
            p.set_single_segment(true);
            p.set_no_timestamps(true);
            p.set_suppress_blank(true);
            p.set_suppress_nst(true);
            p.set_print_special(false);
            p.set_print_progress(false);
            p.set_print_realtime(false);
            p.set_print_timestamps(false);
            p.set_audio_ctx(audio_ctx(audio.len() as f64 / 16_000.0));
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.full(p, &audio)
                .map_err(|e| format!("Recognition failed: {e}"))?;
            let mut text = String::new();
            for seg in st.as_iter() {
                let s = seg.to_str_lossy().map_err(|e| e.to_string())?;
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(s.trim());
            }
            Ok(clean(&text))
        }
    }

    /// Drop Whisper's non-speech markers ("[BLANK_AUDIO]", "(music)") and tidy spaces.
    pub(super) fn clean(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut depth = 0;
        for c in s.chars() {
            match c {
                '[' | '(' => depth += 1,
                ']' | ')' if depth > 0 => depth -= 1,
                c if depth == 0 => out.push(c),
                _ => {}
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn markers_are_dropped() {
            assert_eq!(super::clean(" [BLANK_AUDIO] "), "");
            assert_eq!(
                super::clean("(music) Thank you for calling.  For billing, press 1."),
                "Thank you for calling. For billing, press 1."
            );
        }
    }
}
