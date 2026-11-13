//! Capped downloads for the user side (the Mac's `Updater.transfer`): `file://` everywhere,
//! `https://` through WinHTTP on Windows and through the system's `/usr/bin/curl` on Linux (system
//! trust store; TLS is nice to have, the signature is what is relied on). A response above the cap — announced or actual — is cut off,
//! there is an overall deadline, and a partial file is deleted.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// Not reachable, HTTP error, deadline (exit 14).
    Unavailable(String),
    /// Larger than allowed (exit 12).
    TooLarge(String),
    /// Not a file:// or https:// URL (exit 2).
    Usage(String),
    /// Local I/O (exit 1).
    Io(String),
}

impl FetchError {
    pub fn code(&self) -> i32 {
        match self {
            FetchError::Unavailable(_) => 14,
            FetchError::TooLarge(_) => 12,
            FetchError::Usage(_) => 2,
            FetchError::Io(_) => 1,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            FetchError::Unavailable(s)
            | FetchError::TooLarge(s)
            | FetchError::Usage(s)
            | FetchError::Io(s) => s,
        }
    }
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Feed base URLs end with "/"; `rel` is a validated manifest URL (feed-relative path without
/// "..", or an absolute https URL).
pub fn join(base_dir: &str, rel: &str) -> String {
    if rel.starts_with("https://") {
        return rel.to_string();
    }
    let mut b = base_dir.to_string();
    if !b.ends_with('/') {
        b.push('/');
    }
    b + rel
}

/// The directory URL of an entry point ("…/windows/stable.json" → "…/windows/").
pub fn dir_of(url: &str) -> String {
    match url.rfind('/') {
        Some(i) => url[..=i].to_string(),
        None => url.to_string(),
    }
}

/// `file:///D:/feed/x` or `file://localhost/D:/feed/x` → `D:/feed/x` (Windows) / `/feed/x` (Unix).
pub fn file_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let mut decoded = Vec::new();
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            decoded.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            decoded.push(b[i]);
            i += 1;
        }
    }
    let s = String::from_utf8(decoded).ok()?;
    let s = if cfg!(windows) {
        // "/D:/x" → "D:/x"
        let t = s.strip_prefix('/').unwrap_or(&s);
        if t.len() >= 2 && t.as_bytes()[1] == b':' {
            t.to_string()
        } else {
            s.clone()
        }
    } else {
        s
    };
    Some(PathBuf::from(s))
}

/// `file://` URL of a local path (for tests and the simulation).
pub fn file_url(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s).to_string();
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

/// Fetches at most `max` bytes into memory.
pub fn get(url: &str, max: u64, deadline: Duration) -> Result<Vec<u8>, FetchError> {
    let mut out = Vec::new();
    transfer(url, max, deadline, &mut |c| {
        out.extend_from_slice(c);
        Ok(())
    })?;
    Ok(out)
}

/// Streams at most `max` bytes into `path` (created fresh, removed on any failure).
pub fn to_file(url: &str, max: u64, deadline: Duration, path: &Path) -> Result<u64, FetchError> {
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| FetchError::Io(format!("cannot create {}: {e}", path.display())))?;
    let r = transfer(url, max, deadline, &mut |c| f.write_all(c)).and_then(|n| {
        f.sync_all()
            .map_err(|e| FetchError::Io(format!("{}: {e}", path.display())))?;
        Ok(n)
    });
    drop(f);
    if r.is_err() {
        let _ = std::fs::remove_file(path);
    }
    r
}

type Sink<'a> = dyn FnMut(&[u8]) -> std::io::Result<()> + 'a;

fn name(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

fn transfer(url: &str, max: u64, deadline: Duration, sink: &mut Sink) -> Result<u64, FetchError> {
    if url.starts_with("file://") {
        let path = file_path(url)
            .ok_or_else(|| FetchError::Usage(format!("not a usable file URL: {url}")))?;
        return file_transfer(&path, url, max, deadline, sink);
    }
    if url.starts_with("https://") {
        #[cfg(windows)]
        {
            return win::https(url, max, deadline, sink);
        }
        #[cfg(not(windows))]
        {
            return unix::https(url, max, deadline, sink);
        }
    }
    Err(FetchError::Usage(format!(
        "feed URLs must be file:// or https:// (got {url})"
    )))
}

fn file_transfer(
    path: &Path,
    url: &str,
    max: u64,
    deadline: Duration,
    sink: &mut Sink,
) -> Result<u64, FetchError> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)
        .map_err(|e| FetchError::Unavailable(format!("cannot open {}: {e}", path.display())))?;
    let meta = f
        .metadata()
        .map_err(|e| FetchError::Unavailable(e.to_string()))?;
    if !meta.is_file() {
        return Err(FetchError::Unavailable(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let started = Instant::now();
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let k = f
            .read(&mut buf)
            .map_err(|e| FetchError::Unavailable(format!("read {}: {e}", path.display())))?;
        if k == 0 {
            break;
        }
        n += k as u64;
        if n > max {
            return Err(FetchError::TooLarge(format!(
                "{} exceeds {max} bytes",
                name(url)
            )));
        }
        if started.elapsed() > deadline {
            return Err(FetchError::Unavailable(format!(
                "{}: deadline of {} s exceeded",
                name(url),
                deadline.as_secs()
            )));
        }
        sink(&buf[..k]).map_err(|e| FetchError::Io(e.to_string()))?;
    }
    Ok(n)
}

/// `https://` on Linux (and the Mac, for tests): the system's `/usr/bin/curl`, run with a cleared
/// environment and `-q` first (no `.curlrc` of whoever invoked a root update), https only (also
/// for redirects), the byte cap enforced here on the stream and by `--max-filesize`, an overall
/// deadline, at most 5 redirects.
#[cfg(not(windows))]
mod unix {
    use super::*;
    use std::io::Read;
    use std::process::{Command, Stdio};

    pub const CURL: &str = "/usr/bin/curl";

    pub fn https(
        url: &str,
        max: u64,
        deadline: Duration,
        sink: &mut Sink,
    ) -> Result<u64, FetchError> {
        if url.chars().any(|c| c.is_whitespace() || c.is_control()) || url.len() > 4096 {
            return Err(FetchError::Usage(format!("not a usable URL: {url}")));
        }
        if !Path::new(CURL).is_file() {
            return Err(FetchError::Unavailable(format!(
                "{CURL} is not installed (needed for https feeds)"
            )));
        }
        let secs = deadline.as_secs().max(1);
        let mut child = Command::new(CURL)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args([
                "-q",
                "--silent",
                "--show-error",
                "--fail",
                "--location",
                "--max-redirs",
                "5",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "20",
            ])
            .arg("--max-time")
            .arg(secs.to_string())
            .arg("--max-filesize")
            .arg(max.to_string())
            .arg("--")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| FetchError::Unavailable(format!("{CURL}: {e}")))?;
        let mut out = child.stdout.take().expect("piped");
        let mut buf = vec![0u8; 1 << 16];
        let mut n = 0u64;
        let result = loop {
            match out.read(&mut buf) {
                Ok(0) => break Ok(()),
                Ok(k) => {
                    n += k as u64;
                    if n > max {
                        break Err(FetchError::TooLarge(format!(
                            "{} exceeds {max} bytes",
                            name(url)
                        )));
                    }
                    if let Err(e) = sink(&buf[..k]) {
                        break Err(FetchError::Io(e.to_string()));
                    }
                }
                Err(e) => break Err(FetchError::Unavailable(e.to_string())),
            }
        };
        if result.is_err() {
            let _ = child.kill();
        }
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let status = child
            .wait()
            .map_err(|e| FetchError::Unavailable(e.to_string()))?;
        result?;
        match status.code() {
            Some(0) => Ok(n),
            // CURLE_FILESIZE_EXCEEDED
            Some(63) => Err(FetchError::TooLarge(format!(
                "{} exceeds {max} bytes",
                name(url)
            ))),
            Some(28) => Err(FetchError::Unavailable(format!(
                "{}: deadline of {secs} s exceeded",
                name(url)
            ))),
            _ => Err(FetchError::Unavailable(format!(
                "{url}: {}",
                err.trim().lines().last().unwrap_or("curl failed")
            ))),
        }
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows_sys::Win32::Networking::WinHttp::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    struct H(*mut core::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    fn last(what: &str, url: &str) -> FetchError {
        FetchError::Unavailable(format!("{what} {url}: {}", std::io::Error::last_os_error()))
    }

    pub fn https(
        url: &str,
        max: u64,
        deadline: Duration,
        sink: &mut Sink,
    ) -> Result<u64, FetchError> {
        let rest = &url["https://".len()..];
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(FetchError::Usage(format!("bad URL {url}")));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => match p.parse::<u16>() {
                Ok(p) => (h, p),
                Err(_) => (authority, 443),
            },
            _ => (authority, 443),
        };
        let started = Instant::now();
        unsafe {
            let agent = w("Thermo-Updater");
            let session = H(WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            ));
            if session.0.is_null() {
                return Err(last("WinHttpOpen", url));
            }
            let t = deadline.as_millis().min(30_000) as i32;
            WinHttpSetTimeouts(session.0, t, t, t, t);
            let whost = w(host.trim_start_matches('[').trim_end_matches(']'));
            let conn = H(WinHttpConnect(session.0, whost.as_ptr(), port, 0));
            if conn.0.is_null() {
                return Err(last("connect", url));
            }
            let verb = w("GET");
            let wpath = w(path);
            let req = H(WinHttpOpenRequest(
                conn.0,
                verb.as_ptr(),
                wpath.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ));
            if req.0.is_null() {
                return Err(last("request", url));
            }
            // No caching proxies: the entry point must be current.
            let headers = w("Cache-Control: no-cache\r\nPragma: no-cache");
            if WinHttpSendRequest(req.0, headers.as_ptr(), u32::MAX, std::ptr::null(), 0, 0, 0) == 0
            {
                return Err(last("send", url));
            }
            if WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0 {
                return Err(last("receive", url));
            }
            let mut status = 0u32;
            let mut len = 4u32;
            if WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                (&mut status as *mut u32).cast(),
                &mut len,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(last("status", url));
            }
            if status != 200 {
                return Err(FetchError::Unavailable(format!("HTTP {status} for {url}")));
            }
            let mut announced = 0u64;
            let mut len = 8u32;
            if WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
                std::ptr::null(),
                (&mut announced as *mut u64).cast(),
                &mut len,
                std::ptr::null_mut(),
            ) != 0
                && announced > max
            {
                return Err(FetchError::TooLarge(format!(
                    "{} announces {announced} bytes (limit {max})",
                    name(url)
                )));
            }
            let mut buf = vec![0u8; 64 * 1024];
            let mut n = 0u64;
            loop {
                if started.elapsed() > deadline {
                    return Err(FetchError::Unavailable(format!(
                        "{}: deadline of {} s exceeded",
                        name(url),
                        deadline.as_secs()
                    )));
                }
                let mut got = 0u32;
                if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut got) == 0
                {
                    return Err(last("read", url));
                }
                if got == 0 {
                    break;
                }
                n += got as u64;
                if n > max {
                    return Err(FetchError::TooLarge(format!(
                        "{} exceeds {max} bytes",
                        name(url)
                    )));
                }
                sink(&buf[..got as usize]).map_err(|e| FetchError::Io(e.to_string()))?;
            }
            Ok(n)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_caps() {
        assert_eq!(
            join("https://h/u/windows/", "releases/1/x.msi"),
            "https://h/u/windows/releases/1/x.msi"
        );
        assert_eq!(join("file:///f", "a"), "file:///f/a");
        assert_eq!(join("file:///f/", "https://o/x.msi"), "https://o/x.msi");
        assert_eq!(
            dir_of("https://h/u/windows/stable.json"),
            "https://h/u/windows/"
        );
        if cfg!(windows) {
            assert_eq!(
                file_path("file:///D:/a%20b/c").unwrap(),
                PathBuf::from("D:/a b/c")
            );
        } else {
            assert_eq!(
                file_path("file:///tmp/a%20b").unwrap(),
                PathBuf::from("/tmp/a b")
            );
        }
        let d = std::env::temp_dir().join(format!("thermo-fetch-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("x.bin");
        std::fs::write(&f, vec![1u8; 100]).unwrap();
        let u = file_url(&f);
        assert_eq!(get(&u, 100, Duration::from_secs(5)).unwrap().len(), 100);
        assert!(matches!(
            get(&u, 99, Duration::from_secs(5)),
            Err(FetchError::TooLarge(_))
        ));
        let out = d.join("out.bin");
        assert!(to_file(&u, 99, Duration::from_secs(5), &out).is_err());
        assert!(!out.exists(), "partial file removed");
        assert_eq!(to_file(&u, 100, Duration::from_secs(5), &out).unwrap(), 100);
        assert!(matches!(
            get("http://x/y", 1, Duration::from_secs(1)),
            Err(FetchError::Usage(_))
        ));
        assert!(matches!(
            get(&file_url(&d.join("missing")), 1, Duration::from_secs(1)),
            Err(FetchError::Unavailable(_))
        ));
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(all(test, windows))]
mod https_tests {
    use super::*;

    /// Opt-in (network, read-only GET): `THERMO_TEST_HTTPS_URL=https://…/stable.json`.
    #[test]
    fn winhttp_fetch_with_caps() {
        let Ok(url) = std::env::var("THERMO_TEST_HTTPS_URL") else {
            return eprintln!("skipped: set THERMO_TEST_HTTPS_URL");
        };
        let body = get(&url, 128 * 1024, Duration::from_secs(30)).unwrap();
        assert!(!body.is_empty());
        assert!(matches!(
            get(&url, 10, Duration::from_secs(30)),
            Err(FetchError::TooLarge(_))
        ));
        let missing = format!("{}does-not-exist-{}", dir_of(&url), std::process::id());
        match get(&missing, 1024, Duration::from_secs(30)) {
            Err(FetchError::Unavailable(m)) => assert!(m.contains("HTTP 404"), "{m}"),
            other => panic!("{other:?}"),
        }
    }
}
