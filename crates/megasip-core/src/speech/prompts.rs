//! The prompt library: the recordings an IVR plays, fingerprinted so calls can be
//! checked against them ([`super::fingerprint`]).
//!
//! A library is a folder of sound files (WAV, Ogg or MP3; subfolders too). A prompt's id
//! is its path inside the folder without the extension, with `/` between folders:
//! `orleans/main-menu.wav` is `orleans/main-menu`. Point the setting at an IVR's own
//! prompt folder, or let agents fill the default one with `save_prompt`.
//!
//! Fingerprints are kept in memory and redone only for files that changed, so looking at
//! the folder again (every MCP call does) costs a directory listing.

use super::fingerprint::{self, Score, Template};
use crate::media::dsp::{load_sound_max, Resampler};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

/// Longest prompt read (seconds); longer files are skipped.
pub const MAX_SECS: u32 = 300;
/// Sound files looked at.
const EXTENSIONS: [&str; 4] = ["wav", "ogg", "oga", "mp3"];
/// Folders deep, and files, a library may hold.
const MAX_DEPTH: usize = 8;
const MAX_FILES: usize = 5000;

/// The default library folder (data_local_dir/megasip/prompts).
pub fn default_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("megasip")
        .join("prompts")
}

/// The folder the `promptLibrary` setting names ("" is the default, "~/" is home).
pub fn dir_for(setting: &str) -> PathBuf {
    let s = setting.trim();
    if s.is_empty() {
        return default_dir();
    }
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(h) = dirs::home_dir() {
            return h.join(rest);
        }
    }
    PathBuf::from(s)
}

/// One prompt, fingerprinted.
#[derive(Debug)]
pub struct Prompt {
    pub id: String,
    pub path: PathBuf,
    pub duration_ms: u64,
    pub template: Template,
}

#[derive(Clone, Debug, Serialize)]
pub struct Skipped {
    pub file: String,
    pub reason: String,
}

/// A library folder as it is now.
#[derive(Debug, Default)]
pub struct Library {
    pub dir: PathBuf,
    /// Sorted by id.
    pub prompts: Vec<Arc<Prompt>>,
    pub skipped: Vec<Skipped>,
    /// The folder doesn't exist (yet): an empty library.
    pub missing: bool,
}

type Cached = (SystemTime, u64, Result<Arc<Prompt>, String>);

fn cache() -> &'static Mutex<HashMap<PathBuf, Cached>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, Cached>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// A sound file as 16 kHz mono (the speech capture's rate), and whether it was cut short.
pub fn read_16k(path: &Path, max_secs: u32) -> Option<(Vec<i16>, bool)> {
    let (pcm48, cut) = load_sound_max(path.to_str()?, max_secs)?;
    Some((
        Resampler::new(48_000, fingerprint::RATE).process(&pcm48),
        cut,
    ))
}

fn fingerprint_file(id: &str, path: &Path) -> Result<Arc<Prompt>, String> {
    let (pcm, cut) =
        read_16k(path, MAX_SECS).ok_or("can't read it (WAV PCM, Ogg Vorbis or MP3 only)")?;
    if cut {
        return Err(format!("longer than {MAX_SECS} s"));
    }
    let template = Template::new(&pcm).ok_or(format!(
        "too short or quiet to recognize (it needs at least {} ms of sound)",
        fingerprint::frames_to_ms(fingerprint::MIN_FRAMES as u64)
    ))?;
    Ok(Arc::new(Prompt {
        id: id.to_string(),
        path: path.to_path_buf(),
        duration_ms: pcm.len() as u64 * 1000 / fingerprint::RATE as u64,
        template,
    }))
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH || out.len() >= MAX_FILES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            walk(&p, depth + 1, out);
        } else if p
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| EXTENSIONS.contains(&x.to_ascii_lowercase().as_str()))
        {
            out.push(p);
            if out.len() >= MAX_FILES {
                return;
            }
        }
    }
}

/// A file's prompt id: its path under `dir` without the extension, `/`-separated.
pub fn id_of(dir: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(dir).ok()?.with_extension("");
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

/// Load (or refresh) the library in `dir`.
pub fn load(dir: &Path) -> Library {
    let mut lib = Library {
        dir: dir.to_path_buf(),
        ..Default::default()
    };
    if !dir.is_dir() {
        lib.missing = true;
        return lib;
    }
    let mut files = Vec::new();
    walk(dir, 0, &mut files);
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    for p in files {
        let Some(id) = id_of(dir, &p) else { continue };
        let shown = p
            .strip_prefix(dir)
            .unwrap_or(&p)
            .to_string_lossy()
            .into_owned();
        if let Some(first) = seen.get(&id) {
            lib.skipped.push(Skipped {
                file: shown,
                reason: format!(
                    "same id \"{id}\" as {}",
                    first.strip_prefix(dir).unwrap_or(first).to_string_lossy()
                ),
            });
            continue;
        }
        seen.insert(id.clone(), p.clone());
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        let stamp = (
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            meta.len(),
        );
        let fresh = match c.get(&p) {
            Some((m, l, r)) if (*m, *l) == stamp && r.as_ref().map_or(true, |x| x.id == id) => {
                r.clone()
            }
            _ => {
                let r = fingerprint_file(&id, &p);
                c.insert(p.clone(), (stamp.0, stamp.1, r.clone()));
                r
            }
        };
        match fresh {
            Ok(pr) => lib.prompts.push(pr),
            Err(reason) => lib.skipped.push(Skipped {
                file: shown,
                reason,
            }),
        }
    }
    // Forget files that are gone, so the cache doesn't grow without end.
    c.retain(|p, _| p.exists());
    lib.prompts.sort_by(|a, b| a.id.cmp(&b.id));
    lib
}

/// Is `id` usable as a new prompt's id (a relative path of plain names)?
pub fn check_id(id: &str) -> Result<(), String> {
    let bad = || {
        format!(
            "\"{id}\" isn't a usable prompt id: use letters, digits, '-', '_' and '.', with '/' between folders (e.g. \"orleans/main-menu\")"
        )
    };
    if id.is_empty() || id.len() > 160 || id.starts_with('/') || id.ends_with('/') {
        return Err(bad());
    }
    for seg in id.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.') {
            return Err(bad());
        }
        if !seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(bad());
        }
    }
    Ok(())
}

/// `*` (any run of characters, `/` included) and `?` (one character) against an id.
pub fn glob(pat: &str, id: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let s: Vec<char> = id.chars().collect();
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, si));
            pi += 1;
        } else if let Some((sp, ss)) = star {
            pi = sp + 1;
            si = ss + 1;
            star = Some((sp, ss + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

impl Library {
    /// Indexes of the prompts `patterns` name (ids or globs); empty names them all.
    /// An exact id that isn't in the library, or a glob matching nothing, is an error:
    /// a typo shouldn't turn into a wait that can never end.
    pub fn select(&self, patterns: &[String]) -> Result<Vec<usize>, String> {
        if patterns.is_empty() {
            return Ok((0..self.prompts.len()).collect());
        }
        let mut out = Vec::new();
        for pat in patterns {
            let pat = pat.trim();
            let hits: Vec<usize> = self
                .prompts
                .iter()
                .enumerate()
                .filter(|(_, p)| glob(pat, &p.id))
                .map(|(i, _)| i)
                .collect();
            if hits.is_empty() {
                let why = match self.skipped.iter().find(|s| {
                    Path::new(&s.file)
                        .with_extension("")
                        .to_string_lossy()
                        .replace('\\', "/")
                        == pat
                }) {
                    Some(s) => format!(": {} was skipped ({})", s.file, s.reason),
                    None => String::new(),
                };
                return Err(format!(
                    "No prompt \"{pat}\" in the library ({}){why}. list_prompts shows what's there.",
                    self.dir.display()
                ));
            }
            for i in hits {
                if !out.contains(&i) {
                    out.push(i);
                }
            }
        }
        out.sort();
        Ok(out)
    }

    pub fn find(&self, id: &str) -> Option<&Arc<Prompt>> {
        self.prompts.iter().find(|p| p.id == id)
    }

    pub fn templates(&self) -> Vec<&Template> {
        self.prompts.iter().map(|p| &p.template).collect()
    }
}

/// A library prompt heard in a call's audio.
#[derive(Clone, Debug)]
pub struct Heard {
    pub prompt: Arc<Prompt>,
    /// Where it started and ended, in samples on the call's 16 kHz clock.
    pub start: u64,
    pub end: u64,
    /// Its first frame (absolute).
    pub frame: u64,
    pub score: Score,
    /// The best other prompt that matched the same audio, and how well.
    pub runner_up: Option<(String, Score)>,
}

/// One look at a call's frames: the prompts heard, in the order they played, and how far
/// the answer is final.
#[derive(Clone, Debug, Default)]
pub struct Look {
    pub heard: Vec<Heard>,
    /// Every prompt that starts before this frame (absolute) is in `heard` for good;
    /// looking again later only adds prompts starting at or after it.
    pub settled_to: u64,
}

/// Which library prompts play in `bits` (frames from absolute frame `first` on).
/// `complete`: the audio is over (the call ended, or a recording).
pub fn look(lib: &Library, first: u64, bits: &[u32], complete: bool) -> Look {
    let ts = lib.templates();
    let id = fingerprint::identify(&ts, bits, 0, complete);
    let longest = ts.iter().map(|t| t.len()).max().unwrap_or(0);
    let settled_rel = if complete {
        bits.len()
    } else {
        let all_scored = bits.len().saturating_sub(longest + fingerprint::SETTLE);
        id.pending_from.map_or(all_scored, |p| p.min(all_scored))
    };
    let heard = id
        .found
        .iter()
        .filter(|f| id.pending_from.is_none_or(|p| f.hit.at < p))
        .map(|f| Heard {
            prompt: lib.prompts[f.prompt].clone(),
            start: fingerprint::frame_to_sample(first + f.hit.at as u64),
            end: fingerprint::frame_to_sample(first + f.hit.end() as u64 - 1),
            frame: first + f.hit.at as u64,
            score: f.hit.score,
            runner_up: f.runner_up.map(|(i, s)| (lib.prompts[i].id.clone(), s)),
        })
        .collect::<Vec<_>>();
    // Settled hits are final even when they start after an unsettled stretch ends.
    let settled_to = first + settled_rel as u64;
    Look { heard, settled_to }
}

/// Stretches of `voiced` (sample spans) that no heard prompt covers, at least `min`
/// samples long: speech the library doesn't know.
pub fn uncovered(voiced: &[(u64, u64)], heard: &[(u64, u64)], min: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for &(s, e) in voiced {
        let mut pieces = vec![(s, e)];
        for &(hs, he) in heard {
            pieces = pieces
                .into_iter()
                .flat_map(|(a, b)| {
                    let mut v = Vec::new();
                    if hs > a {
                        v.push((a, b.min(hs)));
                    }
                    if he < b {
                        v.push((a.max(he), b));
                    }
                    v.into_iter().filter(|(x, y)| y > x)
                })
                .collect();
        }
        out.extend(pieces.into_iter().filter(|(a, b)| b - a >= min));
    }
    out
}

/// A 16-bit mono PCM WAV file.
pub fn wav_bytes(pcm: &[i16], rate: u32) -> Vec<u8> {
    let mut w = Vec::with_capacity(44 + pcm.len() * 2);
    let data_len = (pcm.len() * 2) as u32;
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    w
}

/// Save `pcm` (16 kHz mono) as prompt `id` in `dir`. Refuses to replace an existing prompt
/// unless `replace`; refuses audio too short or quiet to recognize.
pub fn save(dir: &Path, id: &str, pcm: &[i16], replace: bool) -> Result<PathBuf, String> {
    check_id(id)?;
    Template::new(pcm).ok_or(format!(
        "That audio is too short or quiet to recognize (it needs at least {} ms of sound)",
        fingerprint::frames_to_ms(fingerprint::MIN_FRAMES as u64)
    ))?;
    let lib = load(dir);
    if let Some(p) = lib.find(id) {
        if !replace {
            return Err(format!(
                "There's already a prompt \"{id}\" ({}); pass replace=true to overwrite it",
                p.path.display()
            ));
        }
        if p.path.extension().and_then(|x| x.to_str()) != Some("wav") {
            return Err(format!(
                "Prompt \"{id}\" is {}, not a WAV MegaSIP saved: replace or remove that file yourself",
                p.path.display()
            ));
        }
    }
    let path = dir.join(format!("{id}.wav"));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    // Write beside it and rename, so a half-written file is never fingerprinted.
    let tmp = path.with_extension("wav.part");
    std::fs::write(&tmp, wav_bytes(pcm, fingerprint::RATE))
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::fingerprint::tests::babble;

    #[test]
    fn speech_not_covered_by_a_prompt() {
        let v = [(0, 100), (200, 400)];
        assert_eq!(
            uncovered(&v, &[(10, 90)], 5),
            [(0, 10), (90, 100), (200, 400)]
        );
        assert_eq!(
            uncovered(&v, &[(10, 90), (200, 400)], 11),
            Vec::<(u64, u64)>::new()
        );
        assert_eq!(uncovered(&v, &[(150, 300)], 1), [(0, 100), (300, 400)]);
        assert_eq!(uncovered(&v, &[], 1), v);
    }

    #[test]
    fn globs() {
        assert!(glob("holiday-*", "holiday-christmas"));
        assert!(glob("*", "a/b"));
        assert!(glob("orleans/*-menu", "orleans/main-menu"));
        assert!(glob("press-?", "press-1"));
        assert!(!glob("press-?", "press-10"));
        assert!(!glob("main-menu", "main-menu-2"));
        assert!(glob("main-menu", "main-menu"));
    }

    #[test]
    fn ids() {
        for ok in ["main-menu", "orleans/main_menu.v2", "a/b/c"] {
            assert!(check_id(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "/abs", "a/../b", "../x", "a//b", "sp ace", ".hidden", "a/", "x\\y",
        ] {
            assert!(check_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_library_folder_loads_saves_and_selects() {
        let dir = std::env::temp_dir().join(format!("megasip-prompts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load(&dir).missing);
        save(&dir, "orleans/main-menu", &babble(1, 2.0), false).unwrap();
        save(&dir, "orleans/holiday-xmas", &babble(2, 1.5), false).unwrap();
        save(&dir, "goodbye", &babble(3, 1.0), false).unwrap();
        // Too short to recognize.
        assert!(save(&dir, "blip", &babble(4, 0.2), false).is_err());
        // No silent overwrite.
        assert!(save(&dir, "goodbye", &babble(5, 1.0), false).is_err());
        save(&dir, "goodbye", &babble(5, 1.0), true).unwrap();
        // A file that isn't a sound is skipped, with the reason.
        std::fs::write(dir.join("broken.wav"), b"not a wav").unwrap();
        let lib = load(&dir);
        let ids: Vec<&str> = lib.prompts.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            ["goodbye", "orleans/holiday-xmas", "orleans/main-menu"]
        );
        assert_eq!(lib.skipped.len(), 1, "{:?}", lib.skipped);
        assert_eq!(lib.select(&["orleans/*".into()]).unwrap(), [1, 2]);
        assert_eq!(lib.select(&[]).unwrap().len(), 3);
        assert!(lib.select(&["nope".into()]).is_err());
        let err = lib.select(&["broken".into()]).unwrap_err();
        assert!(err.contains("skipped"), "{err}");
        // A saved prompt is found in itself, at its start.
        let p = lib.find("orleans/main-menu").unwrap();
        let (pcm, _) = read_16k(&p.path, 60).unwrap();
        let bits: Vec<u32> = fingerprint::frames_of(&pcm)
            .iter()
            .map(|f| f.bits)
            .collect();
        let found = fingerprint::identify(&lib.templates(), &bits, 0, true).found;
        assert_eq!(found.len(), 1);
        assert_eq!(lib.prompts[found[0].prompt].id, "orleans/main-menu");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
