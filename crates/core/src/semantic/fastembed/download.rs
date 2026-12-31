//! Downloads the model's files into hf-hub's cache layout.
//!
//! hf-hub 0.5 finds the files ([`Cache`]) but does not fetch them: its
//! client has no read timeout, so a connection that died in silence (a
//! laptop that slept, a dropped VPN) blocked the thread for good, with the
//! lock on the file held, and every later attempt failed until the app was
//! restarted. Here every wait on the network has a timeout, so the lock
//! ends with the attempt. Lock, partial file and cache layout are hf-hub's
//! (`blobs/<etag>.lock`, `blobs/<etag>.part`), so the directory can be
//! shared with it. A finished file is moved into its snapshot, as hf-hub
//! does where it cannot make symbolic links.

use super::ModelDownload;
use crate::error::{AppError, Result};
use crate::semantic::cache::lock_file;
use hf_hub::{Cache, CacheRepo};
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use ureq::config::ConfigBuilder;
use ureq::http::Response;
use ureq::typestate::AgentScope;
use ureq::{Agent, Body};

/// The Hugging Face endpoint. fastembed honored `HF_ENDPOINT`; core does
/// not read the process environment outside [`crate::env::HistoryEnv`].
const HF_ENDPOINT: &str = "https://huggingface.co";

/// How long a download may go without receiving a byte before it fails.
const STALL: Duration = Duration::from_secs(60);

/// How long to wait for another process that downloads the same file (as
/// long as hf-hub waits).
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// Redirects followed within the endpoint (a renamed repository).
const MAX_REDIRECTS: usize = 5;

/// Where the model's files come from.
pub(super) struct ModelSource {
    cache: CacheRepo,
    model_code: String,
    endpoint: String,
    agent: Agent,
    stall: Duration,
    lock_wait: Duration,
}

impl ModelSource {
    /// `model_code` from the public endpoint, without a token, kept in
    /// `model_dir` only.
    pub(super) fn new(model_dir: PathBuf, model_code: String) -> Self {
        Self {
            cache: Cache::new(model_dir).model(model_code.clone()),
            model_code,
            endpoint: HF_ENDPOINT.to_owned(),
            agent: agent_config(STALL).build().into(),
            stall: STALL,
            lock_wait: LOCK_WAIT,
        }
    }

    /// The path of `file` in the model directory, downloading it when it is
    /// not there.
    pub(super) fn fetch(
        &self,
        file: &str,
        on_download: &mut dyn FnMut(ModelDownload),
    ) -> Result<PathBuf> {
        if let Some(path) = self.cache.get(file) {
            return Ok(path);
        }
        self.download(file, on_download).map_err(|error| {
            let reason = match ureq::Error::from(error) {
                ureq::Error::Timeout(_) => format!(
                    "the download stalled (no data for {} s)",
                    self.stall.as_secs()
                ),
                ureq::Error::Io(error) => error.to_string(),
                error => error.to_string(),
            };
            AppError::ConfigError(format!("Failed to retrieve {file}: {reason}"))
        })
    }

    fn download(
        &self,
        file: &str,
        on_download: &mut dyn FnMut(ModelDownload),
    ) -> io::Result<PathBuf> {
        let (commit, etag) = self.locate(file)?;
        let blob = self.cache.blob_path(&etag);
        std::fs::create_dir_all(blob.parent().expect("a blob is in a directory"))?;
        let _lock = lock_file(&blob.with_extension("lock"), self.lock_wait)?
            .ok_or_else(|| io::Error::other("another process is downloading it"))?;
        if let Some(path) = self.cache.get(file) {
            return Ok(path); // by whoever held the lock
        }
        let partial = blob.with_extension("part");
        self.complete(&self.url(&commit, file), &partial, &etag, on_download)?;
        let path = self.cache.pointer_path(&commit).join(file);
        std::fs::create_dir_all(path.parent().expect("a file is in its snapshot"))?;
        std::fs::rename(&partial, &path)?;
        self.cache.create_ref(&commit)?;
        Ok(path)
    }

    fn url(&self, revision: &str, file: &str) -> String {
        let (endpoint, model) = (&self.endpoint, &self.model_code);
        format!("{endpoint}/{model}/resolve/{revision}/{file}")
    }

    /// The commit `file` is at and its etag. The endpoint gives them itself,
    /// so only redirects within it are followed, not the one to the storage
    /// of large files.
    fn locate(&self, file: &str) -> io::Result<(String, String)> {
        let mut url = self.url("main", file);
        let mut redirects = 0;
        loop {
            let response = self
                .agent
                .get(&url)
                .config()
                .max_redirects(0)
                .build()
                .header("Range", "bytes=0-0")
                .call()
                .map_err(ureq::Error::into_io)?;
            match header(&response, "location") {
                Some(path) if path.starts_with('/') && redirects < MAX_REDIRECTS => {
                    url = format!("{}{path}", self.endpoint);
                    redirects += 1;
                }
                _ => {
                    let linked = response.headers().contains_key("x-linked-etag");
                    let etag = if linked { "x-linked-etag" } else { "etag" };
                    let commit = file_name(&response, "x-repo-commit")?;
                    return Ok((commit, file_name(&response, etag)?));
                }
            }
        }
    }

    /// Brings `partial`, whose lock the caller holds, to the whole file. The
    /// etag of a large file is its SHA-256: only such a file is continued,
    /// since only there a wrong beginning (left by a crash, say) shows, and
    /// is then downloaded anew.
    fn complete(
        &self,
        url: &str,
        partial: &Path,
        etag: &str,
        on_download: &mut dyn FnMut(ModelDownload),
    ) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(partial)?;
        let is_sha256 = etag.len() == 64 && etag.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !is_sha256 {
            file.set_len(0)?;
        }
        loop {
            let start = file.seek(SeekFrom::End(0))?;
            self.transfer(url, &mut file, start, on_download)?;
            file.sync_all()?;
            file.rewind()?;
            if !is_sha256 || sha256(&file)?.eq_ignore_ascii_case(etag) {
                return Ok(());
            }
            file.set_len(0)?;
            if start == 0 {
                return Err(io::Error::other("the file arrived damaged"));
            }
        }
    }

    /// Appends what follows the first `start` bytes to `file`, or replaces
    /// them when the server sends everything.
    fn transfer(
        &self,
        url: &str,
        file: &mut File,
        start: u64,
        on_download: &mut dyn FnMut(ModelDownload),
    ) -> io::Result<()> {
        let range = format!("bytes={start}-");
        let response = match self.agent.get(url).header("Range", range).call() {
            // Nothing follows: the partial file is complete, or too long.
            Err(ureq::Error::StatusCode(416)) if start > 0 => return Ok(()),
            response => response.map_err(ureq::Error::into_io)?,
        };
        let (mut done, total) = match header(&response, "content-range") {
            Some(range) => (start, range.rsplit('/').next().and_then(|n| n.parse().ok())),
            None => {
                file.set_len(0)?;
                file.rewind()?;
                (0, response.body().content_length())
            }
        };
        let total = total.ok_or_else(|| io::Error::other("the server does not tell its size"))?;
        let mut body = response.into_body().into_reader();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            on_download(ModelDownload { done, total });
            let read = body.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])?;
            done += read as u64;
        }
        if done == total {
            Ok(())
        } else {
            let error = format!("the download ended after {done} of {total} bytes");
            Err(io::Error::other(error))
        }
    }
}

/// The client of the downloads. TLS and proxy are ureq's defaults, as with
/// hf-hub's client: rustls, and the proxy of the environment. The sizes and
/// ranges are the file's own only without compression.
fn agent_config(stall: Duration) -> ConfigBuilder<AgentScope> {
    let stall = Some(stall);
    Agent::config_builder()
        .user_agent("claude-history-gui")
        .accept_encoding("identity")
        .timeout_resolve(stall)
        .timeout_connect(stall)
        .timeout_send_request(stall)
        .timeout_recv_response(stall)
        .timeout_per_read(stall)
}

fn header<'a>(response: &'a Response<Body>, name: &str) -> Option<&'a str> {
    response.headers().get(name)?.to_str().ok()
}

/// The header `name`, a commit or an etag, which becomes a file name.
fn file_name(response: &Response<Body>, name: &str) -> io::Result<String> {
    header(response, name)
        .map(|value| value.trim_start_matches("W/").trim_matches('"'))
        .filter(|value| {
            let valid = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
            !value.is_empty() && value.bytes().all(valid)
        })
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other(format!("the server sent no valid {name} header")))
}

/// The SHA-256 of `input` in hexadecimal. No crate the core depends on
/// offers it; it only finds damaged downloads.
fn sha256(input: impl Read) -> io::Result<String> {
    #[rustfmt::skip]
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut compress = |block: &[u8]| {
        let mut w = [0u32; 64];
        for (word, bytes) in w.iter_mut().zip(block.as_chunks().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ (a >> 3);
            let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ (b >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for (k, w) in K.iter().zip(w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(*k)
                .wrapping_add(w);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let t2 = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
            (h, g, f, e) = (g, f, e, d.wrapping_add(t1));
            (d, c, b, a) = (c, b, a, t1.wrapping_add(t2));
        }
        for (sum, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *sum = sum.wrapping_add(value);
        }
    };
    let mut input = BufReader::with_capacity(64 * 1024, input);
    let mut length = 0u64;
    let mut block = Vec::with_capacity(128);
    loop {
        block.clear();
        input.by_ref().take(64).read_to_end(&mut block)?;
        length += block.len() as u64;
        if block.len() < 64 {
            break;
        }
        compress(&block);
    }
    block.push(0x80);
    while block.len() % 64 != 56 {
        block.push(0);
    }
    block.extend((length * 8).to_be_bytes());
    for block in block.as_chunks::<64>().0 {
        compress(block);
    }
    Ok(state.iter().map(|word| format!("{word:08x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io::BufRead;
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    const FILE: &str = "onnx/model.onnx";
    const COMMIT: &str = "c0ffee";
    /// The etag of a file that is not stored as a large one.
    const SMALL: &str = "9bbecc17cabbcbd3112c14d6982b51403b264bfa";

    /// What the hub does with one request for the file's content; without a
    /// plan it answers as it should.
    #[derive(Clone, Copy)]
    enum Plan {
        /// Sends so many bytes, then nothing, and keeps the connection open.
        Stall(usize),
        /// Sends so many bytes and closes the connection.
        Cut(usize),
        IgnoreRange,
        Damage,
        Status(u16),
    }

    /// A Hugging Face hub with one file, on a local port.
    struct Hub {
        address: String,
        content: Vec<u8>,
        etag: String,
        plans: Mutex<VecDeque<Plan>>,
        /// `path range` of every request.
        requests: Mutex<Vec<String>>,
        stalled: Mutex<Vec<TcpStream>>,
    }

    impl Hub {
        /// With the etag of a large file unless `etag` is given.
        fn start(etag: Option<&str>) -> Arc<Self> {
            let content = (0..200_000u32).map(|n| (n % 251) as u8).collect::<Vec<_>>();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let hub = Arc::new(Self {
                address: listener.local_addr().unwrap().to_string(),
                etag: etag.map_or_else(|| sha256(&content[..]).unwrap(), str::to_owned),
                content,
                plans: Mutex::default(),
                requests: Mutex::default(),
                stalled: Mutex::default(),
            });
            let server = hub.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    // A client that gave up is no failure of the hub.
                    let _ = server.answer(stream.unwrap());
                }
            });
            hub
        }

        fn answer(&self, mut stream: TcpStream) -> io::Result<()> {
            let mut lines = BufReader::new(stream.try_clone()?).lines();
            let request = lines.next().unwrap_or(Ok(String::new()))?;
            let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
            let mut range = String::new();
            for line in lines {
                let line = line?.to_ascii_lowercase();
                if line.is_empty() {
                    break;
                }
                assert!(!line.starts_with("authorization"), "{line}");
                if let Some(value) = line.strip_prefix("range: bytes=") {
                    range = value.to_owned();
                }
            }
            self.requests
                .lock()
                .unwrap()
                .push(format!("{path} {range}"));
            let storage = format!("http://{}/storage", self.address);
            match path.as_str() {
                // As the real hub: another spelling of the repository, then
                // the storage, whose own answer lacks the commit.
                "/test/model/resolve/main/onnx/model.onnx" => redirect(
                    &mut stream,
                    "/Test/model/resolve/main/onnx/model.onnx",
                    "etag: \"redirect\"\r\n",
                ),
                "/Test/model/resolve/main/onnx/model.onnx" => redirect(
                    &mut stream,
                    &storage,
                    &format!(
                        "x-repo-commit: {COMMIT}\r\nx-linked-etag: \"{}\"\r\netag: \"other\"\r\n",
                        self.etag
                    ),
                ),
                "/test/model/resolve/c0ffee/onnx/model.onnx" => redirect(&mut stream, &storage, ""),
                "/storage" => self.send(stream, &range),
                _ => respond(&mut stream, "404 Not Found", 0, ""),
            }
        }

        fn send(&self, mut stream: TcpStream, range: &str) -> io::Result<()> {
            let plan = self.plans.lock().unwrap().pop_front();
            let total = self.content.len();
            let from = range.trim_end_matches('-').parse::<usize>().unwrap();
            if let Some(Plan::Status(code)) = plan {
                return respond(&mut stream, &format!("{code} Failed"), 0, "");
            }
            if matches!(plan, Some(Plan::IgnoreRange)) {
                respond(&mut stream, "200 OK", total, "")?;
                return stream.write_all(&self.content);
            }
            if from >= total {
                return respond(&mut stream, "416 Range Not Satisfiable", 0, "");
            }
            let mut rest = self.content[from..].to_vec();
            let range = format!("content-range: bytes {from}-{}/{total}\r\n", total - 1);
            respond(&mut stream, "206 Partial Content", rest.len(), &range)?;
            match plan {
                Some(Plan::Stall(bytes)) => {
                    stream.write_all(&rest[..bytes])?;
                    self.stalled.lock().unwrap().push(stream);
                    return Ok(());
                }
                Some(Plan::Cut(bytes)) => rest.truncate(bytes),
                Some(Plan::Damage) => rest[7] ^= 1,
                _ => {}
            }
            stream.write_all(&rest)
        }

        fn plan(&self, plans: &[Plan]) {
            self.plans.lock().unwrap().extend(plans);
        }

        /// The ranges of the content asked for so far.
        fn ranges(&self) -> Vec<String> {
            let requests = self.requests.lock().unwrap();
            let ranges = requests.iter().filter_map(|r| r.strip_prefix("/storage "));
            ranges.map(str::to_owned).collect()
        }

        /// A source for this hub, without the proxy of the environment.
        fn source(&self, model_dir: &Path, stall: Duration) -> ModelSource {
            ModelSource {
                endpoint: format!("http://{}", self.address),
                agent: agent_config(stall).proxy(None).build().into(),
                stall,
                ..ModelSource::new(model_dir.to_owned(), "test/model".to_owned())
            }
        }

        fn partial(&self, model_dir: &Path) -> PathBuf {
            let blobs = model_dir.join("models--test--model").join("blobs");
            std::fs::create_dir_all(&blobs).unwrap();
            blobs.join(format!("{}.part", self.etag))
        }
    }

    fn respond(stream: &mut TcpStream, status: &str, length: usize, more: &str) -> io::Result<()> {
        write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n{more}\r\n"
        )
    }

    fn redirect(stream: &mut TcpStream, to: &str, more: &str) -> io::Result<()> {
        respond(stream, "302 Found", 0, &format!("location: {to}\r\n{more}"))
    }

    /// Long enough for a busy machine: only a stall lasts so long.
    const PATIENT: Duration = Duration::from_secs(30);

    fn fetch(source: &ModelSource) -> std::result::Result<Vec<u8>, String> {
        match source.fetch(FILE, &mut |_| {}) {
            Ok(path) => Ok(std::fs::read(path).unwrap()),
            Err(error) => Err(error.to_string()),
        }
    }

    #[test]
    fn a_download_ends_in_the_cache_layout_and_reports_its_bytes() {
        for etag in [None, Some(SMALL)] {
            let hub = Hub::start(etag);
            let temp = tempfile::tempdir().unwrap();
            let model_dir = temp.path().join("fastembed");
            // Where hf-hub looks for a token; the hub refuses to get one.
            std::fs::write(temp.path().join("token"), "hf_secret_token").unwrap();
            let source = hub.source(&model_dir, PATIENT);

            let mut seen = Vec::new();
            let path = source.fetch(FILE, &mut |progress| seen.push(progress));
            let path = path.unwrap();

            assert_eq!(std::fs::read(&path).unwrap(), hub.content);
            let found = Cache::new(model_dir.clone()).model("test/model".to_owned());
            assert_eq!(found.get(FILE), Some(path));
            assert!(!hub.partial(&model_dir).exists());
            let total = hub.content.len() as u64;
            assert_eq!(seen[0], ModelDownload { done: 0, total });
            assert_eq!(seen.last(), Some(&ModelDownload { done: total, total }));
            assert!(seen.is_sorted_by_key(|progress| progress.done));

            // The next fetch finds it without a request.
            let requests = hub.requests.lock().unwrap().len();
            assert_eq!(fetch(&source), Ok(hub.content.clone()));
            assert_eq!(hub.requests.lock().unwrap().len(), requests);
        }
    }

    #[test]
    fn the_model_comes_from_the_public_endpoint() {
        let source = ModelSource::new(PathBuf::from("unused"), "test/model".to_owned());
        assert_eq!(
            source.url("main", FILE),
            "https://huggingface.co/test/model/resolve/main/onnx/model.onnx"
        );
    }

    #[test]
    fn a_silent_server_fails_the_attempt_and_the_next_one_continues() {
        let hub = Hub::start(None);
        hub.plan(&[Plan::Stall(1000)]);
        let temp = tempfile::tempdir().unwrap();
        let error = fetch(&hub.source(temp.path(), Duration::from_secs(2))).unwrap_err();
        assert!(error.contains("Failed to retrieve onnx/model.onnx"));
        assert!(error.contains("stalled"), "{error}");

        // The connection is still open, and nothing holds the lock.
        assert_eq!(hub.stalled.lock().unwrap().len(), 1);
        let mut source = hub.source(temp.path(), PATIENT);
        source.lock_wait = Duration::ZERO;
        let mut first = None;
        source
            .fetch(FILE, &mut |progress| {
                first.get_or_insert(progress.done);
            })
            .unwrap();
        assert_eq!(first, Some(1000), "the part already there is reported");
        assert_eq!(fetch(&source), Ok(hub.content.clone()));
        assert_eq!(hub.ranges(), ["0-", "1000-"]);
    }

    #[test]
    fn a_download_that_breaks_off_is_continued_only_when_it_can_be_checked() {
        for (etag, second) in [(None, "500-"), (Some(SMALL), "0-")] {
            let hub = Hub::start(etag);
            hub.plan(&[Plan::Cut(500), Plan::Status(503)]);
            let temp = tempfile::tempdir().unwrap();
            let source = hub.source(temp.path(), PATIENT);
            assert!(fetch(&source).is_err());
            let error = fetch(&source).unwrap_err();
            assert!(error.contains("503"), "{error}");
            assert_eq!(fetch(&source), Ok(hub.content.clone()));
            assert_eq!(hub.ranges(), ["0-", second, second]);
        }
    }

    #[test]
    fn whatever_an_earlier_attempt_left_the_file_is_right_in_the_end() {
        type Left = dyn Fn(&Hub) -> Vec<u8>;
        let cases: [(&str, &Left, &[Plan], &[&str]); 5] = [
            (
                "range ignored",
                &|hub| hub.content[..900].to_vec(),
                &[Plan::IgnoreRange],
                &["900-"],
            ),
            ("complete", &|hub| hub.content.clone(), &[], &["200000-"]),
            (
                "too long",
                &|hub| [hub.content.as_slice(), b"more"].concat(),
                &[],
                &["200004-", "0-"],
            ),
            (
                "wrong, as after a crash",
                &|_| vec![0; 900],
                &[],
                &["900-", "0-"],
            ),
            (
                "wrong and as long as the file",
                &|hub| vec![0; hub.content.len()],
                &[],
                &["200000-", "0-"],
            ),
        ];
        for (name, left, plans, ranges) in cases {
            let hub = Hub::start(None);
            hub.plan(plans);
            let temp = tempfile::tempdir().unwrap();
            std::fs::write(hub.partial(temp.path()), left(&hub)).unwrap();
            let read = fetch(&hub.source(temp.path(), PATIENT));
            assert!(read == Ok(hub.content.clone()), "{name}");
            assert_eq!(hub.ranges(), ranges, "{name}");
        }
    }

    #[test]
    fn a_damaged_file_is_not_kept() {
        let hub = Hub::start(None);
        hub.plan(&[Plan::Damage]);
        let temp = tempfile::tempdir().unwrap();
        let source = hub.source(temp.path(), PATIENT);
        let error = fetch(&source).unwrap_err();
        assert!(error.contains("damaged"), "{error}");
        assert_eq!(fetch(&source), Ok(hub.content.clone()));
        assert_eq!(hub.ranges(), ["0-", "0-"]);
    }

    #[test]
    fn two_attempts_at_once_download_the_file_once() {
        let hub = Hub::start(None);
        let temp = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            let attempts = [(); 2].map(|()| {
                let mut source = hub.source(temp.path(), PATIENT);
                source.lock_wait = PATIENT;
                scope.spawn(move || fetch(&source))
            });
            for attempt in attempts {
                assert!(attempt.join().unwrap() == Ok(hub.content.clone()));
            }
        });
        assert_eq!(hub.ranges(), ["0-"]);
    }

    #[test]
    fn a_partial_file_is_left_alone_while_another_process_holds_its_lock() {
        let hub = Hub::start(None);
        let temp = tempfile::tempdir().unwrap();
        let partial = hub.partial(temp.path());
        std::fs::write(&partial, "theirs").unwrap();
        // hf-hub's lock: `flock` / `LockFileEx` on the whole file, as std's.
        let theirs = File::create(partial.with_extension("lock")).unwrap();
        theirs.try_lock().unwrap();
        let mut source = hub.source(temp.path(), PATIENT);
        source.lock_wait = Duration::from_millis(50);
        let error = fetch(&source).unwrap_err();
        assert!(error.contains("another process"), "{error}");
        assert_eq!(std::fs::read(&partial).unwrap(), b"theirs");
        drop(theirs);
        assert_eq!(fetch(&source), Ok(hub.content.clone()));
    }

    #[test]
    fn an_etag_that_is_no_file_name_is_refused() {
        for etag in ["../../escape", "a.b", ""] {
            let hub = Hub::start(Some(etag));
            let temp = tempfile::tempdir().unwrap();
            let error = fetch(&hub.source(temp.path(), PATIENT)).unwrap_err();
            assert!(error.contains("no valid x-linked-etag"), "{error}");
            assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn sha256_matches_the_published_test_vectors() {
        let cases: [(&[u8], &str); 4] = [
            (
                b"",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            // The length no longer fits into the last block.
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (
                &[b'a'; 1_000_000],
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(sha256(input).unwrap(), expected);
        }
    }
}
