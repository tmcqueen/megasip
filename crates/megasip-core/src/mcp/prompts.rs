//! MCP tools for recorded-prompt fingerprints: wait_for_prompt, identify_prompt,
//! list_prompts and save_prompt. The matching itself is in `speech::fingerprint` and
//! `speech::prompts`; this is the call plumbing around it.

use super::{one_line, pretty, round1, Phone, ToolResult};
use crate::speech::{self, fingerprint, prompts, vad};
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WaitPromptArgs {
    /// The prompt ids to wait for, from the prompt library (list_prompts shows them).
    /// Wildcards: an asterisk for any run of characters ("holiday-*"), a question mark for
    /// one. Default: any prompt in the library. List every prompt you want to react to,
    /// error prompts included: other library prompts that play first are passed over and
    /// listed in passedOver.
    pub prompts: Option<Vec<String>>,
    /// The call to listen to (default: the only call in progress).
    pub call_id: Option<u64>,
    /// Give up after this many seconds (default 15, 0.5 to 300).
    pub timeout_s: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct IdentifyArgs {
    /// The call (default: the call gathered from most recently, or with start_ms the only
    /// or latest call).
    pub call_id: Option<u64>,
    /// Look at this stretch of the call instead of the last gather_speech utterance:
    /// ms on gather_speech's clock (end_ms defaults to now). Needs no speech model.
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    /// The prompt ids you expect, in the order they play (wildcards as in wait_for_prompt).
    /// Returns pass: MegaSIP decides, not you.
    pub expected: Option<Vec<String>>,
    /// With expected: exact (default; these prompts and nothing else, no unknown speech),
    /// starts_with (these first, anything may follow: a recorded start with a spoken
    /// amount after it), or contains (these, one after another, somewhere).
    #[serde(rename = "match")]
    pub match_mode: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListPromptsArgs {
    /// Only ids matching this (wildcards as in wait_for_prompt).
    pub filter: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SavePromptArgs {
    /// The new prompt's id: letters, digits, '-', '_' and '.', with '/' between folders
    /// ("acme/main-menu"). Saved as <id>.wav in the prompt library.
    pub id: String,
    /// Save this sound file (.wav, .ogg or .mp3 on the computer running MegaSIP) instead
    /// of audio from a call.
    pub file: Option<String>,
    /// The call to take audio from (default: the call gathered from most recently).
    pub call_id: Option<u64>,
    /// A stretch of the call, ms on gather_speech's clock. Default: the last gather_speech
    /// utterance.
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    /// Overwrite a prompt with this id that MegaSIP saved before (default false).
    pub replace: Option<bool>,
}

fn ms(samples: u64) -> u64 {
    vad::samples_to_ms(samples)
}

fn heard_json(h: &prompts::Heard) -> Value {
    let mut v = json!({
        "prompt": h.prompt.id,
        "startMs": ms(h.start),
        "endMs": ms(h.end),
        "similarity": h.score.similarity(),
    });
    if let Some((id, s)) = &h.runner_up {
        v["runnerUp"] = json!({ "prompt": id, "similarity": s.similarity() });
    }
    v
}

fn spans_json(spans: &[(u64, u64)]) -> Value {
    Value::Array(
        spans
            .iter()
            .take(20)
            .map(|&(s, e)| json!({ "startMs": ms(s), "endMs": ms(e) }))
            .collect(),
    )
}

fn empty_library(lib: &prompts::Library) -> String {
    let mut m = format!(
        "The prompt library ({}) has no prompts{}. Put the IVR's prompt recordings (WAV, Ogg or MP3) there, choose its folder in Preferences > Agents > Speech Recognition (setting promptLibrary), or save prompts from a call with save_prompt.",
        lib.dir.display(),
        if lib.missing { ": the folder doesn't exist" } else { "" }
    );
    if !lib.skipped.is_empty() {
        m.push_str(&format!(
            " {} file(s) were skipped; list_prompts says why.",
            lib.skipped.len()
        ));
    }
    m
}

/// Unknown speech shorter than this isn't reported (a breath, a click, a prompt's tail).
const MIN_UNKNOWN_MS: u64 = 300;

impl Phone {
    async fn library(&self) -> Result<prompts::Library, String> {
        let dir = self
            .with(|c| prompts::dir_for(&c.ctl.settings().prompt_library))
            .await?;
        tokio::task::spawn_blocking(move || prompts::load(&dir))
            .await
            .map_err(|e| e.to_string())
    }

    pub(super) async fn do_wait_for_prompt(&self, a: WaitPromptArgs) -> ToolResult {
        let timeout = Duration::from_secs_f64(a.timeout_s.unwrap_or(15.0).clamp(0.5, 300.0));
        let call = a.call_id;
        let id = self
            .with(move |c| {
                let id = c.live_call(call)?;
                // Normally on already (the agent joined); this covers a late start.
                if !speech::speech().capturing() {
                    if let Some(h) = c.ctl.hub() {
                        speech::speech().attach(h);
                    }
                }
                Ok::<_, String>(id)
            })
            .await??;
        let lib = self.library().await?;
        if lib.prompts.is_empty() {
            return Err(empty_library(&lib));
        }
        let patterns = a.prompts.unwrap_or_default();
        let want: BTreeSet<String> = lib
            .select(&patterns)?
            .into_iter()
            .map(|i| lib.prompts[i].id.clone())
            .collect();
        let lib = Arc::new(lib);
        let sp = speech::speech();
        let started = Instant::now();
        let mut scan: Option<u64> = None;
        let mut began: Option<u64> = None;
        let mut passed: Vec<prompts::Heard> = Vec::new();
        let mut live = true;
        let mut live_checked = Instant::now();
        let (found, now, ended) = loop {
            let mut now = 0;
            let mut ended = !live;
            if let Some(cur) = sp.cursor(id) {
                began.get_or_insert(cur);
                let from = *scan.get_or_insert(speech::frame_from(cur));
                if let Some(view) = sp.frames(id, from) {
                    now = view.now;
                    ended |= view.ended;
                    let complete = ended;
                    let l = lib.clone();
                    let look = tokio::task::spawn_blocking(move || {
                        prompts::look(&l, view.first, &view.bits, complete)
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                    let mut found = None;
                    for h in look.heard {
                        if want.contains(&h.prompt.id) {
                            found = Some(h);
                            break;
                        }
                        passed.push(h);
                    }
                    if found.is_some() {
                        break (found, now, ended);
                    }
                    // Next time, only what may still hold a new prompt.
                    let after_passed = passed
                        .last()
                        .map_or(0, |h| h.frame + (h.end - h.start) / fingerprint::HOP as u64);
                    scan = Some(look.settled_to.max(after_passed).max(from));
                }
            }
            if ended || started.elapsed() >= timeout {
                break (None, now, ended);
            }
            if live_checked.elapsed() > Duration::from_millis(500) {
                live_checked = Instant::now();
                live = self
                    .with(move |c| c.st.calls.get(&id).is_some_and(|r| r.live))
                    .await?;
                if !live {
                    // Let the last audio through the capture worker, then a final look.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    continue;
                }
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        };
        let began = began.unwrap_or(0);
        // Speech between where this wait began and the prompt (or now) that no library
        // prompt covers: something the library doesn't know played.
        let until = found.as_ref().map_or(now, |h| h.start);
        let covered: Vec<(u64, u64)> = passed.iter().map(|h| (h.start, h.end)).collect();
        let voiced = sp.voiced(id, began, until, vad::ms_to_samples(300));
        let unknown = prompts::uncovered(&voiced, &covered, vad::ms_to_samples(MIN_UNKNOWN_MS));
        let passed_json: Vec<Value> = passed.iter().map(heard_json).collect();
        let v = match &found {
            Some(h) => {
                sp.consume(id, h.end);
                let mut v = json!({
                    "callId": id,
                    "matched": true,
                });
                if let Value::Object(m) = heard_json(h) {
                    for (k, x) in m {
                        v[k] = x;
                    }
                }
                v["passedOver"] = Value::Array(passed_json);
                v["unknownSpeech"] = spans_json(&unknown);
                v["waitedS"] = json!(round1(started.elapsed().as_secs_f64()));
                // How long after the prompt ended this answer came.
                v["latencyMs"] = json!(ms(now.saturating_sub(h.end)));
                v
            }
            None => {
                if let Some(h) = passed.last() {
                    sp.consume(id, h.end);
                }
                json!({
                    "callId": id,
                    "matched": false,
                    "timedOut": !ended,
                    "callEnded": ended,
                    "passedOver": passed_json,
                    "unknownSpeech": spans_json(&unknown),
                    "waitedS": round1(started.elapsed().as_secs_f64()),
                })
            }
        };
        let line = match &found {
            Some(h) => format!("Heard prompt {}", h.prompt.id),
            None if ended => "The call ended before the prompt played".to_string(),
            None => format!(
                "Prompt not heard within {} s",
                round1(timeout.as_secs_f64())
            ),
        };
        let kind = if found.is_some() { "system" } else { "error" };
        let _ = self.with(move |c| c.st.agent_log(kind, line)).await;
        Ok(pretty(&v))
    }

    pub(super) async fn do_identify_prompt(&self, a: IdentifyArgs) -> ToolResult {
        let mode = a
            .match_mode
            .as_deref()
            .unwrap_or("exact")
            .trim()
            .to_ascii_lowercase();
        if !matches!(mode.as_str(), "exact" | "starts_with" | "contains") {
            return Err(format!(
                "Unknown match \"{mode}\": use exact, starts_with or contains"
            ));
        }
        let sp = speech::speech();
        let (id, start, end) = match a.start_ms {
            Some(s) => {
                let call = a.call_id;
                let id = self.with(move |c| c.any_call(call)).await??;
                let now = sp.frames(id, u64::MAX).map(|v| v.now).ok_or_else(|| {
                    format!(
                        "No audio captured on call {id}: MegaSIP listens while an agent is joined"
                    )
                })?;
                let s = vad::ms_to_samples(s);
                let e = a.end_ms.map_or(now, vad::ms_to_samples).min(now);
                if e <= s {
                    return Err(format!(
                        "Nothing to look at: end_ms must be after start_ms (the call has {} ms of audio)",
                        ms(now)
                    ));
                }
                (id, s, e)
            }
            None => {
                let last = sp.last(a.call_id).ok_or_else(|| match a.call_id {
                    Some(id) => format!(
                        "Nothing gathered on call {id} yet: call gather_speech first, or give start_ms"
                    ),
                    None => "Nothing gathered yet: call gather_speech first, or give start_ms"
                        .to_string(),
                })?;
                if !last.heard {
                    return Err(
                        "The last gather_speech heard nothing: there's no prompt to identify"
                            .into(),
                    );
                }
                (
                    last.call_id,
                    vad::ms_to_samples(last.start_ms),
                    vad::ms_to_samples(last.end_ms),
                )
            }
        };
        let lib = self.library().await?;
        if lib.prompts.is_empty() {
            return Err(empty_library(&lib));
        }
        let expected = a.expected.unwrap_or_default();
        if !expected.is_empty() {
            // A typo is an error, not a failed assert.
            lib.select(&expected)?;
        }
        // The utterance with a margin, as a finished recording.
        let lead = vad::ms_to_samples(300);
        let view = sp
            .frames(id, speech::frame_from(start.saturating_sub(lead)))
            .ok_or_else(|| format!("Call {id}'s audio is no longer kept"))?;
        let last_frame = (end + lead) / fingerprint::HOP as u64;
        let keep = last_frame.saturating_sub(view.first) as usize;
        let bits: Vec<u32> = view.bits.into_iter().take(keep).collect();
        let first = view.first;
        let lib = Arc::new(lib);
        let l = lib.clone();
        let look = tokio::task::spawn_blocking(move || prompts::look(&l, first, &bits, true))
            .await
            .map_err(|e| e.to_string())?;
        let heard: Vec<&prompts::Heard> = look
            .heard
            .iter()
            .filter(|h| h.end > start && h.start < end)
            .collect();
        let covered: Vec<(u64, u64)> = heard.iter().map(|h| (h.start, h.end)).collect();
        let voiced = sp.voiced(id, start, end, vad::ms_to_samples(300));
        let unknown = prompts::uncovered(&voiced, &covered, vad::ms_to_samples(MIN_UNKNOWN_MS));
        let ids: Vec<&str> = heard.iter().map(|h| h.prompt.id.as_str()).collect();
        let mut v = json!({
            "callId": id,
            "startMs": ms(start),
            "endMs": ms(end),
            "prompts": heard.iter().map(|h| heard_json(h)).collect::<Vec<_>>(),
            "unknownSpeech": spans_json(&unknown),
        });
        if !expected.is_empty() {
            let pass = sequence_passes(&ids, &expected, &mode, !unknown.is_empty());
            v["pass"] = json!(pass);
            v["expected"] = json!(expected);
            v["match"] = json!(mode);
            let line = format!(
                "Prompt check {}: expected {}, heard {}",
                if pass { "passed" } else { "FAILED" },
                one_line(&expected.join(", "), 80),
                if ids.is_empty() {
                    "no known prompt".to_string()
                } else {
                    one_line(&ids.join(", "), 80)
                }
            );
            let kind = if pass { "system" } else { "error" };
            let _ = self.with(move |c| c.st.agent_log(kind, line)).await;
        }
        Ok(pretty(&v))
    }

    pub(super) async fn do_list_prompts(&self, a: ListPromptsArgs) -> ToolResult {
        let lib = self.library().await?;
        let filter = a.filter.as_deref().map(str::trim).filter(|f| !f.is_empty());
        let shown: Vec<Value> = lib
            .prompts
            .iter()
            .filter(|p| filter.is_none_or(|f| prompts::glob(f, &p.id)))
            .take(1000)
            .map(|p| {
                json!({
                    "id": p.id,
                    "durationMs": p.duration_ms,
                    "file": p.path.strip_prefix(&lib.dir).unwrap_or(&p.path).to_string_lossy(),
                })
            })
            .collect();
        let mut v = json!({
            "folder": lib.dir.to_string_lossy(),
            "count": lib.prompts.len(),
            "prompts": shown,
        });
        if lib.missing {
            v["note"] = json!("The folder doesn't exist yet; save_prompt creates it.");
        }
        if !lib.skipped.is_empty() {
            v["skipped"] = json!(lib.skipped);
        }
        Ok(pretty(&v))
    }

    pub(super) async fn do_save_prompt(&self, a: SavePromptArgs) -> ToolResult {
        prompts::check_id(&a.id)?;
        let sp = speech::speech();
        let (pcm, source) = match &a.file {
            Some(f) => {
                let path = std::path::PathBuf::from(f);
                let p2 = path.clone();
                let (pcm, cut) =
                    tokio::task::spawn_blocking(move || prompts::read_16k(&p2, prompts::MAX_SECS))
                        .await
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| {
                            format!("Can't read {f}: WAV (PCM), Ogg Vorbis or MP3 files only")
                        })?;
                if cut {
                    return Err(format!("{f} is longer than {} s", prompts::MAX_SECS));
                }
                (pcm, json!({ "file": f }))
            }
            None => {
                let (id, start, end) = match a.start_ms {
                    Some(s) => {
                        let call = a.call_id;
                        let id = self.with(move |c| c.any_call(call)).await??;
                        let now = sp
                            .frames(id, u64::MAX)
                            .map(|v| v.now)
                            .ok_or_else(|| format!("No audio captured on call {id}"))?;
                        let e = a.end_ms.map_or(now, vad::ms_to_samples).min(now);
                        (id, vad::ms_to_samples(s), e)
                    }
                    None => {
                        let last = sp.last(a.call_id).ok_or(
                            "Nothing gathered yet: gather_speech a prompt first, or give start_ms and end_ms",
                        )?;
                        if !last.heard {
                            return Err("The last gather_speech heard nothing to save".into());
                        }
                        (
                            last.call_id,
                            vad::ms_to_samples(last.start_ms),
                            vad::ms_to_samples(last.end_ms),
                        )
                    }
                };
                if end <= start {
                    return Err("end_ms must be after start_ms".into());
                }
                if end - start > vad::ms_to_samples(prompts::MAX_SECS as u64 * 1000) {
                    return Err(format!("That's longer than {} s", prompts::MAX_SECS));
                }
                let pcm = sp.audio(id, start, end);
                (
                    pcm,
                    json!({ "callId": id, "startMs": ms(start), "endMs": ms(end) }),
                )
            }
        };
        let dir = self
            .with(|c| prompts::dir_for(&c.ctl.settings().prompt_library))
            .await?;
        let replace = a.replace.unwrap_or(false);
        let new_id = a.id.clone();
        let (path, also, duration_ms) = tokio::task::spawn_blocking(move || {
            // Does the library already know this audio (under another id)?
            let before = prompts::load(&dir);
            let bits: Vec<u32> = fingerprint::frames_of(&pcm)
                .iter()
                .map(|f| f.bits)
                .collect();
            let also: Vec<String> = prompts::look(&before, 0, &bits, true)
                .heard
                .into_iter()
                .map(|h| h.prompt.id.clone())
                .filter(|p| *p != new_id)
                .collect();
            let path = prompts::save(&dir, &new_id, &pcm, replace)?;
            Ok::<_, String>((path, also, vad::samples_to_ms(pcm.len() as u64)))
        })
        .await
        .map_err(|e| e.to_string())??;
        let mut v = json!({
            "saved": a.id,
            "file": path.to_string_lossy(),
            "durationMs": duration_ms,
            "from": source,
        });
        if !also.is_empty() {
            v["alsoMatches"] = json!(also);
            v["note"] = json!("This audio already matches the prompts in alsoMatches. Where two prompts match the same audio, the closer one wins; keep one id per recording.");
        }
        let line = format!("Saved prompt {}", a.id);
        let _ = self.with(move |c| c.st.agent_log("system", line)).await;
        Ok(pretty(&v))
    }
}

/// Does the identified sequence `ids` satisfy `expected` under `mode`?
pub fn sequence_passes(ids: &[&str], expected: &[String], mode: &str, unknown: bool) -> bool {
    let fits = |w: &[&str]| {
        w.len() == expected.len()
            && w.iter()
                .zip(expected)
                .all(|(id, pat)| prompts::glob(pat.trim(), id))
    };
    match mode {
        "starts_with" => ids.len() >= expected.len() && fits(&ids[..expected.len()]),
        "contains" => ids.len() >= expected.len() && ids.windows(expected.len()).any(fits),
        _ => !unknown && fits(ids),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_sequences() {
        let e = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let ids = ["welcome", "main-menu"];
        assert!(sequence_passes(
            &ids,
            &e(&["welcome", "main-menu"]),
            "exact",
            false
        ));
        assert!(!sequence_passes(
            &ids,
            &e(&["welcome", "main-menu"]),
            "exact",
            true
        ));
        assert!(!sequence_passes(&ids, &e(&["welcome"]), "exact", false));
        assert!(sequence_passes(&ids, &e(&["welcome"]), "starts_with", true));
        assert!(!sequence_passes(
            &ids,
            &e(&["main-menu"]),
            "starts_with",
            false
        ));
        assert!(sequence_passes(&ids, &e(&["main-*"]), "contains", false));
        assert!(!sequence_passes(&ids, &e(&["goodbye"]), "contains", false));
        assert!(!sequence_passes(&[], &e(&["welcome"]), "exact", false));
    }
}
