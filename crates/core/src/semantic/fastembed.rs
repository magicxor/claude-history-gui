//! The fastembed embedder (upstream `semantic/fastembed.rs`).
//!
//! Differences from upstream:
//!
//! * The model is loaded from a directory the caller passes
//!   ([`FastembedEmbedder::new_in`], normally
//!   [`crate::env::HistoryEnv::semantic_model_dir`]), fetched with hf-hub
//!   directly (see `new_in`), and refused in tests and `hermetic` builds
//!   ([`HERMETIC_REFUSAL`]).
//! * [`EmbedPriority`] (upstream 8322afe, 9ee0a03) sizes the inference
//!   threads and, as upstream, a process whose first embedder is a
//!   background one runs ONNX Runtime's inference threads in one global pool
//!   whose threads lower their own priority (`init_onnx_runtime`).
//!   Upstream's `new_quiet(Background)` also lowered the scheduling priority
//!   of the thread making the embedder, which takes part in inference; the
//!   GUI's one shared model may be made on the agent worker or a Tools
//!   thread, so the semantic worker lowers its own thread instead
//!   ([`lower_background_thread_priority`]), and so do the store's
//!   reconcile and scan pools (upstream ran reconcile in a child process at
//!   nice 10).
//!   Lowering also covers Windows (`THREAD_PRIORITY_BELOW_NORMAL`), which
//!   upstream left out; the worker and reconcile threads skip it in tests
//!   and `hermetic` builds (which never load the model).
//! * ONNX Runtime's background threads (`BackgroundThreads`) get an 8 MiB
//!   stack, and on Windows their join waits for the thread handle rather
//!   than using std's join, which panics, aborting the process, for a
//!   thread Windows ended before a pool is torn down at exit (ort
//!   2.0.0-rc.13 released the environment then; since rc.15 the environment
//!   lives as long as the process, see `init_onnx_runtime`).
//! * [`verify_onnx_runtime`] (the release self-test) sets ONNX Runtime up
//!   for background embedding, as the GUI's shared embedder does.
//! * [`FastembedEmbedder::new_reporting`] reports the bytes of the model
//!   download ([`ModelDownload`]). Every download gives up when no bytes
//!   arrive for [`DOWNLOAD_STALL`] (hf-hub's client has no read timeout) and
//!   discards a partial file the server cannot continue, which would fail
//!   every later attempt.

use crate::error::{AppError, Result};
use crate::semantic::embed::SemanticEmbedder;
use crate::semantic::types::MODEL_BATCH_SIZE;
use fastembed::{
    AutoDevicePolicy, EmbeddingModel, InitOptionsUserDefined, TextEmbedding, TokenizerFiles,
    UserDefinedEmbeddingModel,
};
use hf_hub::Cache;
use hf_hub::api::sync::{ApiBuilder, ApiError};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::Duration;

/// The embedding model: snowflake-arctic-embed-xs (6 layers, 384 dims,
/// 512-token window; upstream 2e618bd, replacing bge-small-en-v1.5).
const MODEL: EmbeddingModel = EmbeddingModel::SnowflakeArcticEmbedXS;
/// The Hugging Face endpoint. fastembed honored `HF_ENDPOINT`; core does
/// not read the process environment outside [`crate::env::HistoryEnv`].
const HF_ENDPOINT: &str = "https://huggingface.co";

/// How long a download may go without receiving a byte before it fails.
const DOWNLOAD_STALL: Duration = Duration::from_secs(60);

/// Progress of a model file being downloaded, in bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModelDownload {
    pub done: u64,
    pub total: u64,
}

pub struct FastembedEmbedder {
    model: TextEmbedding,
}

/// How much of the machine embedding may use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmbedPriority {
    /// A command the person is waiting on: every core.
    Foreground,
    /// Indexing behind the list: half the cores at a lower scheduling
    /// priority (the inference threads, and the semantic worker's own
    /// thread; see the module notes), so the list and lexical search stay
    /// responsive.
    Background,
}

impl EmbedPriority {
    fn threads(self) -> usize {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        match self {
            Self::Foreground => cores,
            Self::Background => (cores / 2).max(1),
        }
    }
}

impl FastembedEmbedder {
    /// Load (downloading on first use) the snowflake-arctic-embed-xs model into `model_dir`
    /// (normally [`crate::env::HistoryEnv::semantic_model_dir`]).
    ///
    /// The files are fetched with hf-hub directly instead of fastembed's
    /// `TextEmbedding::try_new`, which let `HF_HOME` relocate the model
    /// (so `clear_semantic_cache` missed it), honored `HF_ENDPOINT`, read
    /// the real `~/.cache/huggingface/token` (sending it as a bearer token)
    /// and panicked without a home directory. The cache layout under
    /// `model_dir` (`models--snowflake--snowflake-arctic-embed-xs/...`) is fastembed's,
    /// so a pre-downloaded model is reused; the model is built exactly as
    /// `try_new` builds it (same files, pooling, quantization and output).
    ///
    /// GUI callers must pass `show_download_progress = false`: `true` makes
    /// hf-hub draw an indicatif progress bar on stderr (upstream CLI only).
    /// `priority` sizes the inference thread pool, and the first embedder of
    /// the process sets ONNX Runtime up for its priority (upstream 9ee0a03):
    /// with `Background`, one global pool of half the cores at a lower
    /// scheduling priority, which every later embedder of the process
    /// shares. It never changes the calling thread's scheduling priority
    /// (see the module notes).
    ///
    /// Guard rail (K13): in this crate's tests and in every `hermetic` build
    /// (the GUI's tests) it fails with [`HERMETIC_REFUSAL`] before touching
    /// `model_dir` or the network, also when a caller bypasses the default
    /// embedder factories.
    pub fn new_in(
        model_dir: PathBuf,
        show_download_progress: bool,
        priority: EmbedPriority,
    ) -> Result<Self> {
        refuse_in_hermetic_builds()?;
        Self::load_in(model_dir, show_download_progress, priority, &mut |_| {})
    }

    /// [`FastembedEmbedder::new_in`], quiet, calling `on_download` on this
    /// thread as the bytes of the model arrive (never when it is already in
    /// `model_dir`). The four small tokenizer files are not reported.
    pub fn new_reporting(
        model_dir: PathBuf,
        priority: EmbedPriority,
        on_download: &mut dyn FnMut(ModelDownload),
    ) -> Result<Self> {
        refuse_in_hermetic_builds()?;
        Self::load_in(model_dir, false, priority, on_download)
    }

    /// The loader behind [`FastembedEmbedder::new_in`], without its guard.
    fn load_in(
        model_dir: PathBuf,
        show_download_progress: bool,
        priority: EmbedPriority,
        on_download: &mut dyn FnMut(ModelDownload),
    ) -> Result<Self> {
        let environment = init_onnx_runtime(priority)?;
        let info = TextEmbedding::get_model_info(&MODEL).map_err(to_config_error)?;
        if !info.additional_files.is_empty() {
            // External weight files must sit next to an on-disk model; the
            // in-memory session below cannot load them.
            return Err(AppError::ConfigError(format!(
                "{MODEL:?} needs external model files, which are not supported"
            )));
        }
        let source = ModelSource {
            model_dir: model_dir.clone(),
            model_code: info.model_code.clone(),
            show_download_progress,
        };
        let files = read_model_files(&source, &info.model_file, on_download)?;
        let mut user_defined = UserDefinedEmbeddingModel::new(files.onnx, files.tokenizer)
            .with_quantization(TextEmbedding::get_quantization_mode(&MODEL));
        user_defined.pooling = TextEmbedding::get_default_pooling_method(&MODEL);
        user_defined.output_key = info.output_key.clone();
        let model = TextEmbedding::try_new_from_user_defined(
            user_defined,
            InitOptionsUserDefined::new()
                .with_environment(environment)
                .with_intra_threads(priority.threads())
                // Since ort 2.0.0-rc.15 a session selects an execution
                // provider for the machine's devices by default
                // (`MaxEfficiency`: CoreML on macOS, an NPU's provider
                // where there is one). The model keeps running on the CPU
                // provider, as before that default: the thread counts and
                // the background pool are sized for it, cached embeddings
                // stay comparable between machines, and DirectML stays
                // unloaded (it is delay-loaded, DESIGN §16.4).
                .with_auto_device(AutoDevicePolicy::PreferCPU),
        )
        .map_err(to_config_error)?;
        crate::semantic::cache::remove_superseded_models(&model_dir);
        Ok(Self { model })
    }
}

/// The production embedder in `model_dir`, quiet (no hf-hub progress bar
/// on stderr). Every default embedder (semantic worker, agent service,
/// semantic operations) goes through here, so in tests and `hermetic`
/// builds it refuses like [`FastembedEmbedder::new_in`]. Upstream's
/// `new_quiet(priority)`, without lowering the calling thread's priority.
pub(crate) fn quiet_embedder_in(
    model_dir: PathBuf,
    priority: EmbedPriority,
) -> Result<Box<dyn crate::semantic::embed::SemanticEmbedder>> {
    Ok(Box::new(FastembedEmbedder::new_in(
        model_dir, false, priority,
    )?))
}

/// The error of [`FastembedEmbedder::new_in`] in tests and `hermetic`
/// builds.
pub const HERMETIC_REFUSAL: &str =
    "tests must inject a semantic embedder factory; the real model is never loaded in tests";

#[cfg(not(any(test, feature = "hermetic")))]
fn refuse_in_hermetic_builds() -> Result<()> {
    Ok(())
}

/// Guard rail: tests (and every `hermetic` build) must inject an embedder,
/// so no test loads (or downloads) the real model.
#[cfg(any(test, feature = "hermetic"))]
fn refuse_in_hermetic_builds() -> Result<()> {
    Err(AppError::ConfigError(HERMETIC_REFUSAL.to_string()))
}

/// The real model despite the guard, only for the opt-in network tests
/// (`#[ignore]` plus `CLAUDE_HISTORY_NETWORK_TESTS=1`).
#[cfg(test)]
pub(crate) fn real_model_for_network_test(model_dir: PathBuf) -> Result<FastembedEmbedder> {
    FastembedEmbedder::load_in(model_dir, false, EmbedPriority::Background, &mut |_| {})
}

/// The hf-hub API over the cache in `model_dir` only: the fixed public
/// endpoint and no token (`with_token(None)` drops the token `from_cache`
/// looks for beside `model_dir`, inside core's own cache namespace).
fn model_api_builder(model_dir: PathBuf, show_download_progress: bool) -> ApiBuilder {
    ApiBuilder::from_cache(Cache::new(model_dir))
        .with_token(None)
        .with_endpoint(HF_ENDPOINT.to_string())
        .with_progress(show_download_progress)
}

struct ModelFiles {
    onnx: Vec<u8>,
    tokenizer: TokenizerFiles,
}

/// Where the model's files come from.
#[derive(Clone)]
struct ModelSource {
    model_dir: PathBuf,
    model_code: String,
    show_download_progress: bool,
}

impl ModelSource {
    /// The path of `file` in the model directory, downloading it when it is
    /// not there.
    fn fetch(&self, file: &str, on_download: &mut dyn FnMut(ModelDownload)) -> Result<PathBuf> {
        let cache = Cache::new(self.model_dir.clone()).model(self.model_code.clone());
        if let Some(path) = cache.get(file) {
            return Ok(path);
        }
        let failed =
            |error: String| AppError::ConfigError(format!("Failed to retrieve {file}: {error}"));
        match self.download(file, on_download) {
            Err(DownloadError::CannotContinue(_)) => {
                remove_partial_files(&self.repo_dir());
                self.download(file, on_download)
            }
            other => other,
        }
        .map_err(|error| failed(error.to_string()))
    }

    fn repo_dir(&self) -> PathBuf {
        let name = format!("models--{}", self.model_code.replace('/', "--"));
        self.model_dir.join(name)
    }

    /// Downloads `file` on a thread of its own, so that a connection that
    /// hangs does not hold the caller: the thread is then left to end on
    /// its own, keeping hf-hub's lock on the file until it does.
    fn download(
        &self,
        file: &str,
        on_download: &mut dyn FnMut(ModelDownload),
    ) -> std::result::Result<PathBuf, DownloadError> {
        let (events, received) = mpsc::channel();
        let (source, name) = (self.clone(), file.to_owned());
        std::thread::Builder::new()
            .name("semantic-download".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let progress = DownloadReporter {
                    events: events.clone(),
                    state: ModelDownload { done: 0, total: 0 },
                };
                let done = source.run_download(&name, progress);
                let _ = events.send(DownloadEvent::Done(done));
            })
            .map_err(|error| DownloadError::Failed(error.to_string()))?;
        wait_for_download(&received, DOWNLOAD_STALL, on_download)
    }

    fn run_download(
        &self,
        file: &str,
        progress: DownloadReporter,
    ) -> std::result::Result<PathBuf, DownloadError> {
        let repo = model_api_builder(self.model_dir.clone(), self.show_download_progress)
            .build()
            .map_err(DownloadError::from)?
            .model(self.model_code.clone());
        let path = if self.show_download_progress {
            repo.download(file)
        } else {
            repo.download_with_progress(file, progress)
        };
        path.map_err(DownloadError::from)
    }
}

#[derive(Debug)]
enum DownloadError {
    /// The partial file of an earlier attempt cannot be continued.
    CannotContinue(String),
    Failed(String),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CannotContinue(error) | Self::Failed(error) => f.write_str(error),
        }
    }
}

impl From<ApiError> for DownloadError {
    fn from(error: ApiError) -> Self {
        let text = error.to_string();
        let cannot_continue = match &error {
            ApiError::InvalidResume => true,
            // The partial file is already as long as the whole one (the
            // process ended before hf-hub renamed it).
            ApiError::RequestError(error) => {
                matches!(**error, ureq::Error::StatusCode(416))
            }
            _ => false,
        };
        if cannot_continue {
            Self::CannotContinue(text)
        } else {
            Self::Failed(text)
        }
    }
}

enum DownloadEvent {
    Progress(ModelDownload),
    Done(std::result::Result<PathBuf, DownloadError>),
}

/// Sends what hf-hub reports to the thread waiting for the download.
struct DownloadReporter {
    events: mpsc::Sender<DownloadEvent>,
    state: ModelDownload,
}

impl hf_hub::api::Progress for DownloadReporter {
    fn init(&mut self, size: usize, _filename: &str) {
        self.state = ModelDownload {
            done: 0,
            total: size as u64,
        };
        let _ = self.events.send(DownloadEvent::Progress(self.state));
    }

    fn update(&mut self, size: usize) {
        self.state.done += size as u64;
        let _ = self.events.send(DownloadEvent::Progress(self.state));
    }

    fn finish(&mut self) {}
}

/// Forwards the progress of a download until it ends, or fails when nothing
/// arrives for `stall`.
fn wait_for_download(
    events: &mpsc::Receiver<DownloadEvent>,
    stall: Duration,
    on_download: &mut dyn FnMut(ModelDownload),
) -> std::result::Result<PathBuf, DownloadError> {
    loop {
        match events.recv_timeout(stall) {
            Ok(DownloadEvent::Progress(progress)) => on_download(progress),
            Ok(DownloadEvent::Done(result)) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(DownloadError::Failed(format!(
                    "the download stalled (no data for {} s)",
                    stall.as_secs()
                )));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(DownloadError::Failed("the download was interrupted".into()));
            }
        }
    }
}

/// Removes the partial downloads (`blobs/*.part`) of a model repository.
fn remove_partial_files(repo_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(repo_dir.join("blobs")) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.path().extension().is_some_and(|ext| ext == "part") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The files `TextEmbedding::try_new` reads (the model and the four
/// tokenizer files), from the cache or downloaded into it. Only the model's
/// download is reported.
fn read_model_files(
    source: &ModelSource,
    model_file: &str,
    on_download: &mut dyn FnMut(ModelDownload),
) -> Result<ModelFiles> {
    let onnx = std::fs::read(source.fetch(model_file, on_download)?)?;
    let read =
        |file: &str| -> Result<Vec<u8>> { Ok(std::fs::read(source.fetch(file, &mut |_| {})?)?) };
    Ok(ModelFiles {
        onnx,
        tokenizer: TokenizerFiles {
            tokenizer_file: read("tokenizer.json")?,
            config_file: read("config.json")?,
            special_tokens_map_file: read("special_tokens_map.json")?,
            tokenizer_config_file: read("tokenizer_config.json")?,
        },
    })
}

impl SemanticEmbedder for FastembedEmbedder {
    /// Embeds `passages` in small batches of similar length: a batch is
    /// padded to its longest passage, so mixing lengths wastes inference on
    /// padding, and small batches keep the activation memory small.
    fn embed_passages(&mut self, passages: &[String]) -> Result<Vec<Vec<f32>>> {
        let order = length_order(passages);
        let sorted = order
            .iter()
            .map(|&index| passages[index].as_str())
            .collect::<Vec<_>>();
        let embeddings = self
            .model
            .embed(prefixed_passages(&sorted), Some(MODEL_BATCH_SIZE))
            .map_err(to_config_error)?;
        Ok(unsort(&order, embeddings))
    }

    fn embed_query(&mut self, query: &str) -> Result<Option<Vec<f32>>> {
        let embeddings = self
            .model
            .embed(vec![prefixed_query(query)], Some(MODEL_BATCH_SIZE))
            .map_err(to_config_error)?;
        Ok(embeddings.first().cloned())
    }
}

/// Indices of `passages` from shortest to longest.
fn length_order(passages: &[String]) -> Vec<usize> {
    let mut order = (0..passages.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| passages[index].len());
    order
}

/// Puts `values`, computed for the passages in `order`, back in passage
/// order.
fn unsort<T: Default>(order: &[usize], values: Vec<T>) -> Vec<T> {
    let mut out = (0..values.len()).map(|_| T::default()).collect::<Vec<_>>();
    for (&index, value) in order.iter().zip(values) {
        out[index] = value;
    }
    out
}

/// Lowers the calling thread's scheduling priority for background work
/// (the semantic worker, the store's reconcile and scan pools), with
/// [`lower_current_thread_priority`].
///
/// Guard rail: in this crate's tests and in `hermetic` builds (the GUI's
/// tests) the thread keeps its priority. A worker below the test threads'
/// priority could wait seconds for a core on a busy machine and make
/// timing-bound tests flaky; upstream's tests never lowered one either
/// (only the real embedder's constructor did).
pub(crate) fn lower_background_thread_priority() {
    if !cfg!(any(test, feature = "hermetic")) {
        lower_current_thread_priority();
    }
}

/// Lowers the scheduling priority of the calling thread: the utility QoS
/// class on macOS, nice 10 on Linux, and (fork) `THREAD_PRIORITY_BELOW_NORMAL`
/// on Windows. Threads the calling thread creates afterwards inherit it on
/// Linux only, so ONNX Runtime's background threads lower their own
/// ([`BackgroundThreads`]).
fn lower_current_thread_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes only the calling thread's QoS class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    #[cfg(target_os = "linux")]
    // SAFETY: changes only the calling thread's nice value; Linux applies
    // PRIO_PROCESS with a thread id to that thread alone.
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 10);
    }
    #[cfg(windows)]
    // SAFETY: `GetCurrentThread` is the calling thread's pseudo handle, so
    // only that thread's priority changes. Below normal, not
    // THREAD_MODE_BACKGROUND_BEGIN, which would also lower the priority of
    // the thread's file I/O (the embedding cache writes).
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// The query instruction snowflake-arctic-embed was trained with; passages
/// take none.
pub fn prefixed_query(query: &str) -> String {
    format!("Represent this sentence for searching relevant passages: {query}")
}

pub fn prefixed_passages(passages: &[&str]) -> Vec<String> {
    passages
        .iter()
        .map(|passage| (*passage).to_owned())
        .collect()
}

/// Sets up the ONNX Runtime environment, once per process, for embedders of
/// `priority`; later embedders share it. ort (2.0.0-rc.15) allows one
/// environment per process and keeps only a weak reference to it, so the
/// handle lives here for the life of the process and every embedder's
/// session is built in it (fastembed would otherwise try to build an
/// environment of its own, without the background thread pool, and fail).
fn init_onnx_runtime(priority: EmbedPriority) -> Result<ort::environment::Environment> {
    static INIT: OnceLock<std::result::Result<ort::environment::Environment, String>> =
        OnceLock::new();
    match INIT.get_or_init(|| initialize_onnx_runtime(priority)) {
        Ok(environment) => Ok(environment.clone()),
        Err(message) => Err(AppError::ConfigError(message.clone())),
    }
}

fn initialize_onnx_runtime(
    priority: EmbedPriority,
) -> std::result::Result<ort::environment::Environment, String> {
    #[cfg(feature = "release-dynamic-ort")]
    let builder = bundled_onnx_runtime()?;
    #[cfg(not(feature = "release-dynamic-ort"))]
    let builder = ort::init();
    let builder = match priority {
        EmbedPriority::Foreground => builder,
        EmbedPriority::Background => builder.with_global_thread_pool(
            background_thread_pool(priority.threads())
                .map_err(|error| format!("Failed to configure ONNX Runtime threads: {error}"))?,
        ),
    };
    builder
        .build()
        .map_err(|error| format!("Failed to initialize ONNX Runtime: {error}"))
}

/// A pool of `threads` inference threads at background priority, which
/// sessions use instead of creating their own. Its threads sleep rather
/// than spin when out of work, since background embedding comes in bursts.
fn background_thread_pool(
    threads: usize,
) -> ort::Result<ort::environment::GlobalThreadPoolOptions> {
    ort::environment::GlobalThreadPoolOptions::default()
        .with_intra_threads(threads)?
        .with_inter_threads(1)?
        .with_spin_control(false)?
        .with_thread_manager(BackgroundThreads)
}

/// Spawns ONNX Runtime's threads with lowered scheduling priority. Threads
/// it creates do not inherit the QoS class of the thread creating them on
/// macOS, so each lowers its own. Fork: nor the priority on Windows, where
/// [`lower_current_thread_priority`] sets below normal; it is called
/// directly, not through [`lower_background_thread_priority`], since tests
/// never load the model.
struct BackgroundThreads;

impl ort::environment::ThreadManager for BackgroundThreads {
    type Thread = std::thread::JoinHandle<()>;

    fn create(&self, work: impl FnOnce() + Send + 'static) -> ort::Result<Self::Thread> {
        std::thread::Builder::new()
            .name("semantic-embed".to_string())
            // Fork: the 8 MiB of every named thread (DESIGN §7.5); ONNX
            // Runtime's own threads got the executable's default, which is
            // 8 MB in the GUI on Windows.
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                lower_current_thread_priority();
                work();
            })
            .map_err(|error| ort::Error::new(error.to_string()))
    }

    #[cfg(not(windows))]
    fn join(thread: Self::Thread) -> ort::Result<()> {
        let _ = thread.join();
        Ok(())
    }

    /// Fork: a pool that is torn down while the process exits (ort
    /// 2.0.0-rc.13 released the environment then; rc.15 does not, and this
    /// module keeps the environment for the life of the process) is joined
    /// after Windows has ended every other thread. Joining such a thread
    /// through std panics (its result never arrived), and a panic in ONNX
    /// Runtime's callback aborts the exiting process, so this waits for the
    /// thread's handle instead and then lets it go.
    #[cfg(windows)]
    fn join(thread: Self::Thread) -> ort::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
        // SAFETY: the handle belongs to `thread`, which keeps it open until
        // it is dropped after the wait.
        unsafe {
            WaitForSingleObject(thread.as_raw_handle(), INFINITE);
        }
        drop(thread);
        Ok(())
    }
}

#[cfg(feature = "release-dynamic-ort")]
fn bundled_onnx_runtime() -> std::result::Result<ort::environment::EnvironmentBuilder, String> {
    let path = bundled_onnx_runtime_path().ok_or_else(missing_runtime_message)?;
    ort::init_from(&path).map_err(|error| {
        format!(
            "Failed to load bundled ONNX Runtime from {}: {error}",
            path.display()
        )
    })
}

#[cfg(feature = "release-dynamic-ort")]
fn missing_runtime_message() -> String {
    format!(
        "Bundled ONNX Runtime library was not found beside the executable; expected a compatible {}",
        runtime_library_name()
    )
}

#[cfg(feature = "release-dynamic-ort")]
fn bundled_onnx_runtime_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    bundled_onnx_runtime_path_in_dir(exe.parent()?)
}

#[cfg(feature = "release-dynamic-ort")]
fn bundled_onnx_runtime_path_in_dir(dir: &Path) -> Option<PathBuf> {
    onnx_runtime_candidates(dir)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

#[cfg(feature = "release-dynamic-ort")]
fn onnx_runtime_candidates(dir: &Path) -> Vec<PathBuf> {
    let name = runtime_library_name();
    let lib_dir = dir.join("lib");
    let mut candidates = vec![dir.join(name), lib_dir.join(name)];

    for library_dir in [dir, lib_dir.as_path()] {
        let Ok(entries) = std::fs::read_dir(library_dir) else {
            continue;
        };
        let mut versioned = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| is_versioned_runtime_name(path, name))
            .collect::<Vec<_>>();
        versioned.sort();
        candidates.extend(versioned);
    }
    candidates
}

#[cfg(feature = "release-dynamic-ort")]
fn runtime_library_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "libonnxruntime.dylib",
        "windows" => "onnxruntime.dll",
        _ => "libonnxruntime.so",
    }
}

#[cfg(feature = "release-dynamic-ort")]
fn is_versioned_runtime_name(path: &Path, unversioned_name: &str) -> bool {
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    match unversioned_name {
        "libonnxruntime.dylib" => {
            file_name.starts_with("libonnxruntime.")
                && file_name.ends_with(".dylib")
                && file_name != unversioned_name
        }
        "onnxruntime.dll" => false,
        _ => file_name.starts_with("libonnxruntime.so.") && file_name != unversioned_name,
    }
}

/// Set ONNX Runtime up now as the GUI's shared embedder does
/// ([`EmbedPriority::Background`]): with the `release-dynamic-ort` feature
/// this loads the bundled library and configures the background thread pool
/// through it. Release verify steps call this, so a missing or incompatible
/// library fails before the first semantic search does. It decides the
/// process's ONNX Runtime environment, so only a process that exits
/// afterwards (the self-test) or embeds in the background may call it.
pub fn verify_onnx_runtime() -> Result<()> {
    init_onnx_runtime(EmbedPriority::Background).map(|_| ())
}

fn to_config_error(err: impl std::fmt::Display) -> AppError {
    AppError::ConfigError(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_query_for_fastembed() {
        assert_eq!(
            prefixed_query("rust cache"),
            "Represent this sentence for searching relevant passages: rust cache"
        );
    }

    #[test]
    fn new_in_refuses_in_tests_before_touching_the_model_dir() {
        // K13: the GUI loads its shared embedder with exactly this call
        // (DESIGN §7.6); a test that reaches it must not download.
        let temp = tempfile::tempdir().unwrap();
        let model_dir = temp.path().join("semantic").join("fastembed");
        for priority in [EmbedPriority::Foreground, EmbedPriority::Background] {
            for progress in [false, true] {
                let error = match FastembedEmbedder::new_in(model_dir.clone(), progress, priority) {
                    Ok(_) => panic!("the real model must not load in tests"),
                    Err(error) => error.to_string(),
                };
                assert!(error.contains(HERMETIC_REFUSAL), "{error}");
            }
            let error = match quiet_embedder_in(model_dir.clone(), priority) {
                Ok(_) => panic!("the real model must not load in tests"),
                Err(error) => error.to_string(),
            };
            assert!(error.contains(HERMETIC_REFUSAL), "{error}");
        }
        assert!(!temp.path().join("semantic").exists(), "nothing created");
    }

    #[test]
    fn leaves_passages_unprefixed_for_fastembed() {
        assert_eq!(
            prefixed_passages(&["one", "two"]),
            vec!["one".to_string(), "two".to_string()]
        );
    }

    #[test]
    fn length_order_round_trips() {
        let passages = vec!["ccc".to_string(), "a".to_string(), "bb".to_string()];
        let order = length_order(&passages);
        assert_eq!(order, vec![1, 2, 0]);
        let computed = order.iter().map(|&index| passages[index].len()).collect();
        assert_eq!(unsort(&order, computed), vec![3, 1, 2]);
    }

    #[test]
    fn background_embedding_uses_half_the_cores() {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        assert_eq!(EmbedPriority::Foreground.threads(), cores);
        assert_eq!(EmbedPriority::Background.threads(), (cores / 2).max(1));
    }

    /// The calling thread's scheduling priority as the OS reports it: its
    /// nice value.
    #[cfg(target_os = "linux")]
    fn current_thread_priority() -> i32 {
        // SAFETY: reads the calling thread's nice value.
        unsafe {
            let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
            libc::getpriority(libc::PRIO_PROCESS, tid)
        }
    }

    /// The calling thread's scheduling priority as the OS reports it.
    #[cfg(windows)]
    fn current_thread_priority() -> i32 {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};
        // SAFETY: reads the calling thread's priority through its pseudo
        // handle.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    /// Not read on other systems.
    #[cfg(not(any(target_os = "linux", windows)))]
    fn current_thread_priority() -> i32 {
        0
    }

    /// Fork: the helper lowers only the calling thread, on Windows too. It
    /// is called directly: the background call sites skip it in tests.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn lowering_the_priority_changes_only_the_calling_thread() {
        let before = current_thread_priority();
        let lowered = std::thread::spawn(|| {
            lower_current_thread_priority();
            current_thread_priority()
        })
        .join()
        .unwrap();
        #[cfg(target_os = "linux")]
        assert!(lowered >= 10, "nice {lowered}");
        #[cfg(windows)]
        assert_eq!(
            lowered,
            windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL
        );
        assert_eq!(
            current_thread_priority(),
            before,
            "this thread is unchanged"
        );
    }

    #[test]
    fn background_threads_keep_their_priority_in_tests() {
        let (before, after) = std::thread::spawn(|| {
            let before = current_thread_priority();
            lower_background_thread_priority();
            (before, current_thread_priority())
        })
        .join()
        .unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn model_api_uses_only_the_model_dir_cache_the_public_endpoint_and_no_token() {
        // fastembed's try_new read HF_HOME / HF_ENDPOINT and the real
        // ~/.cache/huggingface/token. The builder must not depend on any of
        // them; even a token placed where hf-hub looks for one beside the
        // cache is ignored.
        let temp = tempfile::tempdir().unwrap();
        let semantic = temp.path().join("semantic");
        let model_dir = semantic.join("fastembed");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::write(semantic.join("token"), "hf_secret_token").unwrap();

        let debug = format!("{:?}", model_api_builder(model_dir.clone(), false));

        assert!(debug.contains("token: None"), "{debug}");
        assert!(!debug.contains("hf_secret_token"), "{debug}");
        assert!(debug.contains(&format!("path: {model_dir:?}")), "{debug}");
        assert!(
            debug.contains("endpoint: \"https://huggingface.co\""),
            "{debug}"
        );
        assert!(debug.contains("progress: false"), "{debug}");
    }

    #[test]
    fn model_files_are_read_from_the_model_dir_cache_layout() {
        // The layout fastembed's try_new used under `with_cache_dir`, so a
        // model downloaded before keeps being used (no network here: every
        // file is a cache hit).
        let temp = tempfile::tempdir().unwrap();
        let model_dir = temp.path().join("fastembed");
        let info = TextEmbedding::get_model_info(&MODEL).unwrap();
        let repo_dir = model_dir.join(format!("models--{}", info.model_code.replace('/', "--")));
        assert!(repo_dir.ends_with("models--snowflake--snowflake-arctic-embed-xs"));
        std::fs::create_dir_all(repo_dir.join("refs")).unwrap();
        std::fs::write(repo_dir.join("refs").join("main"), "abc123").unwrap();
        let snapshot = repo_dir.join("snapshots").join("abc123");
        let files = [
            info.model_file.as_str(),
            "tokenizer.json",
            "config.json",
            "special_tokens_map.json",
            "tokenizer_config.json",
        ];
        for file in files {
            let path = snapshot.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("<{file}>")).unwrap();
        }

        let source = ModelSource {
            model_dir,
            model_code: info.model_code.clone(),
            show_download_progress: false,
        };
        let mut downloads = 0;
        let read = read_model_files(&source, &info.model_file, &mut |_| downloads += 1).unwrap();
        assert_eq!(downloads, 0, "nothing was downloaded");

        assert_eq!(read.onnx, b"<onnx/model.onnx>");
        assert_eq!(read.tokenizer.tokenizer_file, b"<tokenizer.json>");
        assert_eq!(read.tokenizer.config_file, b"<config.json>");
        assert_eq!(
            read.tokenizer.special_tokens_map_file,
            b"<special_tokens_map.json>"
        );
        assert_eq!(
            read.tokenizer.tokenizer_config_file,
            b"<tokenizer_config.json>"
        );
        // The model needs no external weight files.
        assert!(info.additional_files.is_empty());
    }

    #[test]
    fn a_download_reports_its_bytes_until_it_ends() {
        use hf_hub::api::Progress as _;
        let (events, received) = mpsc::channel();
        let mut reporter = DownloadReporter {
            events: events.clone(),
            state: ModelDownload { done: 0, total: 0 },
        };
        // hf-hub reports the size twice, and the part already there first.
        reporter.init(100, "model.onnx");
        reporter.init(100, "model.onnx");
        reporter.update(40);
        reporter.update(60);
        reporter.finish();
        events
            .send(DownloadEvent::Done(Ok(PathBuf::from("model"))))
            .unwrap();
        let mut seen = Vec::new();
        let path = wait_for_download(&received, DOWNLOAD_STALL, &mut |progress| {
            seen.push((progress.done, progress.total))
        });
        assert_eq!(path.unwrap(), PathBuf::from("model"));
        assert_eq!(seen, [(0, 100), (0, 100), (40, 100), (100, 100)]);
    }

    #[test]
    fn a_download_without_data_fails_instead_of_hanging() {
        let (events, received) = mpsc::channel::<DownloadEvent>();
        let error = wait_for_download(&received, Duration::from_millis(5), &mut |_| {});
        assert!(error.unwrap_err().to_string().contains("stalled"));
        drop(events);
        let error = wait_for_download(&received, DOWNLOAD_STALL, &mut |_| {});
        assert!(error.unwrap_err().to_string().contains("interrupted"));
    }

    #[test]
    fn a_partial_file_that_cannot_continue_is_discarded() {
        let cannot = |error: ApiError| {
            matches!(DownloadError::from(error), DownloadError::CannotContinue(_))
        };
        assert!(cannot(ApiError::InvalidResume));
        let status = |code| ApiError::RequestError(Box::new(ureq::Error::StatusCode(code)));
        assert!(cannot(status(416)));
        assert!(!cannot(status(503)));

        let temp = tempfile::tempdir().unwrap();
        let blobs = temp.path().join("blobs");
        std::fs::create_dir_all(&blobs).unwrap();
        for name in ["abc.part", "abc.lock", "def"] {
            std::fs::write(blobs.join(name), "x").unwrap();
        }
        remove_partial_files(temp.path());
        assert!(!blobs.join("abc.part").exists());
        assert!(blobs.join("abc.lock").exists() && blobs.join("def").exists());
    }

    #[cfg(not(feature = "release-dynamic-ort"))]
    #[test]
    fn non_release_runtime_initialization_needs_no_bundled_runtime() {
        assert!(init_onnx_runtime(EmbedPriority::Foreground).is_ok());
    }

    /// Fork: the options of the background pool are accepted by the linked
    /// ONNX Runtime (nothing is committed, no thread is started).
    #[cfg(not(feature = "release-dynamic-ort"))]
    #[test]
    fn background_thread_pool_options_are_accepted() {
        assert!(background_thread_pool(EmbedPriority::Background.threads()).is_ok());
    }

    /// Fork: ONNX Runtime's background threads are named and lower their
    /// own priority before they run its work, on Windows too; the creating
    /// thread keeps its priority, and joining one waits until it is done.
    #[test]
    fn background_inference_threads_lower_their_own_priority() {
        use ort::environment::ThreadManager;
        let before = current_thread_priority();
        let (sender, receiver) = std::sync::mpsc::channel();
        let thread = BackgroundThreads
            .create(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                let name = std::thread::current().name().map(str::to_owned);
                sender.send((name, current_thread_priority())).unwrap();
            })
            .unwrap();
        BackgroundThreads::join(thread).unwrap();
        let (name, lowered) = receiver.try_recv().expect("the join waited for the work");
        assert_eq!(name.as_deref(), Some("semantic-embed"));
        #[cfg(target_os = "linux")]
        assert!(lowered >= 10, "nice {lowered}");
        #[cfg(windows)]
        assert_eq!(
            lowered,
            windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL
        );
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = lowered;
        assert_eq!(
            current_thread_priority(),
            before,
            "this thread is unchanged"
        );
    }

    #[cfg(feature = "release-dynamic-ort")]
    #[test]
    fn runtime_path_uses_the_host_library_name() {
        let temp = tempfile::tempdir().unwrap();
        let lib_dir = temp.path().join("lib");
        std::fs::create_dir(&lib_dir).unwrap();
        std::fs::write(lib_dir.join("libonnxruntime.dylib"), b"wrong host").unwrap();
        std::fs::write(lib_dir.join(runtime_library_name()), b"runtime").unwrap();

        assert_eq!(
            bundled_onnx_runtime_path_in_dir(temp.path()),
            Some(lib_dir.join(runtime_library_name()))
        );
    }

    #[cfg(feature = "release-dynamic-ort")]
    #[test]
    fn missing_runtime_error_names_the_expected_library() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(bundled_onnx_runtime_path_in_dir(temp.path()), None);
        let message = missing_runtime_message();
        assert!(message.starts_with(
            "Bundled ONNX Runtime library was not found beside the executable; expected a compatible "
        ));
        assert!(message.ends_with(runtime_library_name()));
    }

    #[cfg(feature = "release-dynamic-ort")]
    #[test]
    fn versioned_names_follow_each_host_convention() {
        let check = |name: &str, base: &str| is_versioned_runtime_name(Path::new(name), base);
        // macOS: libonnxruntime.<ver>.dylib, never the plain name.
        assert!(check("libonnxruntime.1.24.2.dylib", "libonnxruntime.dylib"));
        assert!(!check("libonnxruntime.dylib", "libonnxruntime.dylib"));
        assert!(!check("libonnxruntime.so.1", "libonnxruntime.dylib"));
        // Linux: libonnxruntime.so.<ver>.
        assert!(check("libonnxruntime.so.1.24.2", "libonnxruntime.so"));
        assert!(!check("libonnxruntime.so", "libonnxruntime.so"));
        assert!(!check("libother.so.1", "libonnxruntime.so"));
        // Windows has no versioned fallback.
        assert!(!check("onnxruntime.1.dll", "onnxruntime.dll"));
    }

    #[cfg(all(feature = "release-dynamic-ort", not(windows)))]
    #[test]
    fn runtime_path_falls_back_to_a_versioned_library() {
        let temp = tempfile::tempdir().unwrap();
        let lib_dir = temp.path().join("lib");
        std::fs::create_dir(&lib_dir).unwrap();
        let versioned_name = if runtime_library_name() == "libonnxruntime.dylib" {
            "libonnxruntime.1.24.2.dylib"
        } else {
            "libonnxruntime.so.1.24.2"
        };
        let versioned = lib_dir.join(versioned_name);
        std::fs::write(&versioned, b"runtime").unwrap();

        assert_eq!(
            bundled_onnx_runtime_path_in_dir(temp.path()),
            Some(versioned)
        );
    }
}
