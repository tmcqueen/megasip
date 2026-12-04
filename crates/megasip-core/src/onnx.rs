//! ONNX Runtime, shared by every model that runs on it (Kokoro today; Parakeet later).
//!
//! MegaSIP never links ONNX Runtime: `ort` loads the library at run time (its
//! `load-dynamic` feature), so builds need nothing extra and people who never use these
//! models carry no extra weight. The library is looked for, in order:
//!
//! 1. the path in Preferences (`onnxRuntime` in the settings), or `ORT_DYLIB_PATH`;
//! 2. MegaSIP's own copy in the user data directory (`.../megasip/runtime/`), which
//!    Preferences downloads;
//! 3. the system's copy (Linux: Debian 13's `libonnxruntime1.21`, Fedora's `onnxruntime`).
//!
//! Always by absolute path: Windows ships an old `onnxruntime.dll` in System32 that a bare
//! name could pick up. Once one library is loaded it stays for the life of the process
//! (`ort` keeps it in a global), so changing the path takes a restart.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The oldest ONNX Runtime the `api-21` feature accepts.
pub const MIN_VERSION: &str = "1.21";

#[cfg(windows)]
const LIB: &str = "onnxruntime.dll";
#[cfg(target_os = "macos")]
const LIB: &str = "libonnxruntime.dylib";
#[cfg(all(unix, not(target_os = "macos")))]
const LIB: &str = "libonnxruntime.so";

/// Where MegaSIP keeps its own copy. `MEGASIP_RUNTIME_DIR` overrides it (tests).
pub fn own_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MEGASIP_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("megasip")
        .join("runtime")
}

/// MegaSIP's own copy of the library (whether or not it's there).
pub fn own_library() -> PathBuf {
    own_dir().join(LIB)
}

/// Where distributions install it.
fn system_candidates() -> Vec<PathBuf> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut v = Vec::new();
        for dir in [
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/usr/lib64",
            "/usr/lib",
            "/usr/local/lib",
        ] {
            v.push(Path::new(dir).join("libonnxruntime.so.1"));
            v.push(Path::new(dir).join("libonnxruntime.so"));
        }
        v
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        // Next to megasip.exe, for a portable install.
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| vec![d.join(LIB)]))
            .unwrap_or_default()
    }
}

/// Every place the library may be, in the order they're tried. `setting` is the path from
/// Preferences (empty: none).
pub fn candidates(setting: &str) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if !setting.trim().is_empty() {
        v.push(PathBuf::from(setting.trim()));
    }
    if let Some(p) = std::env::var_os("ORT_DYLIB_PATH").filter(|p| !p.is_empty()) {
        v.push(PathBuf::from(p));
    }
    v.push(own_library());
    v.extend(system_candidates());
    v
}

/// The library that would be loaded: the first candidate that exists.
pub fn find(setting: &str) -> Option<PathBuf> {
    candidates(setting).into_iter().find(|p| p.is_file())
}

struct Loaded {
    path: PathBuf,
    version: String,
    env: Arc<ort::environment::Environment>,
}

static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);

/// What Preferences shows.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// Loaded in this process (path and version), or None.
    pub loaded: Option<String>,
    pub version: Option<String>,
    /// The library that would be loaded next, if not loaded yet.
    pub found: Option<String>,
    /// MegaSIP's own copy is installed.
    pub own: bool,
}

pub fn status(setting: &str) -> Status {
    let g = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    Status {
        loaded: g.as_ref().map(|l| l.path.display().to_string()),
        version: g.as_ref().map(|l| l.version.clone()),
        found: find(setting).map(|p| p.display().to_string()),
        own: own_library().is_file(),
    }
}

pub const NO_RUNTIME: &str = "ONNX Runtime isn't installed: download it in MegaSIP's Preferences > Agents (Speech Recognition or Text to Speech), or install your distribution's onnxruntime package.";

/// The shared environment, loading the library on first use. Slow the first time (the
/// library is tens of MB): call it off any UI or audio thread.
pub fn environment(setting: &str) -> Result<Arc<ort::environment::Environment>, String> {
    let mut g = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = g.as_ref() {
        return Ok(l.env.clone());
    }
    let path = find(setting).ok_or_else(|| NO_RUNTIME.to_string())?;
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    // ort checks the version too, but its message is about ort; say what MegaSIP needs.
    if let Ok(v) = version_of(&path) {
        if !new_enough(&v) {
            return Err(load_error(&path, &format!("it is version {v}")));
        }
    }
    let env = ort::environment::init_from(&path)
        .map_err(|e| load_error(&path, &e.to_string()))?
        .with_name("megasip")
        // Official Windows builds send usage telemetry (ETW) unless told not to.
        .with_telemetry(false)
        .build()
        .map_err(|e| load_error(&path, &e.to_string()))?;
    let version = version_of(&path).unwrap_or_else(|_| "unknown".into());
    tracing::info!("ONNX Runtime {version} loaded from {}", path.display());
    let env = Arc::new(env);
    *g = Some(Loaded {
        path,
        version,
        env: env.clone(),
    });
    Ok(env)
}

/// Take the library (and its license files) out of Microsoft's onnxruntime wheel into
/// [`own_dir`]. Written beside and renamed into place, so a half-unpacked library is never
/// loaded.
pub fn unpack_wheel(whl: &Path) -> Result<(), String> {
    let f =
        std::fs::File::open(whl).map_err(|e| format!("Couldn't open {}: {e}", whl.display()))?;
    let mut z =
        zip::ZipArchive::new(f).map_err(|e| format!("{} isn't a zip: {e}", whl.display()))?;
    let dir = own_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let mut got_lib = false;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| e.to_string())?;
        let name = e.name().map_err(|e| e.to_string())?.to_string();
        let Some(file) = name.rsplit('/').next() else {
            continue;
        };
        let dest = if name.starts_with("onnxruntime/capi/") && is_runtime_lib(file) {
            if file.contains("providers_shared") {
                dir.join(file)
            } else {
                got_lib = true;
                own_library()
            }
        } else if name == "onnxruntime/LICENSE" || name == "onnxruntime/ThirdPartyNotices.txt" {
            dir.join(file)
        } else {
            continue;
        };
        let tmp = dest.with_extension("part");
        let mut out = std::fs::File::create(&tmp)
            .map_err(|e| format!("Couldn't write {}: {e}", tmp.display()))?;
        std::io::copy(&mut e, &mut out).map_err(|e| format!("Couldn't unpack {name}: {e}"))?;
        drop(out);
        std::fs::rename(&tmp, &dest)
            .map_err(|e| format!("Couldn't write {}: {e}", dest.display()))?;
    }
    if got_lib {
        Ok(())
    } else {
        Err(format!("{} has no ONNX Runtime library", whl.display()))
    }
}

/// The C library (not the Python module) in the wheel's capi folder.
fn is_runtime_lib(file: &str) -> bool {
    !file.contains("pybind")
        && (file.ends_with(".dll") || file.starts_with("libonnxruntime") && file.contains(".so"))
}

/// Delete MegaSIP's own copy (the system's is never touched). A loaded library stays in
/// use until MegaSIP restarts; on Windows it can't be deleted until then.
pub fn remove_own() -> Result<(), String> {
    let dir = own_dir();
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "Couldn't remove {}: {e} (restart MegaSIP and try again)",
            dir.display()
        )),
    }
}

fn load_error(path: &Path, e: &str) -> String {
    format!(
        "Couldn't load ONNX Runtime from {}: {e} (MegaSIP needs version {MIN_VERSION} or newer)",
        path.display()
    )
}

/// The library's own version ("1.32.0"), read from it without starting ort.
pub fn version_of(path: &Path) -> Result<String, String> {
    // SAFETY: loading ONNX Runtime runs no code of ours; OrtGetApiBase and
    // GetVersionString have been in its C API, unchanged, since 1.0.
    unsafe {
        let lib = libloading::Library::new(path).map_err(|e| e.to_string())?;
        let get: libloading::Symbol<unsafe extern "C" fn() -> *const ort::sys::OrtApiBase> = lib
            .get(b"OrtGetApiBase")
            .map_err(|_| "not an ONNX Runtime library".to_string())?;
        let base = get();
        if base.is_null() {
            return Err("not an ONNX Runtime library".into());
        }
        let v = ((*base).GetVersionString)();
        if v.is_null() {
            return Err("no version".into());
        }
        Ok(std::ffi::CStr::from_ptr(v).to_string_lossy().into_owned())
    }
}

/// At least MIN_VERSION.
fn new_enough(v: &str) -> bool {
    let num = |s: &str| -> Vec<u32> { s.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    num(v) >= num(MIN_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_comes_first_then_own_copy() {
        let c = candidates("/opt/ort/libonnxruntime.so.1.32.0");
        assert_eq!(c[0], PathBuf::from("/opt/ort/libonnxruntime.so.1.32.0"));
        assert!(c.contains(&own_library()));
        // A blank setting adds nothing.
        assert_eq!(candidates("  "), candidates(""));
        assert!(!candidates("").contains(&PathBuf::new()));
    }

    #[test]
    fn picks_the_c_library_out_of_the_wheel() {
        assert!(is_runtime_lib("libonnxruntime.so.1.32.0"));
        assert!(is_runtime_lib("onnxruntime.dll"));
        assert!(is_runtime_lib("onnxruntime_providers_shared.dll"));
        assert!(!is_runtime_lib(
            "onnxruntime_pybind11_state.cpython-313-x86_64-linux-gnu.so"
        ));
        assert!(!is_runtime_lib("onnxruntime_pybind11_state.pyd"));
    }

    /// Unpack Microsoft's wheel and load the library from MegaSIP's own folder, as the
    /// Preferences download does. Set MEGASIP_TEST_ORT_WHEEL to the downloaded .whl, then
    /// `cargo test -p megasip-core -- --ignored unpacks`.
    #[test]
    #[ignore]
    fn unpacks_and_loads_the_runtime() {
        let whl = std::env::var_os("MEGASIP_TEST_ORT_WHEEL").expect("MEGASIP_TEST_ORT_WHEEL");
        let dir = std::env::temp_dir().join(format!("megasip-ort-{}", std::process::id()));
        std::env::set_var("MEGASIP_RUNTIME_DIR", &dir);
        std::env::remove_var("ORT_DYLIB_PATH");
        unpack_wheel(Path::new(&whl)).unwrap();
        assert!(own_library().is_file());
        assert!(dir.join("LICENSE").is_file());
        assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("pybind")));
        environment("").unwrap();
        let st = status("");
        assert_eq!(
            st.loaded.as_deref().map(Path::new),
            Some(std::fs::canonicalize(own_library()).unwrap().as_path())
        );
        assert!(st.version.unwrap().starts_with("1."));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn minimum_version() {
        assert!(new_enough("1.21.0"));
        assert!(new_enough("1.32.0"));
        assert!(new_enough("2.0.0"));
        assert!(!new_enough("1.20.1"));
        assert!(!new_enough("1.9.0"));
        assert!(version_of(Path::new("/nonexistent/libonnxruntime.so")).is_err());
    }
}
