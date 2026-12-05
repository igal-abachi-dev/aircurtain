//! `PolicyStore` (plan §9.3.1 "Hot reload"): the live [`CompiledPolicy`] behind an
//! `ArcSwap`, reloaded when the file changes.
//!
//! A frame pins `store.current()` once (`FrameCtx::policy`), so a reload never changes
//! the rules under an in-flight frame. A reload that fails to load, expand or compile
//! keeps the previous policy and reports [`ReloadOutcome::Failed`]. `--locked` never
//! watches.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        mpsc::{self, RecvTimeoutError},
    },
    time::Duration,
};

use arc_swap::ArcSwap;
use indexmap::IndexMap;
use notify::{RecursiveMode, Watcher};
use sha2::{Digest, Sha256};

use super::{
    compiled::{CompiledPolicy, PolicySource, compile},
    expand::{ExpandEnv, expand},
    load::{Diagnostic, PolicyError, load_str},
};

/// How long the file must be quiet before a reload.
pub const DEBOUNCE: Duration = Duration::from_millis(200);

/// What a load needs besides the file.
#[derive(Clone, Debug)]
pub struct PolicyLoader {
    /// The policy file.
    pub path: PathBuf,
    /// The workspace (`${workspace}`).
    pub workspace: PathBuf,
    /// `--ctx key=value`.
    pub ctx_overrides: IndexMap<String, String>,
    /// `--locked`.
    pub locked: bool,
}

impl PolicyLoader {
    /// Load → expand → compile, reading the process environment.
    pub fn load(&self) -> Result<CompiledPolicy, PolicyError> {
        self.load_with_env(&|name| std::env::var(name).ok())
    }

    /// Load → expand → compile with an injected environment.
    pub fn load_with_env(
        &self,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<CompiledPolicy, PolicyError> {
        let label = self.path.display().to_string();
        let text = std::fs::read_to_string(&self.path).map_err(|error| {
            PolicyError::one(Diagnostic::file(&label, format!("cannot read: {error}")))
        })?;
        let mut doc = load_str(&text, &label)?;
        let ctx = expand(
            &mut doc,
            &label,
            &ExpandEnv {
                workspace: &self.workspace,
                ctx_overrides: &self.ctx_overrides,
                env,
            },
        )?;
        let mut policy = compile(&doc, ctx, &label, self.locked)?;
        policy.source = Some(PolicySource {
            path: self.path.clone(),
            sha256: hex::encode(Sha256::digest(text.as_bytes())),
        });
        Ok(policy)
    }
}

/// What a reload did.
#[derive(Clone, Debug)]
pub enum ReloadOutcome {
    /// The new policy is live.
    Reloaded(Arc<CompiledPolicy>),
    /// The previous policy stays; these are the problems.
    Failed(Arc<PolicyError>),
}

type Listener = Box<dyn Fn(&ReloadOutcome) + Send + Sync>;

/// The live policy.
pub struct PolicyStore {
    current: ArcSwap<CompiledPolicy>,
    loader: Option<PolicyLoader>,
    listeners: Mutex<Vec<Listener>>,
    last_error: Mutex<Option<Arc<PolicyError>>>,
}

impl std::fmt::Debug for PolicyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolicyStore")
            .field("mode", &self.current.load().mode)
            .field("loader", &self.loader)
            .finish_non_exhaustive()
    }
}

impl PolicyStore {
    /// Dev mode: no rules, never reloads.
    pub fn dev() -> Arc<Self> {
        Self::fixed(CompiledPolicy::dev())
    }

    /// A store that never reloads (dev mode, tests).
    pub fn fixed(policy: CompiledPolicy) -> Arc<Self> {
        Arc::new(Self {
            current: ArcSwap::from_pointee(policy),
            loader: None,
            listeners: Mutex::new(Vec::new()),
            last_error: Mutex::new(None),
        })
    }

    /// Loads the policy once; an error means no store (exit 2 at startup).
    pub fn open(loader: PolicyLoader) -> Result<Arc<Self>, PolicyError> {
        let policy = loader.load()?;
        Ok(Arc::new(Self {
            current: ArcSwap::from_pointee(policy),
            loader: Some(loader),
            listeners: Mutex::new(Vec::new()),
            last_error: Mutex::new(None),
        }))
    }

    /// The live snapshot; pin it for a whole frame.
    pub fn current(&self) -> Arc<CompiledPolicy> {
        self.current.load_full()
    }

    /// The loader, when loaded from a file.
    pub fn loader(&self) -> Option<&PolicyLoader> {
        self.loader.as_ref()
    }

    /// The problems of the last failed reload, cleared by a successful one.
    pub fn last_error(&self) -> Option<Arc<PolicyError>> {
        self.last_error.lock().ok().and_then(|e| e.clone())
    }

    /// Calls `listener` after every reload attempt.
    pub fn on_reload(&self, listener: impl Fn(&ReloadOutcome) + Send + Sync + 'static) {
        if let Ok(mut listeners) = self.listeners.lock() {
            listeners.push(Box::new(listener));
        }
    }

    /// Reloads now. Success swaps; failure keeps the previous policy.
    pub fn reload(&self) -> ReloadOutcome {
        let outcome = match &self.loader {
            None => ReloadOutcome::Reloaded(self.current()),
            Some(loader) => match loader.load() {
                Ok(policy) => {
                    let policy = Arc::new(policy);
                    self.current.store(Arc::clone(&policy));
                    if let Ok(mut last) = self.last_error.lock() {
                        *last = None;
                    }
                    ReloadOutcome::Reloaded(policy)
                }
                Err(error) => {
                    let error = Arc::new(error);
                    if let Ok(mut last) = self.last_error.lock() {
                        *last = Some(Arc::clone(&error));
                    }
                    ReloadOutcome::Failed(error)
                }
            },
        };
        if let Ok(listeners) = self.listeners.lock() {
            for listener in listeners.iter() {
                listener(&outcome);
            }
        }
        outcome
    }

    /// Watches the policy file's directory and reloads after [`DEBOUNCE`] of quiet.
    /// `None` when there is nothing to watch: no file, or `--locked`. Dropping the
    /// returned watcher stops it.
    pub fn watch(self: &Arc<Self>) -> Result<Option<PolicyWatcher>, notify::Error> {
        let Some(loader) = &self.loader else {
            return Ok(None);
        };
        if loader.locked {
            return Ok(None);
        }
        let path = std::path::absolute(&loader.path).unwrap_or_else(|_| loader.path.clone());
        let dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let name = path.file_name().map(|n| n.to_os_string());
        let (tx, rx) = mpsc::channel::<()>();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                if event.kind.is_access() {
                    return;
                }
                let ours = event
                    .paths
                    .iter()
                    .any(|p| p.file_name().map(|n| n.to_os_string()) == name);
                if ours {
                    let _ = tx.send(());
                }
            })?;
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        let store: Weak<Self> = Arc::downgrade(self);
        let worker = std::thread::Builder::new()
            .name("policy-watch".to_owned())
            .spawn(move || debounce_loop(&rx, &store))
            .map_err(|error| notify::Error::generic(&error.to_string()))?;
        Ok(Some(PolicyWatcher {
            _watcher: watcher,
            _worker: worker,
        }))
    }
}

fn debounce_loop(rx: &mpsc::Receiver<()>, store: &Weak<PolicyStore>) {
    while rx.recv().is_ok() {
        // Wait until the file has been quiet for DEBOUNCE.
        loop {
            match rx.recv_timeout(DEBOUNCE) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let Some(store) = store.upgrade() else { return };
        store.reload();
    }
}

/// A running watcher; dropping it stops watching.
pub struct PolicyWatcher {
    _watcher: notify::RecommendedWatcher,
    _worker: std::thread::JoinHandle<()>,
}

impl std::fmt::Debug for PolicyWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PolicyWatcher")
    }
}
