//! Where an MCP session's bytes travel: stdin/stdout (the default) or a socket given with
//! `--socket <url>`.
//!
//! `--socket unix://<path>` saves an agent from writing its own stdio bridge: MegaSIP makes
//! the socket, the agent picks its path and connects. One agent per socket: MegaSIP stops
//! listening once the agent connects, and when the agent disconnects (or MegaSIP exits,
//! SIGINT and SIGTERM included) the socket is closed and its file deleted. A crash or
//! `kill -9` runs no code, so then the file stays behind.
//!
//! MCP over stdio is newline-delimited JSON-RPC; a stream socket carries the same bytes, so
//! everything above this module is the same for every transport.
//!
//! Room for more transports: [`Endpoint`] is parsed from a URL so `tcp://host:port` can use
//! the same flag later (bind a `TcpListener` in [`bind`], hand its stream out of
//! [`Bound::accept`] as another [`Conn`] variant, and decide on auth before listening on
//! anything but loopback: an MCP agent can place calls).

use std::io;
use std::path::PathBuf;

/// Where to serve MCP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// stdin/stdout, as an agent's MCP client runs us by default.
    Stdio,
    /// A Unix domain stream socket at this path (`unix://<path>`).
    Unix(PathBuf),
}

impl Endpoint {
    /// Parse a `--socket` value. `unix:///run/user/1000/m.sock` is an absolute path,
    /// `unix://m.sock` a path relative to the working directory.
    pub fn parse(url: &str) -> Result<Self, String> {
        let (scheme, rest) = url
            .split_once("://")
            .ok_or_else(|| format!("--socket {url}: expected unix://<path>"))?;
        match scheme.to_ascii_lowercase().as_str() {
            "unix" => {
                if rest.is_empty() {
                    return Err(format!("--socket {url}: the path is missing"));
                }
                if rest.ends_with('/') {
                    return Err(format!(
                        "--socket {url}: the path names a folder, not a file"
                    ));
                }
                if rest.contains('\0') {
                    return Err(format!("--socket {url}: the path has a NUL byte"));
                }
                Ok(Endpoint::Unix(PathBuf::from(rest)))
            }
            "tcp" => Err(format!(
                "--socket {url}: tcp:// isn't supported yet; use unix://<path>"
            )),
            _ => Err(format!(
                "--socket {url}: unknown scheme \"{scheme}\"; use unix://<path>"
            )),
        }
    }
}

/// An endpoint that is ready for its client: stdio, or a bound, listening socket.
pub struct Bound(BoundInner);

enum BoundInner {
    Stdio,
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixListener),
}

/// The client's connection, once it is there.
pub enum Conn {
    Stdio,
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
}

/// Boxed async halves of a connection, for rmcp (it takes any `(AsyncRead, AsyncWrite)`).
pub type AsyncHalves = (
    Box<dyn tokio::io::AsyncRead + Send + Unpin>,
    Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
);

/// Boxed blocking halves of a connection, for the bridge to a window.
pub type SyncHalves = (Box<dyn io::Read + Send>, Box<dyn io::Write + Send>);

/// Get `ep` ready: for a socket, check the path, bind and listen, and arrange for the file
/// to be deleted when this process exits. Err (the caller exits with code 2) if the path
/// already exists, its folder doesn't, or the bind fails.
pub fn bind(ep: &Endpoint) -> Result<Bound, String> {
    match ep {
        Endpoint::Stdio => Ok(Bound(BoundInner::Stdio)),
        Endpoint::Unix(path) => bind_unix(path),
    }
}

#[cfg(unix)]
fn bind_unix(path: &std::path::Path) -> Result<Bound, String> {
    let shown = path.display();
    // symlink_metadata: a dangling symlink "exists" too; binding would fail on it anyway,
    // and we must never delete a file we didn't make.
    if path.symlink_metadata().is_ok() {
        return Err(format!("{shown} already exists"));
    }
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let dir = parent
        .canonicalize()
        .map_err(|e| format!("{shown}: its folder {} isn't there ({e})", parent.display()))?;
    if !dir.is_dir() {
        return Err(format!("{shown}: {} isn't a folder", parent.display()));
    }
    let name = path
        .file_name()
        .ok_or_else(|| format!("{shown} has no file name"))?;
    // Absolute, so the file is found again whatever the working directory is by then.
    let full = dir.join(name);
    let listener = std::os::unix::net::UnixListener::bind(&full)
        // Too long a path (the kernel allows about 107 bytes), no permission, ...
        .map_err(|e| format!("can't make the socket {shown}: {e}"))?;
    remember_for_cleanup(full.clone());
    // Whoever connects can place calls: only this user may (connecting needs write access).
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&full, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("can't restrict the socket {shown}: {e}"))?;
    }
    tracing::info!("mcp: listening on unix://{}", path.display());
    Ok(Bound(BoundInner::Unix(listener)))
}

// Windows seam. Windows 10 1803 and later do have AF_UNIX sockets, but Rust's standard
// library and tokio only offer `UnixListener`/`UnixStream` on Unix. The plan, when Windows
// gets this: the `uds_windows` crate (MIT, around since 2018, widely used through zbus),
// not the very new `uds-stream-windows`. uds_windows is blocking, which is fine: there's
// only ever one connection, so accept and read it on a dedicated thread and feed rmcp
// through `tokio::io::duplex` (or a small AsyncRead/AsyncWrite adapter); the bridge to a
// window is blocking already. It needs Windows 10 1803+, and the cleanup caveats are the
// same (a crash leaves the file; suggest paths like %TEMP%\megasip-<id>.sock). The exit
// hook below would use `SetConsoleCtrlHandler` (ctrlc already does) plus an explicit
// delete, since there's no atexit-on-signal there.
#[cfg(not(unix))]
fn bind_unix(path: &std::path::Path) -> Result<Bound, String> {
    Err(format!(
        "unix://{}: Unix sockets aren't supported on Windows yet",
        path.display()
    ))
}

impl Bound {
    /// Wait for the client. A socket stops listening once it has one (the file stays
    /// until the session ends), so a second client is refused rather than left hanging.
    pub fn accept(self) -> io::Result<Conn> {
        match self.0 {
            BoundInner::Stdio => Ok(Conn::Stdio),
            #[cfg(unix)]
            BoundInner::Unix(listener) => {
                let (stream, _) = listener.accept()?;
                drop(listener);
                tracing::info!("mcp: the agent connected");
                Ok(Conn::Unix(stream))
            }
        }
    }

    /// Whether this is stdio (so stdout must stay free of anything but MCP).
    pub fn is_stdio(&self) -> bool {
        matches!(self.0, BoundInner::Stdio)
    }
}

impl Conn {
    /// The connection as tokio halves. Call inside a tokio runtime.
    pub fn into_async(self) -> io::Result<AsyncHalves> {
        match self {
            Conn::Stdio => Ok((Box::new(tokio::io::stdin()), Box::new(tokio::io::stdout()))),
            #[cfg(unix)]
            Conn::Unix(stream) => {
                stream.set_nonblocking(true)?;
                let (rd, wr) = tokio::net::UnixStream::from_std(stream)?.into_split();
                Ok((Box::new(rd), Box::new(wr)))
            }
        }
    }

    /// The connection as blocking halves.
    pub fn into_sync(self) -> io::Result<SyncHalves> {
        match self {
            Conn::Stdio => Ok((Box::new(io::stdin()), Box::new(io::stdout()))),
            #[cfg(unix)]
            Conn::Unix(stream) => {
                let wr = stream.try_clone()?;
                Ok((Box::new(stream), Box::new(wr)))
            }
        }
    }
}

/// The socket file this process made, deleted by [`cleanup`].
static SOCKET_FILE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[cfg_attr(not(unix), allow(dead_code))] // only a Unix socket makes a file, for now
fn remember_for_cleanup(path: PathBuf) {
    if let Ok(mut f) = SOCKET_FILE.lock() {
        *f = Some(path);
    }
    // Every way out of MegaSIP ends in `std::process::exit` (the controller's quit, the
    // SIGINT/SIGTERM handlers, the bridge when a side closes) or a return from main, and
    // both run C atexit handlers; Rust destructors don't run on exit(), so a Drop guard
    // wouldn't do.
    #[cfg(unix)]
    {
        extern "C" fn at_exit() {
            cleanup();
        }
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            libc::atexit(at_exit);
        });
    }
}

/// Delete the socket file, if this process made one and hasn't deleted it yet. Safe to
/// call more than once, and from a signal handler thread.
pub fn cleanup() {
    let path = match SOCKET_FILE.try_lock() {
        Ok(mut f) => f.take(),
        Err(_) => return,
    };
    if let Some(p) = path {
        match std::fs::remove_file(&p) {
            Ok(()) => tracing::debug!("mcp: deleted {}", p.display()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("mcp: couldn't delete {}: {e}", p.display()),
        }
    }
}

/// Tests that bind a socket share the one [`SOCKET_FILE`], so they take turns.
#[cfg(all(test, unix))]
pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_urls() {
        assert_eq!(
            Endpoint::parse("unix:///run/user/1000/m.sock").unwrap(),
            Endpoint::Unix("/run/user/1000/m.sock".into())
        );
        assert_eq!(
            Endpoint::parse("UNIX://m.sock").unwrap(),
            Endpoint::Unix("m.sock".into())
        );
        for bad in [
            "unix://",
            "unix:///tmp/",
            "/tmp/m.sock",
            "file:///tmp/m.sock",
            "tcp://127.0.0.1:4000",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
        assert!(Endpoint::parse("tcp://127.0.0.1:4000")
            .unwrap_err()
            .contains("isn't supported yet"));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_bad_paths() {
        let _turn = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("megasip-sock-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let taken = dir.join("taken");
        std::fs::write(&taken, b"").unwrap();
        let e = bind(&Endpoint::Unix(taken.clone())).err().unwrap();
        assert!(e.contains("already exists"), "{e}");
        assert!(taken.exists(), "never deletes a file it didn't make");
        let e = bind(&Endpoint::Unix(dir.join("nope/m.sock")))
            .err()
            .unwrap();
        assert!(e.contains("isn't there"), "{e}");
        let e = bind(&Endpoint::Unix(taken.join("m.sock"))).err().unwrap();
        assert!(
            e.contains("isn't a folder") || e.contains("isn't there"),
            "{e}"
        );
        let long = dir.join("x".repeat(200));
        assert!(bind(&Endpoint::Unix(long)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn serves_one_client_then_deletes_the_file() {
        use std::io::{BufRead, Write};
        let _turn = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("megasip-sock-test2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.sock");
        let bound = bind(&Endpoint::Unix(path.clone())).unwrap();
        assert!(!bound.is_stdio());
        assert!(path.exists());
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = path.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let p = path.clone();
        let client = std::thread::spawn(move || {
            let mut s = std::os::unix::net::UnixStream::connect(&p).unwrap();
            s.write_all(b"{\"hello\":1}\n").unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&s).read_line(&mut line).unwrap();
            line
        });
        let (rd, mut wr) = bound.accept().unwrap().into_sync().unwrap();
        // One agent per socket: nobody else gets in.
        assert!(std::os::unix::net::UnixStream::connect(&path).is_err());
        let mut line = String::new();
        std::io::BufReader::new(rd).read_line(&mut line).unwrap();
        assert_eq!(line, "{\"hello\":1}\n");
        wr.write_all(b"{\"ok\":true}\n").unwrap();
        assert_eq!(client.join().unwrap(), "{\"ok\":true}\n");
        cleanup();
        assert!(!path.exists());
        cleanup();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
