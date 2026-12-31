//! One embedding model per process, shared by the list's semantic worker,
//! the agent worker and the Tools (DESIGN §7.6). WP0 → WP7.
//!
//! [`SharedEmbedder`] holds the model behind a mutex and loads it lazily on
//! the first thread that needs it, through its [`ModelFactory`]. It hands out
//! adapters for the three core factory shapes:
//! [`browser_factory`] (`browser::SemanticEmbedderFactory`),
//! [`agent_factory`] (`agent::service::EmbedderFactory`) and
//! [`ops_factory`] (an owned `FnMut` for `semantic_ops::EmbedderFactory<'_>`).
//! Each adapter locks the shared model per call, so one model is in memory
//! and Clear semantic cache can drop it ([`SharedEmbedder::drop_model`]).
//!
//! [`install`] sets up fastembed
//! (`FastembedEmbedder::new_reporting(env.semantic_model_dir(), Background, ..)`,
//! or `--qa-model-dir`); the model is loaded lazily, off the UI thread, by the
//! first consumer. It embeds on half the cores (`EmbedPriority::Background`,
//! upstream 8322afe) for every consumer, Tools included (upstream's CLI
//! commands used every core); the list's semantic worker also lowers its own
//! thread's scheduling priority (core). As the process's first embedder it also sets ONNX Runtime up
//! with core's low-priority global inference pool (upstream 9ee0a03), so every consumer's inference
//! runs on `semantic-embed` threads below normal priority (DESIGN §7.6). Tests get a refusing factory from
//! `init_for_test` and opt in to a fake with [`install_fake`].
//!
//! Two more things the consumers share:
//! * [`ModelStatus`]: the progress of the model's download, which status lines
//!   read through [`ModelMonitor`];
//! * the adapters of agent searches ([`agent_worker_factory`]) mark the model
//!   as needed while they live: the list's background indexing then waits
//!   ([`indexing_hold`]).
//!
//! [`background_indexing`] is the one place that decides whether the app may
//! embed (and download the model) without a search: the setting, and never by
//! itself in tests, QA runs and sandboxed development runs.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use claude_history_core::AppError;
use claude_history_core::agent::service::EmbedderFactory as AgentEmbedderFactory;
use claude_history_core::browser::{BackgroundIndexing, IndexingHold, SemanticEmbedderFactory};
use claude_history_core::semantic::embed::SemanticEmbedder;
use claude_history_core::semantic::fastembed::{EmbedPriority, FastembedEmbedder, ModelDownload};
use gpui_kit::{App, AppContext as _, Entity, Global, Task};

use crate::globals::AppState;

/// Creates the (one) model; called lazily on a worker thread.
pub type ModelFactory =
    Arc<dyn Fn() -> claude_history_core::Result<Box<dyn SemanticEmbedder + Send>> + Send + Sync>;

/// An owned factory for `semantic_ops::EmbedderFactory<'_>` (pass `&mut *factory`).
pub type OpsEmbedderFactory =
    Box<dyn FnMut() -> claude_history_core::Result<Box<dyn SemanticEmbedder>> + Send>;

/// The message of the refusing factory used by tests.
pub const NOT_AVAILABLE_IN_TESTS: &str = "semantic model is not available in tests";

/// What the model is doing that a person may have to wait for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelState {
    #[default]
    Idle,
    /// Downloading, with the percentage done once it is known.
    Downloading { percent: Option<u8> },
}

impl ModelState {
    /// `Downloading search model… 45%`; `None` when there is nothing to say.
    pub fn text(self) -> Option<String> {
        match self {
            ModelState::Idle => None,
            ModelState::Downloading { percent: None } => {
                Some("Downloading search model…".to_string())
            }
            ModelState::Downloading {
                percent: Some(percent),
            } => Some(format!("Downloading search model… {percent}%")),
        }
    }
}

/// The [`ModelState`] as the thread that loads the model reports it.
#[derive(Clone)]
pub struct ModelStatus {
    state: Arc<Mutex<ModelState>>,
    changes: async_channel::Sender<()>,
    changed: async_channel::Receiver<()>,
}

impl Default for ModelStatus {
    fn default() -> Self {
        let (changes, changed) = async_channel::bounded(1);
        Self {
            state: Arc::default(),
            changes,
            changed,
        }
    }
}

impl ModelStatus {
    pub fn get(&self) -> ModelState {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets the state; watchers are told only when it differs (a download
    /// reports every buffer it reads).
    fn set(&self, new: ModelState) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *state != new {
            *state = new;
            let _ = self.changes.try_send(());
        }
    }

    pub fn downloading(&self, progress: ModelDownload) {
        let percent = progress
            .done
            .saturating_mul(100)
            .checked_div(progress.total)
            .map(|percent| percent.min(100) as u8);
        self.set(ModelState::Downloading { percent });
    }
}

/// The [`ModelStatus`] of the shared embedder as an entity views observe.
pub struct ModelMonitor {
    state: ModelState,
    _task: Task<()>,
}

impl ModelMonitor {
    fn new(status: ModelStatus, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| ModelMonitor {
            state: status.get(),
            _task: cx.spawn(async move |this, cx| {
                while status.changed.recv().await.is_ok() {
                    let updated = this.update(cx, |this: &mut Self, cx| {
                        this.state = status.get();
                        cx.notify();
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            }),
        })
    }

    pub fn state(&self) -> ModelState {
        self.state
    }
}

/// The process's embedding model, loaded on first use.
pub struct SharedEmbedder {
    factory: Mutex<ModelFactory>,
    model: Mutex<Option<Box<dyn SemanticEmbedder + Send>>>,
    loads: AtomicUsize,
    /// Whether `model` holds a model (readable without its lock, which a
    /// loading or embedding worker holds for a long time).
    loaded: AtomicBool,
    /// A drop was requested while a worker held the model: it drops the
    /// model itself as soon as it is done (the UI thread never waits).
    drop_requested: AtomicBool,
    /// How many loads failed, and the last one's error.
    failure: Mutex<(usize, String)>,
    status: ModelStatus,
    /// Agent searches running now, and whether there was any.
    foreground: AtomicUsize,
    foreground_used: AtomicBool,
}

impl SharedEmbedder {
    pub fn new(factory: ModelFactory) -> Self {
        Self::with_status(factory, ModelStatus::default())
    }

    /// With the status `factory` reports to.
    pub fn with_status(factory: ModelFactory, status: ModelStatus) -> Self {
        Self {
            factory: Mutex::new(factory),
            model: Mutex::new(None),
            loads: AtomicUsize::new(0),
            loaded: AtomicBool::new(false),
            drop_requested: AtomicBool::new(false),
            failure: Mutex::default(),
            status,
            foreground: AtomicUsize::new(0),
            foreground_used: AtomicBool::new(false),
        }
    }

    pub fn status(&self) -> &ModelStatus {
        &self.status
    }

    /// Whether an agent search needs the model now.
    pub fn is_needed(&self) -> bool {
        self.foreground.load(Ordering::SeqCst) > 0
    }

    /// Drop the model unless an agent search used it (another one is then
    /// likely): background indexing is over and nothing else needs it.
    pub fn drop_model_after_indexing(&self) {
        if !self.foreground_used.load(Ordering::SeqCst) {
            self.drop_model();
        }
    }

    /// Replace the factory (and drop a loaded model).
    pub fn set_factory(&self, factory: ModelFactory) {
        *self.factory.lock().unwrap_or_else(|e| e.into_inner()) = factory;
        self.drop_model();
    }

    /// Drop the loaded model (files closed); the next use loads it again.
    /// Never blocks: when a worker is loading or embedding, the worker drops
    /// the model right after its current call.
    pub fn drop_model(&self) {
        self.drop_requested.store(true, Ordering::SeqCst);
        if let Ok(mut model) = self.model.try_lock() {
            self.apply_drop(&mut model);
        }
    }

    fn apply_drop(&self, model: &mut Option<Box<dyn SemanticEmbedder + Send>>) {
        if self.drop_requested.swap(false, Ordering::SeqCst) {
            *model = None;
            self.loaded.store(false, Ordering::SeqCst);
        }
    }

    /// Whether a model is loaded right now.
    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::SeqCst) && !self.drop_requested.load(Ordering::SeqCst)
    }

    /// How many times a model was created (tests: one per process).
    pub fn load_count(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }

    /// Run `f` with the model, loading it first when needed.
    fn with_model<R>(
        &self,
        f: impl FnOnce(&mut dyn SemanticEmbedder) -> claude_history_core::Result<R>,
    ) -> claude_history_core::Result<R> {
        let failure = || self.failure.lock().unwrap_or_else(|e| e.into_inner());
        let failures = failure().0;
        let mut model = self.model.lock().unwrap_or_else(|e| e.into_inner());
        self.apply_drop(&mut model);
        if model.is_none() {
            // A load failed while this waited for it. Trying again would keep
            // everyone behind it waiting for as long once more.
            let (failed, error) = failure().clone();
            if failed != failures {
                return Err(AppError::ConfigError(error));
            }
            let factory = self
                .factory
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let loaded = factory();
            self.status.set(ModelState::Idle);
            *model = Some(loaded.inspect_err(|error| {
                let text = match error {
                    AppError::ConfigError(text) => text.clone(),
                    error => error.to_string(),
                };
                *failure() = (failures + 1, text);
            })?);
            self.loads.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(true, Ordering::SeqCst);
        }
        let embedder = model.as_mut().expect("model was just loaded");
        let result = f(embedder.as_mut());
        // A drop requested meanwhile (Clear semantic cache) happens now.
        self.apply_drop(&mut model);
        result
    }
}

/// A thin embedder that locks the shared model per call.
struct SharedModelEmbedder {
    shared: Arc<SharedEmbedder>,
    /// Held by the embedder of an agent search.
    _foreground: Option<ForegroundUse>,
}

impl SharedModelEmbedder {
    fn new(shared: &Arc<SharedEmbedder>) -> Self {
        Self {
            shared: shared.clone(),
            _foreground: None,
        }
    }

    fn for_search(shared: &Arc<SharedEmbedder>) -> Self {
        Self {
            shared: shared.clone(),
            _foreground: Some(ForegroundUse::new(shared)),
        }
    }
}

/// Counts an agent search in [`SharedEmbedder::is_needed`] while it lives.
struct ForegroundUse(Arc<SharedEmbedder>);

impl ForegroundUse {
    fn new(shared: &Arc<SharedEmbedder>) -> Self {
        shared.foreground.fetch_add(1, Ordering::SeqCst);
        shared.foreground_used.store(true, Ordering::SeqCst);
        Self(shared.clone())
    }
}

impl Drop for ForegroundUse {
    fn drop(&mut self) {
        self.0.foreground.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SemanticEmbedder for SharedModelEmbedder {
    fn embed_passages(
        &mut self,
        passages: &[String],
    ) -> claude_history_core::Result<Vec<Vec<f32>>> {
        if passages.is_empty() {
            // Only loads the model (the list's warm-up), whatever the model
            // makes of an empty batch.
            return self.shared.with_model(|_| Ok(Vec::new()));
        }
        self.shared
            .with_model(|model| model.embed_passages(passages))
    }

    fn embed_query(&mut self, query: &str) -> claude_history_core::Result<Option<Vec<f32>>> {
        self.shared.with_model(|model| model.embed_query(query))
    }
}

/// The shared embedder of this process.
#[derive(Clone)]
pub struct SharedEmbedderHandle(pub Arc<SharedEmbedder>);

struct ModelMonitorHandle(Entity<ModelMonitor>);

impl Global for ModelMonitorHandle {}

fn install_shared(shared: SharedEmbedder, cx: &mut App) {
    let monitor = ModelMonitor::new(shared.status.clone(), cx);
    cx.set_global(ModelMonitorHandle(monitor));
    cx.set_global(SharedEmbedderHandle(Arc::new(shared)));
}

/// What the shared model is doing, to observe.
pub fn monitor(cx: &mut App) -> Entity<ModelMonitor> {
    install(cx);
    cx.global::<ModelMonitorHandle>().0.clone()
}

/// Overrides whether the app may embed without a search (tests; absent: the
/// rule of [`background_indexing`]).
#[derive(Clone, Copy, Debug)]
pub struct AutomaticIndexing(pub bool);

impl Global for AutomaticIndexing {}

/// When the list embeds conversations ahead of searches. `[gui]
/// background_indexing = false` turns it off. On, it runs whatever the search
/// mode is and downloads a missing model, but not by itself in tests, in QA
/// runs and in the sandbox of a development run: there only semantic mode
/// embeds, unless the run brings a model (`--qa-model-dir`).
pub fn background_indexing(cx: &App) -> BackgroundIndexing {
    let state = crate::globals::app_state(cx);
    if !state.config.gui.background_indexing() {
        return BackgroundIndexing::Off;
    }
    let launch = &state.launch;
    let automatic = match cx.try_global::<AutomaticIndexing>() {
        Some(automatic) => automatic.0,
        None => match &launch.qa {
            Some(qa) => qa.model_dir.is_some(),
            None => !launch.sandbox_gate,
        },
    };
    if automatic {
        BackgroundIndexing::Always
    } else {
        BackgroundIndexing::SemanticMode
    }
}

/// Background indexing waits while an agent search needs the model.
pub fn indexing_hold(cx: &App) -> IndexingHold {
    let shared = shared_ref(cx);
    Arc::new(move || shared.is_needed())
}

impl Global for SharedEmbedderHandle {}

/// A factory that always fails with `message`.
pub fn refusing_factory(message: &'static str) -> ModelFactory {
    Arc::new(move || Err(AppError::AgentProtocol(message.to_string())))
}

/// The production factory: the fastembed snowflake-arctic-embed-xs model, downloaded on first
/// use into `model_dir` (`HistoryEnv::semantic_model_dir`, or the QA run's
/// pre-downloaded `--qa-model-dir`), embedding on half the cores on the global low-priority
/// inference pool (every consumer, Deep Search queries included), with the
/// download reported to `status`. Without a model directory (no home) it
/// fails with a readable message.
pub fn fastembed_factory(model_dir: Option<PathBuf>, status: ModelStatus) -> ModelFactory {
    Arc::new(move || {
        let dir = model_dir.clone().ok_or_else(|| {
            AppError::ConfigError("No home directory: cannot place the semantic model".to_string())
        })?;
        let model =
            FastembedEmbedder::new_reporting(dir, EmbedPriority::Background, &mut |progress| {
                status.downloading(progress)
            })?;
        Ok(Box::new(model) as Box<dyn SemanticEmbedder + Send>)
    })
}

/// Where the production model lives for this launch: `--qa-model-dir` when
/// given, else the environment's model directory.
pub fn model_dir_for(cx: &App) -> Option<PathBuf> {
    let state = cx.try_global::<AppState>()?;
    state
        .launch
        .qa
        .as_ref()
        .and_then(|qa| qa.model_dir.clone())
        .or_else(|| state.env.semantic_model_dir())
}

/// Install the production embedder (§7.6): one lazily loaded fastembed model
/// shared by every consumer. Idempotent; tests replace it with
/// [`install_fake`].
pub fn install(cx: &mut App) {
    if cx.try_global::<SharedEmbedderHandle>().is_none() {
        let status = ModelStatus::default();
        let factory = fastembed_factory(model_dir_for(cx), status.clone());
        install_shared(SharedEmbedder::with_status(factory, status), cx);
    }
}

/// Tests/QA: use `factory` for the shared model from now on.
pub fn install_fake(cx: &mut App, factory: ModelFactory) {
    match cx.try_global::<SharedEmbedderHandle>() {
        Some(handle) => handle.0.set_factory(factory),
        None => install_shared(SharedEmbedder::new(factory), cx),
    }
}

/// The shared embedder (installs the placeholder when missing).
pub fn shared(cx: &mut App) -> Arc<SharedEmbedder> {
    install(cx);
    cx.global::<SharedEmbedderHandle>().0.clone()
}

fn shared_ref(cx: &App) -> Arc<SharedEmbedder> {
    cx.global::<SharedEmbedderHandle>().0.clone()
}

/// `BrowserOptions::with_embedder_factory` adapter.
pub fn browser_factory(cx: &App) -> SemanticEmbedderFactory {
    let shared = shared_ref(cx);
    Arc::new(move || Ok(Box::new(SharedModelEmbedder::new(&shared)) as Box<dyn SemanticEmbedder>))
}

/// `AgentService::with_embedder_factory` adapter.
pub fn agent_factory(cx: &App) -> AgentEmbedderFactory {
    let shared = shared_ref(cx);
    Box::new(move || Ok(Box::new(SharedModelEmbedder::new(&shared)) as Box<dyn SemanticEmbedder>))
}

/// The adapter of the agent worker, a `Send + Sync` factory called once per
/// search: while its embedder lives, background indexing waits.
pub fn agent_worker_factory(cx: &App) -> SemanticEmbedderFactory {
    let shared = shared_ref(cx);
    Arc::new(move || {
        Ok(Box::new(SharedModelEmbedder::for_search(&shared)) as Box<dyn SemanticEmbedder>)
    })
}

/// `semantic_ops` adapter (Tools: generate cache, reports).
pub fn ops_factory(cx: &App) -> OpsEmbedderFactory {
    let shared = shared_ref(cx);
    Box::new(move || Ok(Box::new(SharedModelEmbedder::new(&shared)) as Box<dyn SemanticEmbedder>))
}

/// The shared embedder when one is installed. Clear semantic cache drops its
/// model ([`SharedEmbedder::drop_model`]) on its own thread, under the
/// semantic gate, once the list's semantic worker has ended.
pub fn installed(cx: &App) -> Option<Arc<SharedEmbedder>> {
    cx.try_global::<SharedEmbedderHandle>()
        .map(|handle| handle.0.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake model (instances are counted by the factory).
    struct Fake;

    impl SemanticEmbedder for Fake {
        fn embed_passages(
            &mut self,
            passages: &[String],
        ) -> claude_history_core::Result<Vec<Vec<f32>>> {
            Ok(passages.iter().map(|_| vec![1.0, 0.0]).collect())
        }

        fn embed_query(&mut self, _query: &str) -> claude_history_core::Result<Option<Vec<f32>>> {
            Ok(Some(vec![1.0, 0.0]))
        }
    }

    fn counting_factory(created: Arc<AtomicUsize>) -> ModelFactory {
        Arc::new(move || {
            created.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Fake) as Box<dyn SemanticEmbedder + Send>)
        })
    }

    fn thin(shared: &Arc<SharedEmbedder>) -> Box<dyn SemanticEmbedder> {
        Box::new(SharedModelEmbedder::new(shared))
    }

    /// §7.6 / B11: the browser, agent and Tools adapters share one model; it
    /// is created lazily, once, and again only after `drop_model`.
    #[test]
    fn one_model_instance_serves_all_three_adapters() {
        let created = Arc::new(AtomicUsize::new(0));
        let shared = Arc::new(SharedEmbedder::new(counting_factory(created.clone())));
        // The three adapter shapes, built the way `browser_factory`,
        // `agent_factory` and `ops_factory` build them.
        let browser: SemanticEmbedderFactory = {
            let shared = shared.clone();
            Arc::new(move || Ok(thin(&shared)))
        };
        let agent: AgentEmbedderFactory = {
            let shared = shared.clone();
            Box::new(move || Ok(thin(&shared)))
        };
        let mut ops: OpsEmbedderFactory = {
            let shared = shared.clone();
            Box::new(move || Ok(thin(&shared)))
        };
        assert_eq!(created.load(Ordering::SeqCst), 0, "lazy: nothing is loaded");
        assert!(!shared.is_loaded());

        let mut b = browser().unwrap();
        let mut a = agent().unwrap();
        let mut o = ops().unwrap();
        assert_eq!(created.load(Ordering::SeqCst), 0, "adapters load nothing");
        assert_eq!(b.embed_query("q").unwrap(), Some(vec![1.0, 0.0]));
        assert_eq!(a.embed_passages(&["p".to_string()]).unwrap().len(), 1);
        assert!(o.embed_query("q").unwrap().is_some());
        assert_eq!(
            created.load(Ordering::SeqCst),
            1,
            "one model, three consumers"
        );
        assert_eq!(shared.load_count(), 1);
        assert!(shared.is_loaded());

        // Clear semantic cache drops the model; the next use loads it again.
        shared.drop_model();
        assert!(!shared.is_loaded());
        b.embed_query("q").unwrap();
        assert_eq!(created.load(Ordering::SeqCst), 2);
    }

    /// §17.6 through the production adapters: `install_fake`, then
    /// `browser_factory`/`agent_factory`/`ops_factory` built from an App
    /// share one model, and a later `install_fake` reaches them.
    #[gpui_kit::test]
    fn the_production_adapters_share_one_model(cx: &mut gpui_kit::TestAppContext) {
        let _lock = crate::test_support::global_lock();
        let world = crate::test_support::TestWorld::new();
        let (_handle, _ws) = crate::test_support::open_main(cx, &world, &[]);
        let created = Arc::new(AtomicUsize::new(0));
        let (browser, agent, mut ops, handle) = cx.update(|cx| {
            install_fake(cx, counting_factory(created.clone()));
            (
                browser_factory(cx),
                agent_factory(cx),
                ops_factory(cx),
                shared(cx),
            )
        });
        browser().unwrap().embed_query("q").unwrap();
        agent().unwrap().embed_query("q").unwrap();
        ops().unwrap().embed_query("q").unwrap();
        assert_eq!(
            created.load(Ordering::SeqCst),
            1,
            "one model, three adapters"
        );
        // An adapter built earlier sees the replacement factory.
        cx.update(|cx| install_fake(cx, counting_factory(created.clone())));
        assert!(!handle.is_loaded());
        browser().unwrap().embed_query("q").unwrap();
        assert_eq!(created.load(Ordering::SeqCst), 2);
        // Clear semantic cache drops the installed embedder's model.
        let installed = cx.read(installed).expect("installed");
        assert!(Arc::ptr_eq(&installed, &handle));
        installed.drop_model();
        assert!(!handle.is_loaded());
        ops().unwrap().embed_query("q").unwrap();
        assert_eq!(created.load(Ordering::SeqCst), 3);
    }

    /// The UI thread never waits for a worker that holds the model: the drop
    /// is deferred to the worker.
    #[test]
    fn drop_model_does_not_wait_for_a_busy_worker() {
        let created = Arc::new(AtomicUsize::new(0));
        let shared = Arc::new(SharedEmbedder::new(counting_factory(created.clone())));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let worker = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                shared
                    .with_model(|_| {
                        entered_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        Ok(())
                    })
                    .unwrap();
            })
        };
        entered_rx.recv().unwrap();
        shared.drop_model(); // would deadlock if it waited for the lock
        shared.set_factory(counting_factory(created.clone()));
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        assert!(!shared.is_loaded(), "the worker dropped the model");
    }

    #[test]
    fn a_failing_factory_reports_its_error_to_every_consumer() {
        let shared = Arc::new(SharedEmbedder::new(refusing_factory(
            NOT_AVAILABLE_IN_TESTS,
        )));
        let error = thin(&shared).embed_query("q").unwrap_err().to_string();
        assert!(error.contains(NOT_AVAILABLE_IN_TESTS), "{error}");
        let error = thin(&shared).embed_passages(&[]).unwrap_err().to_string();
        assert!(error.contains(NOT_AVAILABLE_IN_TESTS), "{error}");
        assert_eq!(shared.load_count(), 0);
    }

    /// Searches that wait for the model while it cannot be loaded (each may
    /// have been cancelled for the next one) fail with that load: they do not
    /// try it again one after the other. A later one does.
    #[test]
    fn whoever_waited_for_a_failed_load_fails_with_it() {
        let started = Arc::new(AtomicUsize::new(0));
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let (counted, blocked) = (started.clone(), Mutex::new(blocked));
        let shared = Arc::new(SharedEmbedder::new(Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            let _ = blocked.lock().unwrap().recv();
            Err(AppError::ConfigError("offline".into()))
        })));
        let wait = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        let searches: Vec<_> = (0..4)
            .map(|_| {
                let shared = shared.clone();
                std::thread::spawn(move || thin(&shared).embed_query("q").unwrap_err().to_string())
            })
            .collect();
        while started.load(Ordering::SeqCst) == 0 {
            wait(1);
        }
        wait(200); // the others wait for the model now
        drop(release);
        let errors: Vec<_> = searches.into_iter().map(|s| s.join().unwrap()).collect();
        assert_eq!(errors, vec![errors[0].clone(); 4]);
        assert!(errors[0].contains("offline"));
        assert_eq!(started.load(Ordering::SeqCst), 1);

        assert!(thin(&shared).embed_query("q").is_err());
        assert_eq!(started.load(Ordering::SeqCst), 2);
    }

    /// The list's warm-up (an empty batch) loads the model without asking
    /// it to embed nothing.
    #[test]
    fn an_empty_batch_only_loads_the_model() {
        struct NoEmptyBatches;
        impl SemanticEmbedder for NoEmptyBatches {
            fn embed_passages(
                &mut self,
                passages: &[String],
            ) -> claude_history_core::Result<Vec<Vec<f32>>> {
                assert!(!passages.is_empty(), "the model got an empty batch");
                Ok(passages.iter().map(|_| vec![1.0]).collect())
            }

            fn embed_query(
                &mut self,
                _query: &str,
            ) -> claude_history_core::Result<Option<Vec<f32>>> {
                Ok(Some(vec![1.0]))
            }
        }
        let shared = Arc::new(SharedEmbedder::new(Arc::new(|| {
            Ok(Box::new(NoEmptyBatches) as Box<dyn SemanticEmbedder + Send>)
        })));
        assert!(thin(&shared).embed_passages(&[]).unwrap().is_empty());
        assert!(shared.is_loaded());
        assert_eq!(shared.load_count(), 1);
    }

    /// The status follows a download by the percent and ends with the load,
    /// also a failed one.
    #[test]
    fn the_status_reports_a_download() {
        let status = ModelStatus::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (reported, states) = (status.clone(), seen.clone());
        let factory: ModelFactory = Arc::new(move || {
            for done in [0, 1, 45, 100] {
                reported.downloading(ModelDownload { done, total: 100 });
                states.lock().unwrap().push(reported.get().text().unwrap());
            }
            Err(AppError::ConfigError("offline".into()))
        });
        let shared = Arc::new(SharedEmbedder::with_status(factory, status.clone()));
        assert!(thin(&shared).embed_query("q").is_err());
        assert_eq!(
            *seen.lock().unwrap(),
            ["0%", "1%", "45%", "100%"].map(|p| format!("Downloading search model… {p}"))
        );
        assert_eq!(status.get(), ModelState::Idle);
        status.downloading(ModelDownload { done: 0, total: 0 });
        assert_eq!(
            status.get().text().as_deref(),
            Some("Downloading search model…")
        );
    }

    /// An agent search marks the model as needed while its embedder lives,
    /// and keeps the model after indexing.
    #[test]
    fn a_search_holds_background_indexing() {
        let shared = Arc::new(SharedEmbedder::new(counting_factory(Arc::default())));
        thin(&shared).embed_query("q").unwrap();
        assert!(!shared.is_needed());
        shared.drop_model_after_indexing();
        assert!(!shared.is_loaded());

        let mut search = SharedModelEmbedder::for_search(&shared);
        assert!(shared.is_needed());
        search.embed_query("q").unwrap();
        drop(search);
        assert!(!shared.is_needed());
        shared.drop_model_after_indexing();
        assert!(shared.is_loaded(), "the next search needs it again");
    }

    #[test]
    fn set_factory_replaces_the_model() {
        let created = Arc::new(AtomicUsize::new(0));
        let shared = Arc::new(SharedEmbedder::new(counting_factory(created.clone())));
        thin(&shared).embed_query("q").unwrap();
        shared.set_factory(counting_factory(created.clone()));
        assert!(!shared.is_loaded(), "a new factory drops the loaded model");
        thin(&shared).embed_query("q").unwrap();
        assert_eq!(created.load(Ordering::SeqCst), 2);
    }

    /// The production factory never loads or downloads a model in test
    /// builds: core's hermetic guard refuses (K13); without a model
    /// directory it explains itself.
    #[test]
    fn the_production_factory_is_refused_in_test_builds() {
        let dir = tempfile::tempdir().unwrap();
        let model_dir = dir.path().join("fastembed");
        let factory = fastembed_factory(Some(model_dir.clone()), ModelStatus::default());
        let error = factory().err().expect("hermetic builds refuse").to_string();
        assert!(!error.is_empty());
        assert!(!model_dir.exists(), "nothing is created");
        let error = fastembed_factory(None, ModelStatus::default())()
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("No home directory"), "{error}");
    }
}
