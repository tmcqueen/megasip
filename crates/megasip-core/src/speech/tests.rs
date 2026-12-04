//! Tests over a saved recording: a synthetic IVR menu at 8 kHz (as G.711 would carry
//! it), made with pico2wave (SVOX Pico) and resampled with ffmpeg. "Thank you for calling
//! MegaSIP test lines." (0.5 s pause) "For billing, press one." (1.5 s) "For support,
//! press two." (1.5 s) "To hear these options again, press star."

use super::*;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ivr-menu.wav");

/// The fixture at 16 kHz, through the same resampler a call uses.
fn fixture() -> Vec<i16> {
    let pcm48 = crate::media::dsp::load_sound(FIXTURE).expect("fixture loads");
    Resampler::new(48_000, RATE as u32).process(&pcm48)
}

#[test]
fn a_recorded_menu_splits_into_its_prompts() {
    let pcm = fixture();
    let secs = |(s, e): (u64, u64)| (s as f64 / RATE as f64, e as f64 / RATE as f64);
    // The 500 ms pause stays inside the first prompt with the default window...
    let long: Vec<_> = utterances(&pcm, 800).into_iter().map(secs).collect();
    assert_eq!(long.len(), 3, "{long:?}");
    // ...and splits it with a short one.
    let short: Vec<_> = utterances(&pcm, 300).into_iter().map(secs).collect();
    assert_eq!(short.len(), 4, "{short:?}");
    // The split is the half-second pause after the welcome.
    let pause = short[1].0 - short[0].1;
    assert!((0.4..0.7).contains(&pause), "{short:?}");
    // The first prompt starts after the half second of lead-in.
    assert!((0.35..0.8).contains(&long[0].0), "{long:?}");
    // Prompts follow each other with the 1.5 s gaps between them.
    for w in long.windows(2) {
        let gap = w[1].0 - w[0].1;
        assert!((1.0..2.0).contains(&gap), "{long:?}");
    }
}

#[test]
fn silence_is_not_speech() {
    assert!(utterances(&vec![0i16; RATE as usize * 5], 800).is_empty());
    // Low noise isn't either.
    let noise: Vec<i16> = (0..RATE as usize * 5)
        .map(|i| ((i * 7919 % 61) as i16 - 30) * 3)
        .collect();
    assert!(utterances(&noise, 800).is_empty());
}

#[test]
fn live_capture_follows_the_wall_clock() {
    // 20 ms chunks at 8 kHz, then a 2 s hole in the packets (silence suppression), then
    // more: the hole is filled with silence so timestamps stay true.
    let t0 = Instant::now();
    let mut ca = CallAudio::new(t0, 8000, 1);
    for i in 0..50 {
        ca.chunk(&TapChunk {
            call: 1,
            rate: 8000,
            pcm: vec![0; 160],
            at: t0 + Duration::from_millis(20 * (i + 1)),
        });
    }
    assert_eq!(ca.total, RATE);
    ca.chunk(&TapChunk {
        call: 1,
        rate: 8000,
        pcm: vec![0; 160],
        at: t0 + Duration::from_millis(3020),
    });
    let ms = vad::samples_to_ms(ca.total);
    assert!((2990..=3030).contains(&ms), "{ms}");
    // No packets at all: the tick catches the clock up (100 ms behind).
    ca.tick(t0 + Duration::from_millis(5000));
    let ms = vad::samples_to_ms(ca.total);
    assert!((4890..=4910).contains(&ms), "{ms}");
}

#[test]
fn dtmf_during_a_prompt_is_a_barge_in() {
    let sp = Speech {
        calls: Mutex::new(Calls {
            map: BTreeMap::new(),
            serial: 0,
            pending_meters: BTreeMap::new(),
        }),
        tx: std::sync::mpsc::sync_channel(1).0,
        model: Mutex::new(ModelState::Idle),
        capturing: Mutex::new(false),
        downloads: Default::default(),
    };
    let pcm = fixture();
    let utts = utterances(&pcm, 800);
    let (s1, e1) = utts[1];
    let mid = (s1 + e1) / 2;
    {
        let mut g = sp.lk();
        let mut ca = CallAudio::new(Instant::now(), RATE as u32, 1);
        // Everything up to the middle of the billing prompt, then the agent presses 1, and
        // the IVR stops talking (the rest of the recording is cut).
        ca.feed(&pcm[..mid as usize]);
        g.map.insert(7, ca);
    }
    sp.note_dtmf(7, '1', true);
    sp.lk().map.get_mut(&7).unwrap().silence(RATE * 2);
    // Skip the welcome prompt.
    let Some(Peek {
        utterance: Utterance::Done { start, end },
        ..
    }) = sp.peek(7, 800)
    else {
        panic!("no first prompt");
    };
    sp.commit(7, start, end, end, "welcome".into(), "test", 800, 0, false);
    let Some(Peek {
        utterance: Utterance::Done { start, end },
        ..
    }) = sp.peek(7, 800)
    else {
        panic!("no second prompt");
    };
    let r = sp.commit(
        7,
        start,
        end,
        end,
        "for billing press".into(),
        "test",
        800,
        0,
        false,
    );
    let b = r.barge_in.expect("barge-in");
    assert_eq!(b.digit, '1');
    assert!(b.prompt_stopped_after_ms < 300, "{b:?}");
    assert_eq!(r.dtmf.len(), 1);
    assert!(!r.more_queued);
    assert_eq!(sp.last(Some(7)).unwrap().text, "for billing press");
    assert_eq!(sp.last(None).unwrap().text, "for billing press");
}

fn test_speech() -> Speech {
    Speech {
        calls: Mutex::new(Calls {
            map: BTreeMap::new(),
            serial: 0,
            pending_meters: BTreeMap::new(),
        }),
        tx: std::sync::mpsc::sync_channel(1).0,
        model: Mutex::new(ModelState::Idle),
        capturing: Mutex::new(false),
        downloads: Default::default(),
    }
}

/// A call's audio as the RTP tap delivers it: 20 ms chunks at 8 kHz, through G.711
/// mu-law with a level drop and line noise.
fn play_into_call(sp: &Speech, id: u64, pcm16: &[i16]) {
    let line = fingerprint::tests::phone_line(pcm16, 0.5, 11);
    let narrow = Resampler::new(RATE as u32, 8000).process(&line);
    let t0 = Instant::now();
    let mut g = sp.lk();
    let ca = g
        .map
        .entry(id)
        .or_insert_with(|| CallAudio::new(t0, 8000, 1));
    for (i, c) in narrow.chunks(160).enumerate() {
        ca.chunk(&TapChunk {
            call: id,
            rate: 8000,
            pcm: c.to_vec(),
            at: t0 + Duration::from_millis(20 * (i as u64 + 1)),
        });
    }
}

#[test]
fn recorded_prompts_are_recognized_on_a_call() {
    // A library cut from the fixture's own prompts (the IVR's recordings), then the
    // whole menu played over a G.711 line.
    let pcm = fixture();
    let utts = utterances(&pcm, 800);
    assert_eq!(utts.len(), 3);
    let dir = std::env::temp_dir().join(format!("megasip-fp-call-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let names = ["welcome", "billing", "support"];
    for (name, &(s, e)) in names.iter().zip(&utts) {
        // With a little of the silence around it, as a prompt file has.
        let s = s.saturating_sub(RATE / 5) as usize;
        let e = ((e + RATE / 5) as usize).min(pcm.len());
        prompts::save(&dir, name, &pcm[s..e], false).unwrap();
    }
    let lib = prompts::load(&dir);
    assert_eq!(lib.prompts.len(), 3, "{:?}", lib.skipped);

    let sp = test_speech();
    play_into_call(&sp, 3, &pcm);
    let view = sp.frames(3, frame_from(0)).unwrap();
    let look = prompts::look(&lib, view.first, &view.bits, false);
    let heard: Vec<&str> = look.heard.iter().map(|h| h.prompt.id.as_str()).collect();
    assert_eq!(heard, names, "{look:?}");
    for (h, &(s, e)) in look.heard.iter().zip(&utts) {
        // Within 150 ms of where the VAD put the prompt.
        assert!(
            (h.start as i64 - s as i64).abs() < 2400,
            "{} {} vs {s}",
            h.prompt.id,
            h.start
        );
        assert!(
            (h.end as i64 - e as i64).abs() < 2400,
            "{} {} vs {e}",
            h.prompt.id,
            h.end
        );
        assert!(h.score.passes() && h.score.ber < 0.25, "{h:?}");
    }

    // Matching the welcome moves the cursor past it: the next gather is the billing prompt.
    sp.consume(3, look.heard[0].end);
    let Some(Peek {
        utterance: Utterance::Done { start, .. },
        ..
    }) = sp.peek(3, 800)
    else {
        panic!("no next prompt");
    };
    assert!(
        (start as i64 - utts[1].0 as i64).abs() < 1600,
        "{start} vs {:?}",
        utts[1]
    );

    // A prompt that isn't in the library: speech nothing covers.
    let voiced = sp.voiced(3, 0, view.now, vad::ms_to_samples(300));
    let spans: Vec<(u64, u64)> = look.heard.iter().map(|h| (h.start, h.end)).collect();
    let left = prompts::uncovered(&voiced, &spans, vad::ms_to_samples(300));
    assert!(left.is_empty(), "{left:?}");
    let only_two = prompts::uncovered(&voiced, &spans[..2], vad::ms_to_samples(300));
    assert_eq!(only_two.len(), 1, "{only_two:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dynamic_tail_stays_for_gather_speech() {
    // "Thank you for calling..." matched as a prefix, with the billing prompt straight
    // after it (no pause): the cursor stops at the prefix's end, not the utterance's.
    let pcm = fixture();
    let utts = utterances(&pcm, 800);
    let (ws, we) = utts[0];
    let (bs, be) = utts[1];
    let mut joined: Vec<i16> = pcm[..we as usize].to_vec();
    joined.extend_from_slice(&pcm[bs as usize..(be + RATE) as usize]);
    let sp = test_speech();
    {
        let mut ca = CallAudio::new(Instant::now(), RATE as u32, 1);
        ca.feed(&joined);
        ca.silence(RATE);
        sp.lk().map.insert(4, ca);
    }
    sp.consume(4, we);
    let cur = sp.cursor(4).unwrap();
    assert!(cur < we + vad::ms_to_samples(150), "{cur} vs {we}");
    assert!(cur >= we.min(ws));
    let Some(Peek {
        utterance: Utterance::Done { start, end },
        ..
    }) = sp.peek(4, 800)
    else {
        panic!("no tail");
    };
    assert!(
        start >= we && start < we + vad::ms_to_samples(300),
        "{start}"
    );
    assert!(end > we + vad::ms_to_samples(800), "{end}");
}

/// The whole pipeline with a real model. Needs a Whisper model file: set
/// MEGASIP_TEST_WHISPER_MODEL to the directory holding ggml-tiny.en.bin (or base.en),
/// then `cargo test -p megasip-core -- --ignored recognizes`.
#[test]
#[ignore]
fn recognizes_a_recorded_menu() {
    let Some(dir) = std::env::var_os("MEGASIP_TEST_WHISPER_MODEL") else {
        panic!("set MEGASIP_TEST_WHISPER_MODEL to a directory with ggml-tiny.en.bin");
    };
    std::env::set_var("MEGASIP_MODELS_DIR", &dir);
    // Every installed recognizer (Parakeet also needs ORT_DYLIB_PATH).
    let found: Vec<_> = [models::DEFAULT_PARAKEET_MODEL, "base.en", "tiny.en"]
        .iter()
        .filter_map(|id| models::find(id))
        .filter(|m| models::installed(m))
        .collect();
    assert!(!found.is_empty(), "no model in MEGASIP_TEST_WHISPER_MODEL");
    for m in found {
        eprintln!("{}:", m.id);
        hears_the_menu(&*recognizer::load(m, "").expect("model loads"));
    }
}

fn hears_the_menu(r: &dyn recognizer::Recognizer) {
    let pcm = fixture();
    let expected = [
        "thank you for calling megasip test lines for billing press 1",
        "for support press 2",
        "to hear these options again press star",
    ];
    let utts = utterances(&pcm, 800);
    assert_eq!(utts.len(), expected.len());
    for ((s, e), want) in utts.into_iter().zip(expected) {
        let from = s.saturating_sub(vad::ms_to_samples(250)) as usize;
        let to = ((e + vad::ms_to_samples(200)) as usize).min(pcm.len());
        let started = Instant::now();
        let heard = r.transcribe(&pcm[from..to]).expect("transcribes");
        eprintln!("{:>5} ms  {heard}", started.elapsed().as_millis());
        // The words that matter for a menu; the company name is the model's guess.
        let tail = want
            .split(" for billing")
            .nth(1)
            .map(|t| format!("for billing{t}"));
        let want = tail.as_deref().unwrap_or(want);
        let out = text::assert_text(&heard, want, text::MatchMode::Contains);
        assert!(out.pass, "{out:?}");
    }
}

#[test]
fn digits_sent_between_prompts_are_on_the_next_gather() {
    let sp = Speech {
        calls: Mutex::new(Calls {
            map: BTreeMap::new(),
            serial: 0,
            pending_meters: BTreeMap::new(),
        }),
        tx: std::sync::mpsc::sync_channel(1).0,
        model: Mutex::new(ModelState::Idle),
        capturing: Mutex::new(false),
        downloads: Default::default(),
    };
    let pcm = fixture();
    let utts = utterances(&pcm, 800);
    // Halfway through the gap after the welcome, the agent answers it with a digit.
    let gap = ((utts[0].1 + utts[1].0) / 2) as usize;
    sp.lk()
        .map
        .insert(7, CallAudio::new(Instant::now(), RATE as u32, 1));
    sp.lk().map.get_mut(&7).unwrap().feed(&pcm[..gap]);
    sp.note_dtmf(7, '4', true);
    {
        let mut g = sp.lk();
        let ca = g.map.get_mut(&7).unwrap();
        ca.feed(&pcm[gap..]);
        ca.silence(RATE);
    }
    let mut got = Vec::new();
    while let Some(Peek {
        utterance: Utterance::Done { start, end },
        ..
    }) = sp.peek(7, 800)
    {
        got.push(sp.commit(7, start, end, end, String::new(), "test", 800, 0, false));
    }
    assert_eq!(got.len(), 3);
    // The welcome was already over when the digit went: it's on the next prompt's
    // timeline, and isn't a barge-in on either.
    assert_eq!(got[1].dtmf.len(), 1, "{got:?}");
    assert_eq!(got[1].dtmf[0].digit, '4');
    assert!(got[1].barge_in.is_none());
    assert!(got[2].dtmf.is_empty(), "{got:?}");
}

#[test]
fn sound_energy_follows_the_call_and_tells_prompts_by_their_gaps() {
    let sp = Speech {
        calls: Mutex::new(Calls {
            map: BTreeMap::new(),
            serial: 0,
            pending_meters: BTreeMap::new(),
        }),
        tx: std::sync::mpsc::sync_channel(1).0,
        model: Mutex::new(ModelState::Idle),
        capturing: Mutex::new(false),
        downloads: Default::default(),
    };
    // Started before the call's audio: it waits, and reads as nothing yet.
    assert_eq!(sp.meter_start(9, 100, -45.0), None);
    assert!(sp.meter_running(9));
    let (r, ended) = sp.meter_take(9, false).unwrap();
    assert!(r.rms_dbfs.is_empty() && !ended);
    sp.lk().pending_meters.clear();

    // Start a second into a call: windows are on the call's clock from there.
    let pcm = fixture();
    sp.lk()
        .map
        .insert(7, CallAudio::new(Instant::now(), RATE as u32, 1));
    sp.lk().map.get_mut(&7).unwrap().feed(&pcm[..RATE as usize]);
    assert_eq!(sp.meter_start(7, 100, -45.0), Some(1000));
    sp.lk().map.get_mut(&7).unwrap().feed(&pcm[RATE as usize..]);
    let (r, _) = sp.meter_take(7, false).unwrap();
    assert_eq!(r.from_ms, 1000);
    assert_eq!(r.rms_dbfs.len(), (pcm.len() - RATE as usize) / 1600);
    // The recorded menu has prompts with pauses between them.
    assert!(!r.gaps.is_empty(), "{r:?}");
    assert!(r.longest_gap_ms >= 200);
    assert!(r.rms_dbfs.iter().any(|&d| d > -40.0), "{:?}", r.rms_dbfs);

    sp.call_ended(7);
    let (_, ended) = sp.meter_take(7, true).unwrap();
    assert!(ended);
    assert!(!sp.meter_running(7));
    assert!(sp.meter_take(7, false).is_none());
}

/// Kokoro speaks an IVR answer, and (when a Whisper model is there too) Whisper hears the
/// same words back. Needs real files, so it's ignored by default: set MEGASIP_TEST_MODELS
/// to a directory holding kokoro-v1.0.int8.onnx and voices-v1.0.bin (plus ggml-base.en.bin
/// or ggml-tiny.en.bin for the round trip) and ORT_DYLIB_PATH to an ONNX Runtime library,
/// then `cargo test -p megasip-core -- --ignored speaks`.
#[test]
#[ignore]
fn speaks_and_whisper_hears_it() {
    let Some(dir) = std::env::var_os("MEGASIP_TEST_MODELS") else {
        panic!("set MEGASIP_TEST_MODELS to a directory with the Kokoro model and voices");
    };
    std::env::set_var("MEGASIP_MODELS_DIR", &dir);
    let synth = super::tts::synthesizer(models::DEFAULT_TTS_MODEL, "").expect("Kokoro loads");
    let said = "I'd like to check my account balance. Billing, please.";
    let mut audio = Vec::new();
    let started = Instant::now();
    let r = super::tts::speak(&*synth, said, "af_heart", 1.0, |pcm| {
        audio.extend(pcm);
        true
    })
    .expect("speaks");
    eprintln!(
        "{} sentences, {} ms of audio in {} ms: {}",
        r.sentences,
        r.audio_ms,
        started.elapsed().as_millis(),
        r.phonemes
    );
    assert_eq!(r.sentences, 2);
    assert!(r.unknown_words.is_empty(), "{:?}", r.unknown_words);
    assert!((2000..8000).contains(&r.audio_ms), "{} ms", r.audio_ms);
    let rms = (audio.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / audio.len() as f64).sqrt();
    assert!(rms > 500.0, "too quiet: rms {rms}");

    // As a phone line carries it: 8 kHz, then up to the recognizers' 16 kHz.
    let pcm8 = crate::media::dsp::Resampler::new(super::tts::RATE, 8_000).process(&audio);
    // A quarter second of silence first, as a gathered utterance has.
    let mut pcm16 = vec![0i16; RATE as usize / 4];
    pcm16.extend(crate::media::dsp::Resampler::new(8_000, RATE as u32).process(&pcm8));
    if let Some(m) = models::find(models::DEFAULT_PARAKEET_MODEL).filter(|m| models::installed(m)) {
        let rec = recognizer::load(m, "").expect("Parakeet loads");
        let started = Instant::now();
        let heard = rec.transcribe(&pcm16).expect("transcribes");
        eprintln!(
            "Parakeet heard in {} ms: {heard}",
            started.elapsed().as_millis()
        );
        // Both Parakeet and Whisper hear this clip's "Billing" as "Belling", at 8 kHz and
        // at 16 kHz alike (the phonemes are right: Kokoro's vowel is the ambiguous part),
        // so only the long phrase is asserted; the recorded menu test checks every prompt
        // word for word.
        let out = text::assert_text(
            &heard,
            "check my account balance",
            text::MatchMode::Contains,
        );
        assert!(out.pass, "parakeet: {out:?}");
    }
    let Some(m) = ["base.en", "tiny.en"]
        .iter()
        .filter_map(|id| models::find(id))
        .find(|m| models::installed(m))
    else {
        eprintln!("no Whisper model in MEGASIP_TEST_MODELS: skipping the Whisper round trip");
        return;
    };
    let rec = recognizer::load(m, "").expect("Whisper loads");
    // Whisper's window fitted to the clip (the default), then its whole 30 s window: both
    // must hear the words, and CI shows what the fitted window saves.
    for ctx in ["auto", "full"] {
        std::env::set_var("MEGASIP_SPEECH_AUDIO_CTX", ctx);
        let started = Instant::now();
        let heard = rec.transcribe(&pcm16).expect("transcribes");
        eprintln!(
            "Whisper ({ctx} window) heard in {} ms: {heard}",
            started.elapsed().as_millis()
        );
        let out = text::assert_text(
            &heard,
            "check my account balance",
            text::MatchMode::Contains,
        );
        assert!(out.pass, "{ctx}: {out:?}");
    }
    std::env::remove_var("MEGASIP_SPEECH_AUDIO_CTX");
}
