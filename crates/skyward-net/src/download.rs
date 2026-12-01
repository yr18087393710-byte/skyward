//! Downloading a package whole: from where an earlier download of it
//! stopped, over connections that may drop, and checked against the digest
//! its server gave before it takes its own name.

use anyhow::{bail, Context, Result};
use md5::{Digest, Md5};
use sha2::Sha256;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// How much is read and written at a time.
const CHUNK: usize = 1 << 20;

/// How many connections take the package at once where its server reads
/// from the middle: one connection is slowed to well under what the link
/// carries, and the mirrors in front of GitHub are what most phones use.
const WORKERS: u64 = 4;

/// The shortest package worth taking over several connections, and the
/// shortest piece worth one.
const PARALLEL_MIN: u64 = 4 << 20;
const PIECE_MIN: u64 = 1 << 20;

/// How often the bytes come so far are told while the piece is taken.
const TELL_EVERY: Duration = Duration::from_millis(200);

/// How many times a piece whose connection dropped is taken up again, and
/// how long is waited between.
const PIECE_TRIES: usize = 3;
const BETWEEN: Duration = Duration::from_millis(400);

/// The digest a package's server gives of it, in hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sum {
    Md5(String),
    Sha256(String),
}

/// Where a package is downloaded to until it is whole and checked.
pub fn partial(path: &Path) -> PathBuf {
    let mut name = path.file_name().expect("a package has a name").to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

/// How far a download has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// What an earlier download left is read for its digest, before the
    /// rest is added to it.
    Checking { done: u64, total: u64 },
    Downloading { done: u64, total: u64 },
}

/// Why a download did not end with the package whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The folder has too little room for what is left of it.
    NoRoom { needed: u64, free: u64 },
    /// What was downloaded was not the package its server described, and
    /// is gone.
    Damaged,
    /// The server now offers another system than the one downloaded.
    Changed,
    /// The connection kept failing, or anything else: why.
    Other(String),
}

/// The server turned the download down: what a signed address that has
/// run out gets, or one it no longer serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused(pub u16);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the server answered {}", self.0)
    }
}

impl std::error::Error for Refused {}

/// The whole package does not have the digest its server gave; what was
/// downloaded of it is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Damaged;

impl std::fmt::Display for Damaged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the package downloaded does not have the digest its server gave")
    }
}

impl std::error::Error for Damaged {}

/// The folder has too little room for what is left to download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRoom {
    pub needed: u64,
    pub free: u64,
}

impl std::fmt::Display for NoRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes more are needed, and {} are free", self.needed, self.free)
    }
}

impl std::error::Error for NoRoom {}

/// The digest, by `D`, of what `file` holds, read from its start.
fn hash_of<D: Digest>(file: &mut File, total: u64, stop: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<D> {
    let mut hash = D::new();
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0;
    loop {
        if stop.load(Ordering::Relaxed) {
            bail!(crate::Stopped);
        }
        let n = file.read(&mut buf).context("read what was downloaded before")?;
        if n == 0 {
            return Ok(hash);
        }
        hash.update(&buf[..n]);
        done += n as u64;
        progress(Progress::Checking { done, total });
    }
}

/// Download `url` to `path`, carrying on from what an earlier download
/// left, and give it its name once it has the digest `sum`. A part as long
/// as the package is only checked; a server that will not send from the
/// middle sends it all again.
pub fn fetch(agent: &ureq::Agent, url: &str, path: &Path, sum: &Sum, stop: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<()> {
    match sum {
        Sum::Md5(hex) => fetch_as::<Md5>(agent, url, path, hex, stop, progress),
        Sum::Sha256(hex) => fetch_as::<Sha256>(agent, url, path, hex, stop, progress),
    }
}

/// [`fetch`], with the digest by `D` in hex.
fn fetch_as<D: Digest>(agent: &ureq::Agent, url: &str, path: &Path, sum: &str, stop: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<()> {
    let part = partial(path);
    let dir = path.parent().context("a package's path is in a folder")?;
    fs::create_dir_all(dir).with_context(|| format!("make {}", dir.display()))?;
    let head = agent.head(url).call().context("ask the server about the package")?;
    match head.status().as_u16() {
        200 => {}
        status => bail!(Refused(status)),
    }
    let total = content_length(head.headers()).context("the server does not say how long the package is")?;
    let mut file = OpenOptions::new().create(true).read(true).append(true).open(&part).with_context(|| format!("open {}", part.display()))?;
    let mut have = file.metadata().with_context(|| format!("read {}", part.display()))?.len();
    if have > total {
        file.set_len(0).with_context(|| format!("empty {}", part.display()))?;
        have = 0;
    }
    let room = skyward_block::mount::space(dir).with_context(|| format!("read the free space of {}", dir.display()))?.available;
    if total - have > room {
        bail!(NoRoom { needed: total - have, free: room });
    }
    // A package from its start over several connections where the server
    // reads from the middle: what one connection hands over is slowed well
    // under the link, and the phone waits on nothing else while it comes.
    if have == 0 && total >= PARALLEL_MIN && in_pieces(agent, url, &part, total, stop, progress)? {
        drop(file);
        return finish::<D>(&part, path, sum);
    }
    let mut hash = hash_of::<D>(&mut file, have, stop, progress)?;
    if have < total {
        let mut asked = agent.get(url);
        if have > 0 {
            asked = asked.header("Range", format!("bytes={have}-"));
        }
        let mut response = asked.call().context("start the download")?;
        match response.status().as_u16() {
            206 if have > 0 => {}
            200 => {
                if have > 0 {
                    file.set_len(0).with_context(|| format!("empty {}", part.display()))?;
                    have = 0;
                    hash = D::new();
                }
            }
            status => bail!(Refused(status)),
        }
        let mut body = response.body_mut().with_config().limit(u64::MAX).reader();
        let mut buf = vec![0u8; CHUNK];
        let mut done = have;
        progress(Progress::Downloading { done, total });
        while done < total {
            if stop.load(Ordering::Relaxed) {
                bail!(crate::Stopped);
            }
            let n = body.read(&mut buf).context("download the package")?;
            if n == 0 {
                bail!("the server stopped sending at {done} of {total} bytes");
            }
            let n = n.min((total - done) as usize);
            file.write_all(&buf[..n]).with_context(|| format!("write {}", part.display()))?;
            hash.update(&buf[..n]);
            done += n as u64;
            progress(Progress::Downloading { done, total });
        }
        file.sync_all().with_context(|| format!("write {} through", part.display()))?;
    }
    if hex::encode(hash.finalize()) != sum.to_lowercase() {
        drop(file);
        fs::remove_file(&part).with_context(|| format!("delete {}", part.display()))?;
        bail!(Damaged);
    }
    fs::rename(&part, path).with_context(|| format!("name {} {}", part.display(), path.display()))
}

/// The length a response says its body has.
pub(crate) fn content_length(headers: &ureq::http::HeaderMap) -> Option<u64> {
    headers.get(ureq::http::header::CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

/// Whether the package was taken whole over several connections: `false`
/// where its server will not read from the middle, which leaves [`fetch_as`]
/// to take it over one connection as before.
fn in_pieces(agent: &ureq::Agent, url: &str, part: &Path, total: u64, stop: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<bool> {
    // Asked for one byte: a server that reads from the middle says 206 and
    // gives exactly that byte, and one that does not says 200 with the whole
    // package, which is left unread.
    let probe = agent.get(url).header("Range", "bytes=0-0").call().context("ask the server to send from the middle")?;
    match probe.status().as_u16() {
        206 => {}
        200 => return Ok(false),
        status => bail!(Refused(status)),
    }
    drop(probe);
    let pieces = (total / PIECE_MIN).clamp(1, WORKERS);
    let piece = total.div_ceil(pieces);
    let file = OpenOptions::new().create(true).write(true).open(part).with_context(|| format!("open {}", part.display()))?;
    file.set_len(total).with_context(|| format!("make room in {}", part.display()))?;
    drop(file);
    let done = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    progress(Progress::Downloading { done: 0, total });
    let outcome = thread::scope(|scope| {
        let mut running = Vec::new();
        for k in 0..pieces {
            let (first, last) = (k * piece, ((k + 1) * piece).min(total) - 1);
            let (agent, done, failed) = (agent.clone(), Arc::clone(&done), Arc::clone(&failed));
            let path = part.to_path_buf();
            running.push(scope.spawn(move || piece_of(&agent, url, &path, first, last, &done, &failed, stop)));
        }
        let mut told = Instant::now();
        while running.iter().any(|t| !t.is_finished()) {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if told.elapsed() >= TELL_EVERY {
                told = Instant::now();
                progress(Progress::Downloading { done: done.load(Ordering::Relaxed).min(total), total });
            }
            thread::sleep(Duration::from_millis(20));
        }
        // A worker that is still reading is one a stop ended early: the rest
        // of it is dropped with the scope, and what came is kept for a later
        // run to carry on from.
        running.into_iter().filter_map(|t| t.join().ok()).collect::<Vec<Result<()>>>()
    });
    progress(Progress::Downloading { done: done.load(Ordering::Relaxed).min(total), total });
    // Pieces that did not all come leave a file as long as the package with
    // holes in it, which a later run would take for the package itself: what
    // is there is dropped, and the next run takes it from the start again.
    let short = stop.load(Ordering::Relaxed) || failed.load(Ordering::Relaxed) || done.load(Ordering::Relaxed) != total || outcome.iter().any(|piece| piece.is_err());
    if short {
        if let Ok(file) = OpenOptions::new().write(true).open(part) {
            let _ = file.set_len(0);
        }
        if stop.load(Ordering::Relaxed) {
            bail!(crate::Stopped);
        }
        for piece in outcome {
            piece?;
        }
        bail!("the pieces of the package came short: {} of {total} bytes", done.load(Ordering::Relaxed));
    }
    Ok(true)
}

/// Take the bytes `first` to `last` of the package at `url` into `path`,
/// counting each byte into `done` as it is written.
#[allow(clippy::too_many_arguments)]
fn piece_of(
    agent: &ureq::Agent,
    url: &str,
    path: &Path,
    first: u64,
    last: u64,
    done: &AtomicU64,
    failed: &AtomicBool,
    stop: &AtomicBool,
) -> Result<()> {
    let mut file = OpenOptions::new().write(true).open(path).with_context(|| format!("open {}", path.display()))?;
    let mut got = 0u64;
    let length = last - first + 1;
    // A connection that drops is taken up again where it stopped, so that a
    // link that stutters still ends with the piece whole.
    for attempt in 1..=PIECE_TRIES {
        if got >= length {
            break;
        }
        let from = first + got;
        let mut response = match agent.get(url).header("Range", format!("bytes={from}-{last}")).call() {
            Ok(response) => response,
            Err(e) if attempt < PIECE_TRIES && !stop.load(Ordering::Relaxed) => {
                let _ = e;
                thread::sleep(BETWEEN);
                continue;
            }
            Err(e) => {
                failed.store(true, Ordering::Relaxed);
                return Err(e).with_context(|| format!("ask for bytes {from} to {last}"));
            }
        };
        match response.status().as_u16() {
            206 => {}
            status => {
                failed.store(true, Ordering::Relaxed);
                bail!(Refused(status));
            }
        }
        let mut body = response.body_mut().with_config().limit(u64::MAX).reader();
        let mut buf = vec![0u8; CHUNK];
        while got < length {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let wanted = (length - got).min(buf.len() as u64) as usize;
            let n = match body.read(&mut buf[..wanted]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) if attempt < PIECE_TRIES => break,
                Err(e) => {
                    failed.store(true, Ordering::Relaxed);
                    return Err(e).with_context(|| format!("read bytes {from} to {last}"));
                }
            };
            file.seek(SeekFrom::Start(first + got)).with_context(|| format!("seek {}", path.display()))?;
            file.write_all(&buf[..n]).with_context(|| format!("write {}", path.display()))?;
            done.fetch_add(n as u64, Ordering::Relaxed);
            got += n as u64;
        }
        if got < length {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if attempt < PIECE_TRIES {
                thread::sleep(BETWEEN);
                continue;
            }
            failed.store(true, Ordering::Relaxed);
            bail!("the server stopped sending at {} of {} bytes", first + got, last + 1);
        }
    }
    Ok(())
}

/// Read what was written to `part` through, check it against `sum`, and give
/// it its name.
fn finish<D: Digest>(part: &Path, path: &Path, sum: &str) -> Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(part).with_context(|| format!("open {}", part.display()))?;
    file.sync_all().with_context(|| format!("write {} through", part.display()))?;
    let mut hash = D::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = file.read(&mut buf).with_context(|| format!("read {}", part.display()))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    if hex::encode(hash.finalize()) != sum.to_lowercase() {
        drop(file);
        fs::remove_file(part).with_context(|| format!("delete {}", part.display()))?;
        bail!(Damaged);
    }
    fs::rename(part, path).with_context(|| format!("name {} {}", part.display(), path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_part_is_named_after_its_package() {
        assert_eq!(partial(Path::new("/sdcard/downloaded_rom/a.zip")), Path::new("/sdcard/downloaded_rom/a.zip.part"));
    }

    /// A server on this computer that hands out `body`, reading from the
    /// middle where `ranges` says so, and counting the requests it answered.
    fn server(body: Vec<u8>, ranges: bool) -> (String, Arc<AtomicUsize>, Arc<AtomicBool>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.zip", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (held, ending) = (Arc::clone(&count), Arc::clone(&stop));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if ending.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut s) = stream else { break };
                held.fetch_add(1, Ordering::Relaxed);
                let body = body.clone();
                std::thread::spawn(move || {
                    use std::io::Write;
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 512];
                    while !request.ends_with(b"\r\n\r\n") {
                        match s.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => request.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&request).to_lowercase();
                    let head = text.starts_with("head ");
                    let wanted = text
                        .lines()
                        .find_map(|l| l.strip_prefix("range: bytes="))
                        .and_then(|r| r.split_once('-'))
                        .map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                    let (status, slice, extra) = match wanted {
                        Some(_) if !ranges => (200, &body[..], String::new()),
                        Some((a, b)) => (206, &body[a..=b.min(body.len() - 1)], format!("content-range: bytes {a}-{b}/{}\r\n", body.len())),
                        None => (200, &body[..], String::new()),
                    };
                    // A head is answered with the length it asks for and
                    // nothing of the package itself.
                    let (status, slice, extra) = match head {
                        true => (200, &body[..0], format!("")),
                        false => (status, slice, extra),
                    };
                    let length = match head {
                        true => body.len(),
                        false => slice.len(),
                    };
                    let answer = format!("HTTP/1.1 {status} X\r\nContent-Length: {length}\r\n{extra}Connection: close\r\n\r\n");
                    let _ = s.write_all(answer.as_bytes());
                    let _ = s.write_all(slice);
                    let _ = s.flush();
                });
            }
        });
        (url, count, stop)
    }

    fn ones(length: usize) -> Vec<u8> {
        (0..length).map(|k| (k % 251) as u8).collect()
    }

    #[test]
    fn a_package_from_its_start_comes_over_several_connections() {
        let body = ones(6 << 20);
        let sum = hex::encode(Sha256::digest(&body));
        let (url, count, stop) = server(body.clone(), true);
        let dir = std::env::temp_dir().join(format!("skyward-net-pieces-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.zip");
        let agent = crate::http::agent(Default::default());
        let mut seen = Vec::new();
        fetch(&agent, &url, &path, &Sum::Sha256(sum), &AtomicBool::new(false), &mut |p| seen.push(p)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), body, "the pieces make the package whole");
        assert!(count.load(Ordering::Relaxed) >= WORKERS as usize + 2, "the head, the probe and a request a piece: {}", count.load(Ordering::Relaxed));
        assert!(matches!(seen.last(), Some(Progress::Downloading { done, total }) if done == total), "{:?}", seen.last());
        assert!(!partial(&path).exists(), "the part takes its name");
        stop.store(true, Ordering::Relaxed);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_server_that_will_not_send_from_the_middle_still_hands_the_package_over() {
        let body = ones(5 << 20);
        let sum = hex::encode(Sha256::digest(&body));
        let (url, count, stop) = server(body.clone(), false);
        let dir = std::env::temp_dir().join(format!("skyward-net-whole-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.zip");
        let agent = crate::http::agent(Default::default());
        fetch(&agent, &url, &path, &Sum::Sha256(sum), &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(fs::read(&path).unwrap(), body, "one connection takes it whole");
        assert!(count.load(Ordering::Relaxed) <= 4, "the head, the probe and the download: {}", count.load(Ordering::Relaxed));
        stop.store(true, Ordering::Relaxed);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_package_that_does_not_have_its_digest_is_thrown_away() {
        let body = ones(5 << 20);
        let (url, _, stop) = server(body, true);
        let dir = std::env::temp_dir().join(format!("skyward-net-damaged-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.zip");
        let agent = crate::http::agent(Default::default());
        let wrong = "00".repeat(32);
        let refused = fetch(&agent, &url, &path, &Sum::Sha256(wrong), &AtomicBool::new(false), &mut |_| {});
        assert!(refused.unwrap_err().is::<Damaged>());
        assert!(!path.exists() && !partial(&path).exists(), "nothing is kept of it");
        stop.store(true, Ordering::Relaxed);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_is_there_is_read_for_its_digest() {
        let dir = std::env::temp_dir().join(format!("skyward-net-hash-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.part");
        fs::write(&path, vec![7u8; CHUNK + 5]).unwrap();
        let mut seen = Vec::new();
        let hash = hash_of::<Md5>(&mut File::open(&path).unwrap(), (CHUNK + 5) as u64, &AtomicBool::new(false), &mut |p| seen.push(p)).unwrap();
        assert_eq!(hash.finalize(), Md5::digest(vec![7u8; CHUNK + 5]));
        assert_eq!(seen.last(), Some(&Progress::Checking { done: (CHUNK + 5) as u64, total: (CHUNK + 5) as u64 }));
        let hash = hash_of::<Sha256>(&mut File::open(&path).unwrap(), (CHUNK + 5) as u64, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(hash.finalize(), Sha256::digest(vec![7u8; CHUNK + 5]));
        let stopped = hash_of::<Md5>(&mut File::open(&path).unwrap(), 1, &AtomicBool::new(true), &mut |_| {});
        assert!(stopped.unwrap_err().is::<crate::Stopped>());
        fs::remove_dir_all(&dir).unwrap();
    }
}
