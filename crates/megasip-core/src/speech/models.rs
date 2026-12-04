//! Speech models: the catalog, where they live on disk, and downloading them (with
//! progress, resume, cancel and a checksum check).
//!
//! Models are never shipped with MegaSIP: the user downloads one in Preferences > Agents.
//! They live in the user data directory (`~/.local/share/megasip/models` on Linux,
//! `%LOCALAPPDATA%\megasip\models` on Windows), never next to the binary.
//!
//! Each model names its [`Engine`] and lists its files, so an engine whose models are
//! several files (Parakeet: ONNX graphs plus a tokenizer) fits the same picker, download
//! and checksum code as Whisper's single ggml file.

use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The recognizer a model runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// whisper.cpp through whisper-rs: one ggml `.bin` file.
    Whisper,
    /// Kokoro text to speech on ONNX Runtime: the ONNX graph plus the voices file (shared
    /// by every Kokoro model).
    Kokoro,
    /// NVIDIA's Parakeet TDT on ONNX Runtime: sherpa-onnx's export, downloaded as one
    /// `.tar.bz2` and unpacked into its own directory ([`model_dir`]).
    Parakeet,
    /// Not a model: ONNX Runtime itself, which Kokoro (and later Parakeet) run on. It
    /// downloads like a model (progress, resume, checksum) and is then unpacked into
    /// [`crate::onnx::own_dir`].
    OnnxRuntime,
}

impl Engine {
    /// Recognizers turn speech into text (gather_speech); synthesizers speak (speak_text).
    pub fn is_synthesizer(self) -> bool {
        matches!(self, Engine::Kokoro)
    }
}

/// ONNX Runtime 1.32.0 for this platform: Microsoft's own build, from the onnxruntime
/// wheel Microsoft publishes on PyPI (a zip holding the plain C library; MegaSIP takes
/// just that and the license files, and never runs Python). SHA-256s match PyPI's; the
/// SHA-1s here were computed from those verified files.
pub const RUNTIME_ID: &str = "onnxruntime";

macro_rules! runtime {
    ($whl:literal, $path:literal, $mib:literal, $sha:literal) => {
        Some(ModelInfo {
            id: RUNTIME_ID,
            engine: Engine::OnnxRuntime,
            size_mib: $mib,
            english_only: false,
            note: "ONNX Runtime 1.32.0 (Microsoft, MIT license)",
            files: &[ModelFile {
                name: $whl,
                url: concat!("https://files.pythonhosted.org/packages/", $path, "/", $whl),
                sha1: $sha,
            }],
        })
    };
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub const RUNTIME: Option<ModelInfo> = runtime!(
    "onnxruntime-1.32.0-cp313-cp313-manylinux_2_28_x86_64.whl",
    "92/74/1f7c51522822e93aa91f633ebcd75688e2deebeca5901b2e6da8a8c5ad7c",
    27,
    "9dcd08e2024e6065985f97be7e65f8911b1ed24f"
);
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub const RUNTIME: Option<ModelInfo> = runtime!(
    "onnxruntime-1.32.0-cp313-cp313-manylinux_2_28_aarch64.whl",
    "96/c7/26be6be3ebe42597a521645a7bb18701ce0716af87af0cd2c9281d2e84a5",
    23,
    "00b222c409a3db5715e18a19a88a02bf087ca747"
);
#[cfg(all(windows, target_arch = "x86_64"))]
pub const RUNTIME: Option<ModelInfo> = runtime!(
    "onnxruntime-1.32.0-cp313-cp313-win_amd64.whl",
    "6f/ee/a776ccc71ba54de3739c20c7c815d9695c55db1d08e2b3c621452676c23f",
    16,
    "bdee71d607b1d6fcf9fffe76b3a5398ed2a21b52"
);
#[cfg(all(windows, target_arch = "aarch64"))]
pub const RUNTIME: Option<ModelInfo> = runtime!(
    "onnxruntime-1.32.0-cp313-cp313-win_arm64.whl",
    "9b/08/9474c3f1a098da173cfd91047e1c6badaf0cfb4f5bd5598c54581a24c6d2",
    16,
    "04d73b2856650f7f9decfaf09c1930cd2d98b4fe"
);
#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
)))]
pub const RUNTIME: Option<ModelInfo> = None;

static RUNTIME_INFO: Option<ModelInfo> = RUNTIME;

/// One file of a model.
#[derive(Clone, Copy, Debug)]
pub struct ModelFile {
    /// The name on disk, inside the models directory.
    pub name: &'static str,
    pub url: &'static str,
    /// Lowercase hex SHA-1 (whisper.cpp's models README publishes these; Kokoro's were
    /// computed from the release files).
    pub sha1: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct ModelInfo {
    /// What settings and tools call it: "base.en".
    pub id: &'static str,
    pub engine: Engine,
    /// Download size, MiB (for the picker; progress uses the real length).
    pub size_mib: u32,
    pub english_only: bool,
    /// One line for the picker.
    pub note: &'static str,
    pub files: &'static [ModelFile],
}

macro_rules! whisper {
    ($id:literal, $mib:literal, $en:literal, $sha:literal, $note:literal) => {
        ModelInfo {
            id: $id,
            engine: Engine::Whisper,
            size_mib: $mib,
            english_only: $en,
            note: $note,
            files: &[ModelFile {
                name: concat!("ggml-", $id, ".bin"),
                url: concat!(
                    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-",
                    $id,
                    ".bin"
                ),
                sha1: $sha,
            }],
        }
    };
}

/// Kokoro's voices: one file for every Kokoro model.
pub const KOKORO_VOICES: ModelFile = ModelFile {
    name: "voices-v1.0.bin",
    url: "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/voices-v1.0.bin",
    sha1: "74f7bcdd50ca535b6b03a2154367f19c9e02e3ba",
};

macro_rules! kokoro {
    ($id:literal, $mib:literal, $file:literal, $sha:literal, $note:literal) => {
        ModelInfo {
            id: $id,
            engine: Engine::Kokoro,
            size_mib: $mib,
            english_only: true,
            note: $note,
            files: &[
                ModelFile {
                    name: $file,
                    url: concat!(
                        "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/",
                        $file
                    ),
                    sha1: $sha,
                },
                KOKORO_VOICES,
            ],
        }
    };
}

macro_rules! parakeet {
    ($id:literal, $mib:literal, $en:literal, $archive:literal, $sha:literal, $note:literal) => {
        ModelInfo {
            id: $id,
            engine: Engine::Parakeet,
            size_mib: $mib,
            english_only: $en,
            note: $note,
            files: &[ModelFile {
                name: $archive,
                url: concat!(
                    "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/",
                    $archive
                ),
                sha1: $sha,
            }],
        }
    };
}

/// The models MegaSIP offers, smallest first. Checksums are from whisper.cpp's
/// models/README.md.
pub const CATALOG: &[ModelInfo] = &[
    whisper!(
        "tiny.en",
        75,
        true,
        "c78c86eb1a8faa21b369bcd33207cc90d64ae9df",
        "Fastest; misses more words"
    ),
    whisper!(
        "tiny",
        75,
        false,
        "bd577a113a864445d4c299885e0cb97d4ba92b5f",
        "Fastest; any language"
    ),
    whisper!(
        "base.en",
        142,
        true,
        "137c40403d78fd54d454da0f9bd998f78703390c",
        "Recommended for English IVRs"
    ),
    whisper!(
        "base",
        142,
        false,
        "465707469ff3a37a2b9b8d8f89f2f99de7299dac",
        "Any language"
    ),
    whisper!(
        "small.en",
        466,
        true,
        "db8a495a91d927739e50b3fc1cc4c6b8f6c2d022",
        "More accurate, about 3x slower than base"
    ),
    whisper!(
        "small",
        466,
        false,
        "55356645c2b361a969dfd0ef2c5a50d530afd8d5",
        "More accurate, any language"
    ),
    whisper!(
        "large-v3-turbo-q5_0",
        547,
        false,
        "e050f7970618a659205450ad97eb95a18d69c9ee",
        "Most accurate; needs a fast CPU"
    ),
    // Parakeet TDT 0.6B (CC BY 4.0, NVIDIA), int8 exports from sherpa-onnx's GitHub release
    // (checksums computed from those files). About 0.1x real time on two cores, and far
    // more accurate than Whisper's small models; needs ONNX Runtime and about 800 MB.
    parakeet!(
        "parakeet-tdt-v2",
        460,
        true,
        "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8.tar.bz2",
        "c4ee29c3af3e803093466734a07037faa54b9c0a",
        "Recommended for English IVRs: most accurate, fast; about 800 MB of memory"
    ),
    parakeet!(
        "parakeet-tdt-v3",
        465,
        false,
        "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        "9170a12f95976706cffd62af813a61af56afa723",
        "25 European languages, found on its own; about 800 MB of memory"
    ),
    // Kokoro-82M v1.0 (Apache-2.0), ONNX exports from the kokoro-onnx project's GitHub
    // release. The voices file holds every voice; MegaSIP offers the English ones.
    kokoro!(
        "kokoro-int8",
        115,
        "kokoro-v1.0.int8.onnx",
        "c3e2dc0e49182382a235d6b114d5b165fe95d683",
        "Recommended: fast, sounds as good as the larger ones on a phone call"
    ),
    kokoro!(
        "kokoro-fp16",
        196,
        "kokoro-v1.0.fp16.onnx",
        "6aadadb726426a5b0f9241299bbf1d292c1cf931",
        "Half precision"
    ),
    kokoro!(
        "kokoro",
        337,
        "kokoro-v1.0.onnx",
        "7cccf06b1a973c0c261398c17c9332536eabbc91",
        "Full precision; the largest"
    ),
];

pub const DEFAULT_MODEL: &str = "base.en";
pub const DEFAULT_PARAKEET_MODEL: &str = "parakeet-tdt-v2";
pub const DEFAULT_TTS_MODEL: &str = "kokoro-int8";

pub fn find(id: &str) -> Option<&'static ModelInfo> {
    CATALOG
        .iter()
        .chain(RUNTIME_INFO.as_ref())
        .find(|m| m.id == id)
}

/// Where models are kept. `MEGASIP_MODELS_DIR` overrides it (tests, portable setups).
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MEGASIP_MODELS_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("megasip")
        .join("models")
}

/// Where an unpacked model (Parakeet) lives: its own directory, named by its id.
pub fn model_dir(m: &ModelInfo) -> PathBuf {
    dir().join(m.id)
}

pub fn file_path(f: &ModelFile) -> PathBuf {
    dir().join(f.name)
}

fn part_path(f: &ModelFile) -> PathBuf {
    dir().join(format!("{}.part", f.name))
}

/// Every file of the model is on disk (checked when it was downloaded).
pub fn installed(m: &ModelInfo) -> bool {
    if m.engine == Engine::OnnxRuntime {
        return crate::onnx::own_library().is_file();
    }
    if m.engine == Engine::Parakeet {
        let d = model_dir(m);
        return super::parakeet::FILES.iter().all(|f| d.join(f).is_file());
    }
    m.files.iter().all(|f| file_path(f).is_file())
}

pub fn installed_ids() -> Vec<&'static str> {
    CATALOG
        .iter()
        .filter(|m| installed(m))
        .map(|m| m.id)
        .collect()
}

/// Remove a model's files (and any partial download). A file another installed model also
/// uses (Kokoro's voices) stays.
pub fn delete(m: &ModelInfo) -> Result<(), String> {
    if m.engine == Engine::OnnxRuntime {
        return crate::onnx::remove_own();
    }
    if m.engine == Engine::Parakeet {
        for d in [model_dir(m), unpack_dir(m)] {
            match std::fs::remove_dir_all(&d) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Couldn't remove {}: {e}", d.display())),
            }
        }
    }
    for f in m.files {
        let shared = CATALOG
            .iter()
            .filter(|o| o.id != m.id && installed(o))
            .any(|o| o.files.iter().any(|g| g.name == f.name));
        if shared {
            continue;
        }
        for p in [file_path(f), part_path(f)] {
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Couldn't remove {}: {e}", p.display())),
            }
        }
    }
    Ok(())
}

/// The catalog for Preferences: every model with whether it's installed and any download
/// in progress, as JSON [{id, engine, sizeMib, englishOnly, note, installed, download}].
pub fn catalog_json(downloads: &Downloads) -> serde_json::Value {
    let list: Vec<serde_json::Value> = CATALOG
        .iter()
        .map(|m| {
            serde_json::json!({
                "id": m.id,
                "engine": m.engine,
                "synthesizer": m.engine.is_synthesizer(),
                "sizeMib": m.size_mib,
                "englishOnly": m.english_only,
                "note": m.note,
                "installed": installed(m),
                "download": downloads.progress(m.id),
            })
        })
        .collect();
    serde_json::Value::Array(list)
}

// ------------------------------------------------------------------ downloads

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadState {
    Downloading,
    Verifying,
    Done,
    /// Stopped by the user; the partial file stays, so a new download resumes it.
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub model: String,
    pub state: DownloadState,
    /// Bytes on disk so far, and the whole model's size once known (all files).
    pub done: u64,
    pub total: Option<u64>,
    /// Bytes per second, averaged over this session's transfer.
    pub rate: f64,
}

struct Job {
    progress: Progress,
    cancel: Arc<AtomicBool>,
}

/// Model downloads in progress (or just finished), one per model at most.
#[derive(Default)]
pub struct Downloads {
    jobs: Mutex<BTreeMap<String, Job>>,
}

impl Downloads {
    /// Start (or resume) downloading `id`. A no-op if it's already downloading.
    /// `on_done` runs on the download thread once it ends, whatever the outcome.
    pub fn start(
        self: &Arc<Self>,
        id: &str,
        on_done: impl FnOnce(&DownloadState) + Send + 'static,
    ) -> Result<(), String> {
        let m = find(id).ok_or_else(|| format!("No speech model called \"{id}\""))?;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(j) = jobs.get(id) {
                if matches!(
                    j.progress.state,
                    DownloadState::Downloading | DownloadState::Verifying
                ) {
                    return Ok(());
                }
            }
            jobs.insert(
                id.to_string(),
                Job {
                    progress: Progress {
                        model: id.to_string(),
                        state: DownloadState::Downloading,
                        done: 0,
                        total: None,
                        rate: 0.0,
                    },
                    cancel: cancel.clone(),
                },
            );
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("megasip-model-download".into())
            .spawn(move || {
                let end = match me.download(m, &cancel) {
                    Ok(()) => DownloadState::Done,
                    Err(_) if cancel.load(Ordering::Relaxed) => DownloadState::Cancelled,
                    Err(e) => {
                        tracing::warn!("speech model {}: {e}", m.id);
                        DownloadState::Failed(e)
                    }
                };
                me.set(m.id, |p| p.state = end.clone());
                on_done(&end);
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn cancel(&self, id: &str) {
        if let Some(j) = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).get(id) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn progress(&self, id: &str) -> Option<Progress> {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|j| j.progress.clone())
    }

    pub fn all(&self) -> Vec<Progress> {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|j| j.progress.clone())
            .collect()
    }

    fn set(&self, id: &str, f: impl FnOnce(&mut Progress)) {
        if let Some(j) = self
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(id)
        {
            f(&mut j.progress);
        }
    }

    fn download(&self, m: &ModelInfo, cancel: &AtomicBool) -> Result<(), String> {
        std::fs::create_dir_all(dir())
            .map_err(|e| format!("Couldn't create {}: {e}", dir().display()))?;
        let mut finished: u64 = 0;
        let started = std::time::Instant::now();
        let mut fetched: u64 = 0;
        for (i, f) in m.files.iter().enumerate() {
            let dest = file_path(f);
            if m.engine == Engine::Parakeet && installed(m) {
                continue;
            }
            if dest.is_file() {
                finished += std::fs::metadata(&dest).map(|md| md.len()).unwrap_or(0);
                continue;
            }
            let part = part_path(f);
            let have = std::fs::metadata(&part).map(|md| md.len()).unwrap_or(0);
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(std::time::Duration::from_secs(20))
                .timeout_read(std::time::Duration::from_secs(60))
                .user_agent(concat!("MegaSIP/", env!("CARGO_PKG_VERSION")))
                .build();
            let mut req = agent.get(f.url);
            if have > 0 {
                req = req.set("Range", &format!("bytes={have}-"));
            }
            let resp = match req.call() {
                Ok(r) => r,
                // The partial file is already whole (or the server lost it): start over.
                Err(ureq::Error::Status(416, _)) => {
                    let _ = std::fs::remove_file(&part);
                    return self.download(m, cancel);
                }
                Err(e) => return Err(format!("Download failed: {e}")),
            };
            let resumed = resp.status() == 206;
            let length: Option<u64> = resp.header("Content-Length").and_then(|v| v.parse().ok());
            let mut out = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(resumed)
                .truncate(!resumed)
                .open(&part)
                .map_err(|e| format!("Couldn't write {}: {e}", part.display()))?;
            let mut on_disk = if resumed { have } else { 0 };
            let file_total = length.map(|l| l + on_disk);
            // The whole model's total is only exact for its last file; good enough for a
            // single-file model, and an estimate (from the catalog) otherwise.
            let estimate = (m.size_mib as u64) << 20;
            let total = if m.files.len() == i + 1 {
                file_total.map(|t| t + finished)
            } else {
                Some(estimate.max(finished + file_total.unwrap_or(0)))
            };
            self.set(m.id, |p| {
                p.total = total;
                p.done = finished + on_disk;
            });
            let mut rd = resp.into_reader();
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                let n = rd
                    .read(&mut buf)
                    .map_err(|e| format!("Download interrupted: {e}"))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])
                    .map_err(|e| format!("Couldn't write {}: {e}", part.display()))?;
                on_disk += n as u64;
                fetched += n as u64;
                let rate = fetched as f64 / started.elapsed().as_secs_f64().max(0.001);
                self.set(m.id, |p| {
                    p.done = finished + on_disk;
                    p.rate = rate;
                });
            }
            out.flush().map_err(|e| e.to_string())?;
            drop(out);
            if let Some(t) = file_total {
                if on_disk < t {
                    return Err(format!(
                        "Download interrupted at {on_disk} of {t} bytes; try again to resume"
                    ));
                }
            }
            self.set(m.id, |p| p.state = DownloadState::Verifying);
            let sum = sha1_file(&part)?;
            if !sum.eq_ignore_ascii_case(f.sha1) {
                let _ = std::fs::remove_file(&part);
                return Err(format!(
                    "{} is damaged (checksum {sum}, expected {}); it was deleted, download it again",
                    f.name, f.sha1
                ));
            }
            std::fs::rename(&part, &dest)
                .map_err(|e| format!("Couldn't move the model into place: {e}"))?;
            finished += on_disk;
            self.set(m.id, |p| p.state = DownloadState::Downloading);
        }
        if m.engine == Engine::OnnxRuntime {
            self.set(m.id, |p| p.state = DownloadState::Verifying);
            let whl = file_path(&m.files[0]);
            let r = crate::onnx::unpack_wheel(&whl);
            let _ = std::fs::remove_file(&whl);
            r?;
        }
        if m.engine == Engine::Parakeet && !installed(m) {
            self.set(m.id, |p| p.state = DownloadState::Verifying);
            let archive = file_path(&m.files[0]);
            unpack_parakeet(m, &archive, cancel)?;
            let _ = std::fs::remove_file(&archive);
        }
        self.set(m.id, |p| {
            p.done = finished;
            p.total = Some(finished);
        });
        Ok(())
    }
}

fn unpack_dir(m: &ModelInfo) -> PathBuf {
    dir().join(format!("{}.part", m.id))
}

/// Unpack a Parakeet archive: just the graphs and the token list (sherpa-onnx's archive
/// also holds test recordings), into a scratch directory that becomes [`model_dir`] once
/// it's whole.
fn unpack_parakeet(m: &ModelInfo, archive: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let tmp = unpack_dir(m);
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("Couldn't create {}: {e}", tmp.display()))?;
    let f = std::fs::File::open(archive)
        .map_err(|e| format!("Couldn't open {}: {e}", archive.display()))?;
    let bad = |e: std::io::Error| format!("{} is damaged: {e}", archive.display());
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(std::io::BufReader::new(f)));
    for entry in tar.entries().map_err(bad)? {
        if cancel.load(Ordering::Relaxed) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err("Cancelled".into());
        }
        let mut e = entry.map_err(bad)?;
        let path = e.path().map_err(bad)?.into_owned();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // Only the known files, by name: nothing in the archive picks a path here.
        if let Some(keep) = super::parakeet::FILES.iter().find(|f| **f == name) {
            let dest = tmp.join(keep);
            let mut out = std::fs::File::create(&dest)
                .map_err(|e| format!("Couldn't write {}: {e}", dest.display()))?;
            std::io::copy(&mut e, &mut out).map_err(bad)?;
        }
    }
    if let Some(missing) = super::parakeet::FILES
        .iter()
        .find(|f| !tmp.join(f).is_file())
    {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!("{} has no {missing}", archive.display()));
    }
    let dest = model_dir(m);
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&tmp, &dest).map_err(|e| format!("Couldn't move the model into place: {e}"))
}

/// Lowercase hex SHA-1 of a file.
pub fn sha1_file(path: &std::path::Path) -> Result<String, String> {
    use sha1::{Digest, Sha1};
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_sane() {
        assert!(find(DEFAULT_MODEL).is_some());
        assert!(find(DEFAULT_TTS_MODEL).is_some_and(|m| m.engine == Engine::Kokoro));
        for m in CATALOG {
            if m.engine == Engine::Whisper {
                assert_eq!(m.english_only, m.id.contains(".en"), "{}", m.id);
            }
            for f in m.files {
                assert_eq!(f.sha1.len(), 40, "{}", m.id);
                assert!(f.sha1.chars().all(|c| c.is_ascii_hexdigit()));
                assert!(f.url.starts_with("https://") && f.url.ends_with(f.name));
            }
            if m.engine == Engine::Parakeet {
                assert_eq!(m.english_only, m.id.ends_with("v2"), "{}", m.id);
            }
        }
    }

    /// Unpacks a real Parakeet archive the way a download does. Set
    /// MEGASIP_TEST_PARAKEET_ARCHIVE to sherpa-onnx's v2 int8 .tar.bz2 and
    /// MEGASIP_MODELS_DIR to where the model should end up.
    #[test]
    #[ignore]
    fn unpacks_parakeet() {
        let archive = std::env::var_os("MEGASIP_TEST_PARAKEET_ARCHIVE")
            .expect("set MEGASIP_TEST_PARAKEET_ARCHIVE");
        let m = find(DEFAULT_PARAKEET_MODEL).unwrap();
        std::fs::create_dir_all(dir()).unwrap();
        unpack_parakeet(m, Path::new(&archive), &AtomicBool::new(false)).unwrap();
        assert!(installed(m));
        assert!(!unpack_dir(m).exists());
    }

    #[test]
    fn sha1_of_a_file() {
        let p = std::env::temp_dir().join(format!("megasip-sha1-{}", std::process::id()));
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha1_file(&p).unwrap(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        let _ = std::fs::remove_file(&p);
    }
}
