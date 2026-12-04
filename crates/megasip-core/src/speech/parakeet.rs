//! NVIDIA's Parakeet TDT (0.6B, CC BY 4.0) on ONNX Runtime: the sherpa-onnx export, three
//! graphs (encoder, prediction network, joiner) and a token list.
//!
//! MegaSIP computes the encoder's input itself, the way NeMo does (pre-emphasis, a 512
//! point STFT with a 25 ms Hann window every 10 ms, 128 Slaney mel bands, log, then
//! per-band normalization), and decodes greedily: at each encoder frame the joiner gives a
//! token and how many frames to skip (TDT's durations), which is what makes it fast.
//! The feature code follows parakeet-rs (MIT OR Apache-2.0).

use super::models::{self, ModelInfo};
use super::recognizer::Recognizer;
use ort::session::Session;
use ort::value::Tensor;
use realfft::RealFftPlanner;
use std::sync::{Arc, Mutex};

const RATE: usize = 16_000;
const N_FFT: usize = 512;
const WIN: usize = 400;
const HOP: usize = 160;
const MELS: usize = 128;
/// Prediction network: 2 LSTM layers of 640.
const PRED_LAYERS: usize = 2;
const PRED_HIDDEN: usize = 640;
/// Tokens one encoder frame may emit before decoding moves on regardless.
const MAX_SYMBOLS_PER_FRAME: usize = 10;

/// The files a Parakeet model directory holds (MegaSIP unpacks just these).
pub const FILES: &[&str] = &[
    "encoder.int8.onnx",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];

/// The prediction network's output, and its new hidden and cell states.
type Pred = (Vec<f32>, Vec<f32>, Vec<f32>);

pub struct Parakeet {
    id: &'static str,
    /// One utterance at a time: the three sessions are used together.
    sessions: Mutex<Sessions>,
    /// Token text by id; the last one is the blank.
    vocab: Vec<String>,
    mel: Mel,
}

struct Sessions {
    encoder: Session,
    decoder: Session,
    joiner: Session,
}

impl Parakeet {
    pub fn load(m: &'static ModelInfo, runtime: &str) -> Result<Parakeet, String> {
        let env = crate::onnx::environment(runtime)?;
        let dir = models::model_dir(m);
        let started = std::time::Instant::now();
        let threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(1, 4))
            .unwrap_or(2);
        let open = |name: &str| -> Result<Session, String> {
            let path = dir.join(name);
            let fail = |e: String| format!("Couldn't load {}: {e}", path.display());
            Session::builder(&env)
                .map_err(|e| fail(e.to_string()))?
                .with_intra_threads(threads)
                .map_err(|e| fail(e.to_string()))?
                // Prepacking copies the int8 weights into a second layout: about 300 MB
                // more for no measurable speed on these graphs.
                .with_prepacking(false)
                .map_err(|e| fail(e.to_string()))?
                .commit_from_file(&path)
                .map_err(|e| fail(e.to_string()))
        };
        let sessions = Sessions {
            encoder: open(FILES[0])?,
            decoder: open(FILES[1])?,
            joiner: open(FILES[2])?,
        };
        let tokens = dir.join(FILES[3]);
        let text = std::fs::read_to_string(&tokens)
            .map_err(|e| format!("Couldn't read {}: {e}", tokens.display()))?;
        let vocab = parse_tokens(&text)?;
        tracing::info!(
            "speech model {} loaded in {} ms",
            m.id,
            started.elapsed().as_millis()
        );
        Ok(Parakeet {
            id: m.id,
            sessions: Mutex::new(sessions),
            vocab,
            mel: Mel::new(),
        })
    }

    fn decode(
        &self,
        s: &mut Sessions,
        feats: Vec<f32>,
        frames: usize,
    ) -> Result<Vec<usize>, String> {
        let fail = |e: ort::Error| format!("Recognition failed: {e}");
        let x = Tensor::from_array(([1usize, MELS, frames], feats)).map_err(fail)?;
        let len = Tensor::from_array(([1usize], vec![frames as i64])).map_err(fail)?;
        let out = s.encoder.run(ort::inputs![x, len]).map_err(fail)?;
        let (shape, enc) = out[0].try_extract_tensor::<f32>().map_err(fail)?;
        let (_, enc_len) = out[1].try_extract_tensor::<i64>().map_err(fail)?;
        // [1, hidden, T]
        let (hidden, t_all) = (shape[1] as usize, shape[2] as usize);
        let t_len = (enc_len.first().copied().unwrap_or(0).max(0) as usize).min(t_all);
        let enc = enc.to_vec();
        drop(out);

        let blank = self.vocab.len() - 1;
        let mut state = vec![0f32; PRED_LAYERS * PRED_HIDDEN];
        let mut cell = vec![0f32; PRED_LAYERS * PRED_HIDDEN];
        let mut predict = |tok: usize, h: &[f32], c: &[f32]| -> Result<Pred, String> {
            let t = Tensor::from_array(([1usize, 1], vec![tok as i32])).map_err(fail)?;
            let tl = Tensor::from_array(([1usize], vec![1i32])).map_err(fail)?;
            let h =
                Tensor::from_array(([PRED_LAYERS, 1, PRED_HIDDEN], h.to_vec())).map_err(fail)?;
            let c =
                Tensor::from_array(([PRED_LAYERS, 1, PRED_HIDDEN], c.to_vec())).map_err(fail)?;
            let o = s.decoder.run(ort::inputs![t, tl, h, c]).map_err(fail)?;
            let g = o[0].try_extract_tensor::<f32>().map_err(fail)?.1.to_vec();
            let h = o[2].try_extract_tensor::<f32>().map_err(fail)?.1.to_vec();
            let c = o[3].try_extract_tensor::<f32>().map_err(fail)?.1.to_vec();
            Ok((g, h, c))
        };
        let (mut g, mut next_h, mut next_c) = predict(blank, &state, &cell)?;
        let mut tokens = Vec::new();
        let mut frame_vec = vec![0f32; hidden];
        let mut t = 0;
        let mut emitted = 0;
        while t < t_len {
            for (d, v) in frame_vec.iter_mut().enumerate() {
                *v = enc[d * t_all + t];
            }
            let e = Tensor::from_array(([1usize, hidden, 1], frame_vec.clone())).map_err(fail)?;
            let gt = Tensor::from_array(([1usize, PRED_HIDDEN, 1], g.clone())).map_err(fail)?;
            let o = s.joiner.run(ort::inputs![e, gt]).map_err(fail)?;
            let logits = o[0].try_extract_tensor::<f32>().map_err(fail)?.1;
            let tok = argmax(&logits[..=blank]);
            let dur = argmax(&logits[blank + 1..]);
            if tok != blank {
                tokens.push(tok);
                state = next_h;
                cell = next_c;
                (g, next_h, next_c) = predict(tok, &state, &cell)?;
                emitted += 1;
            }
            if dur > 0 {
                t += dur;
                emitted = 0;
            } else if tok == blank || emitted >= MAX_SYMBOLS_PER_FRAME {
                t += 1;
                emitted = 0;
            }
        }
        Ok(tokens)
    }
}

impl Recognizer for Parakeet {
    fn model(&self) -> &str {
        self.id
    }

    fn transcribe(&self, pcm: &[i16]) -> Result<String, String> {
        let audio: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
        let (feats, frames) = self.mel.features(&audio);
        if frames < 2 {
            return Ok(String::new());
        }
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let ids = self.decode(&mut s, feats, frames)?;
        Ok(detokenize(&self.vocab, &ids))
    }
}

fn argmax(v: &[f32]) -> usize {
    let mut best = 0;
    for (i, x) in v.iter().enumerate() {
        if *x > v[best] {
            best = i;
        }
    }
    best
}

/// sherpa-onnx's tokens.txt: "<text> <id>" per line, ids 0..n in order, the blank last.
fn parse_tokens(text: &str) -> Result<Vec<String>, String> {
    let mut vocab = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let (tok, id) = line
            .rsplit_once(' ')
            .ok_or_else(|| format!("tokens.txt line {}: no id", i + 1))?;
        if id.parse::<usize>().ok() != Some(vocab.len()) {
            return Err(format!("tokens.txt line {}: ids out of order", i + 1));
        }
        vocab.push(tok.to_string());
    }
    if vocab.last().map(String::as_str) != Some("<blk>") {
        return Err("tokens.txt doesn't end with the blank token".into());
    }
    Ok(vocab)
}

/// SentencePiece pieces to text: ▁ starts a word; <unk> and the like are dropped.
fn detokenize(vocab: &[String], ids: &[usize]) -> String {
    let mut out = String::new();
    for &i in ids {
        let Some(t) = vocab.get(i) else { continue };
        if t.starts_with('<') && t.ends_with('>') {
            continue;
        }
        out.push_str(&t.replace('\u{2581}', " "));
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// NeMo's log-mel features for Parakeet.
struct Mel {
    /// MELS x (N_FFT / 2 + 1), Slaney scale and normalization (librosa's defaults).
    bank: Vec<f32>,
    window: Vec<f32>,
    fft: Arc<dyn realfft::RealToComplex<f32>>,
}

impl Mel {
    fn new() -> Mel {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N_FFT);
        // torch.hann_window(periodic=False)
        let window = (0..WIN)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (WIN as f32 - 1.0)).cos())
            .collect();
        Mel {
            bank: mel_bank(),
            window,
            fft,
        }
    }

    /// Features as MELS rows of `frames` columns (the encoder's [1, MELS, T] layout).
    fn features(&self, audio: &[f32]) -> (Vec<f32>, usize) {
        let frames = audio.len() / HOP;
        let bins = N_FFT / 2 + 1;
        // Pre-emphasis, then centre padding of N_FFT / 2 on each side.
        let pad = N_FFT / 2;
        let mut x = vec![0f32; audio.len() + 2 * pad];
        for (i, s) in audio.iter().enumerate() {
            x[pad + i] = if i == 0 { *s } else { s - 0.97 * audio[i - 1] };
        }
        let off = (N_FFT - WIN) / 2;
        let mut input = self.fft.make_input_vec();
        let mut spec = self.fft.make_output_vec();
        let mut scratch = self.fft.make_scratch_vec();
        let mut power = vec![0f32; bins];
        let mut out = vec![0f32; MELS * frames];
        for f in 0..frames {
            let start = f * HOP;
            input.fill(0.0);
            for i in 0..WIN {
                input[off + i] = x[start + off + i] * self.window[i];
            }
            if self
                .fft
                .process_with_scratch(&mut input, &mut spec, &mut scratch)
                .is_err()
            {
                continue;
            }
            for (p, c) in power.iter_mut().zip(&spec) {
                *p = c.norm_sqr();
            }
            for m in 0..MELS {
                let row = &self.bank[m * bins..(m + 1) * bins];
                let e: f32 = row.iter().zip(&power).map(|(a, b)| a * b).sum();
                out[m * frames + f] = (e + 2f32.powi(-24)).ln();
            }
        }
        // Normalize each band over time: mean 0, standard deviation 1 (N - 1).
        if frames > 1 {
            for m in 0..MELS {
                let row = &mut out[m * frames..(m + 1) * frames];
                let mean = row.iter().sum::<f32>() / frames as f32;
                let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>()
                    / (frames as f32 - 1.0);
                let sd = var.sqrt() + 1e-5;
                for v in row.iter_mut() {
                    *v = (*v - mean) / sd;
                }
            }
        }
        (out, frames)
    }
}

fn mel_bank() -> Vec<f32> {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    const MIN_LOG_MEL: f64 = MIN_LOG_HZ / F_SP;
    const LOG_STEP: f64 = 0.068_751_777_420_949_12;
    let hz_to_mel = |hz: f64| {
        if hz < MIN_LOG_HZ {
            hz / F_SP
        } else {
            MIN_LOG_MEL + (hz / MIN_LOG_HZ).ln() / LOG_STEP
        }
    };
    let mel_to_hz = |mel: f64| {
        if mel < MIN_LOG_MEL {
            mel * F_SP
        } else {
            MIN_LOG_HZ * ((mel - MIN_LOG_MEL) * LOG_STEP).exp()
        }
    };
    let bins = N_FFT / 2 + 1;
    let top = hz_to_mel(RATE as f64 / 2.0);
    let pts: Vec<f64> = (0..MELS + 2)
        .map(|i| mel_to_hz(top * i as f64 / (MELS + 1) as f64))
        .collect();
    let mut bank = vec![0f32; MELS * bins];
    for m in 0..MELS {
        let (lo, mid, hi) = (pts[m], pts[m + 1], pts[m + 2]);
        let norm = 2.0 / (hi - lo);
        for k in 0..bins {
            let f = k as f64 * RATE as f64 / N_FFT as f64;
            let w = ((f - lo) / (mid - lo)).min((hi - f) / (hi - mid)).max(0.0);
            bank[m * bins + k] = (w * norm) as f32;
        }
    }
    bank
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_text() {
        let v =
            parse_tokens("<unk> 0\n\u{2581}hel 1\nlo 2\n\u{2581}world 3\n. 4\n<blk> 5\n").unwrap();
        assert_eq!(v.len(), 6);
        assert_eq!(detokenize(&v, &[1, 2, 3, 4, 0]), "hello world.");
        assert!(parse_tokens("a 0\nb 2\n").is_err());
        assert!(parse_tokens("a 0\nb 1\n").is_err());
    }

    #[test]
    fn features_have_the_right_shape_and_are_normalized() {
        let m = Mel::new();
        let tone: Vec<f32> = (0..RATE)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / RATE as f32).sin() * 0.3)
            .collect();
        let (f, frames) = m.features(&tone);
        assert_eq!(frames, 100);
        assert_eq!(f.len(), MELS * frames);
        let row = &f[40 * frames..41 * frames];
        let mean = row.iter().sum::<f32>() / frames as f32;
        assert!(mean.abs() < 1e-3, "{mean}");
    }

    #[test]
    fn mel_bank_matches_librosa_shape() {
        let b = mel_bank();
        let bins = N_FFT / 2 + 1;
        // Every band has some weight, and the bands step up in frequency.
        let peak = |m: usize| {
            (0..bins)
                .max_by(|x, y| b[m * bins + x].total_cmp(&b[m * bins + y]))
                .unwrap()
        };
        assert!((0..MELS).all(|m| b[m * bins..(m + 1) * bins].iter().any(|v| *v > 0.0)));
        assert!(peak(10) < peak(60) && peak(60) < peak(120));
    }
}
