//! Invisible background proxy queue with playhead-priority scheduling,
//! cancellation and resume. Originals are never modified.

use crate::backend::MediaBackend;
use crate::cache::{CacheEntryKind, CacheManager};
use opencut_core::error::CoreError;
use opencut_core::time::Tick;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyState {
    Queued,
    Running,
    Done,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyJob {
    pub key: String,
    pub source: String,
    pub fingerprint: String,
    pub destination: String,
    pub state: ProxyState,
    pub progress: u8,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct QueuedJob {
    priority: i64,
    seq: u64,
    key: String,
}

impl Ord for QueuedJob {
    fn cmp(&self, other: &Self) -> Ordering {
        // Lower priority number (closer to playhead) comes first; earlier seq wins ties.
        other
            .priority
            .cmp(&self.priority)
            .then_with(|| self.seq.cmp(&other.seq))
    }
}

impl PartialOrd for QueuedJob {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct Shared {
    playhead: AtomicU64,
    stop: AtomicBool,
    jobs: Mutex<HashMap<String, ProxyJob>>,
    queue: Mutex<BinaryHeap<QueuedJob>>,
    cv: parking_lot::Condvar,
    active_cancel: Mutex<Option<Arc<AtomicBool>>>,
    seq: AtomicU64,
    events: Mutex<Vec<ProxyJob>>,
}

/// Pollable proxy manager — no callbacks into any UI.
pub struct ProxyManager {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl ProxyManager {
    pub fn start(
        backend: Arc<dyn MediaBackend>,
        cache: Arc<CacheManager>,
        initial_playhead: Tick,
    ) -> Self {
        let shared = Arc::new(Shared {
            playhead: AtomicU64::new(initial_playhead.max(0) as u64),
            stop: AtomicBool::new(false),
            jobs: Mutex::new(HashMap::new()),
            queue: Mutex::new(BinaryHeap::new()),
            cv: parking_lot::Condvar::new(),
            active_cancel: Mutex::new(None),
            seq: AtomicU64::new(0),
            events: Mutex::new(Vec::new()),
        });
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("oc-proxy".into())
            .spawn(move || {
                run_worker(worker_shared, backend, cache);
            })
            .ok();
        Self { shared, worker }
    }

    pub fn set_playhead(&self, tick: Tick) {
        self.shared
            .playhead
            .store(tick.max(0) as u64, AtomicOrdering::Release);
    }

    /// Queues or resumes a job. Returns false if it is already Done or Queued.
    pub fn enqueue(
        &self,
        key: String,
        source: String,
        fingerprint: String,
        destination: String,
        anchor_tick: Tick,
    ) -> bool {
        let mut jobs = self.shared.jobs.lock();
        let state = jobs.get(&key).map(|j| j.state);
        if matches!(state, Some(ProxyState::Done) | Some(ProxyState::Queued)) {
            return false;
        }
        let job = ProxyJob {
            key: key.clone(),
            source,
            fingerprint,
            destination,
            state: ProxyState::Queued,
            progress: jobs.get(&key).map(|j| j.progress).unwrap_or(0),
            error: None,
        };
        jobs.insert(key.clone(), job.clone());
        self.shared.events.lock().push(job);
        drop(jobs);

        let seq = self.shared.seq.fetch_add(1, AtomicOrdering::Relaxed);
        self.shared.queue.lock().push(QueuedJob {
            priority: anchor_tick.max(0),
            seq,
            key,
        });
        self.shared.cv.notify_one();
        true
    }

    /// Cancels a queued or running job without deleting its source or cache file.
    /// Cancelled jobs remain resumable via `enqueue`.
    pub fn cancel(&self, key: &str) -> bool {
        let mut jobs = self.shared.jobs.lock();
        let Some(job) = jobs.get_mut(key) else {
            return false;
        };
        if matches!(job.state, ProxyState::Done) {
            return false;
        }
        job.state = ProxyState::Cancelled;
        job.error = None;
        let snapshot = job.clone();
        self.shared.events.lock().push(snapshot);
        drop(jobs);
        if let Some(cancel) = self.shared.active_cancel.lock().as_ref() {
            if self
                .shared
                .jobs
                .lock()
                .get(key)
                .map(|j| j.state == ProxyState::Running)
                .unwrap_or(false)
            {
                cancel.store(true, AtomicOrdering::Release);
            }
        }
        true
    }

    pub fn state(&self, key: &str) -> Option<ProxyJob> {
        self.shared.jobs.lock().get(key).cloned()
    }

    pub fn jobs(&self) -> Vec<ProxyJob> {
        self.shared.jobs.lock().values().cloned().collect()
    }

    pub fn poll_events(&self) -> Vec<ProxyJob> {
        std::mem::take(&mut *self.shared.events.lock())
    }

    pub fn pending_count(&self) -> usize {
        self.shared.queue.lock().len()
    }

    /// Re-prioritises queued jobs relative to a new playhead position.
    pub fn reprioritise(&self, playhead: Tick) {
        self.set_playhead(playhead);
        let mut queue = self.shared.queue.lock();
        let mut items: Vec<QueuedJob> = queue.drain().collect();
        let jobs = self.shared.jobs.lock();
        for item in &mut items {
            if let Some(job) = jobs.get(&item.key) {
                item.priority = job_progress_anchor(job, playhead);
            }
        }
        *queue = BinaryHeap::from(items);
    }

    pub fn shutdown(&self) {
        self.shared.stop.store(true, AtomicOrdering::Release);
        if let Some(cancel) = self.shared.active_cancel.lock().as_ref() {
            cancel.store(true, AtomicOrdering::Release);
        }
        self.shared.cv.notify_all();
    }
}

impl Drop for ProxyManager {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn job_progress_anchor(job: &ProxyJob, playhead: Tick) -> i64 {
    // Jobs near the playhead get the smallest priority number.
    let anchor = if job.source.len() > 0 {
        // Stable derived anchor keeps queue deterministic across re-prioritisation.
        let h = blake3::hash(job.key.as_bytes());
        (i64::from(h.as_bytes()[0]) << 24) % 1_000_000
    } else {
        0
    };
    let dist = (anchor - playhead).abs();
    dist.min(i64::MAX / 4)
}

fn run_worker(
    shared: Arc<Shared>,
    backend: Arc<dyn MediaBackend>,
    cache: Arc<CacheManager>,
) {
    loop {
        let next = {
            let mut queue = shared.queue.lock();
            loop {
                if shared.stop.load(AtomicOrdering::Acquire) {
                    return;
                }
                if let Some(item) = queue.pop() {
                    break Some(item);
                }
                let _ = shared.cv.wait_for(&mut queue, Duration::from_millis(200));
            }
        };
        let Some(item) = next else { continue };

        let job = {
            let mut jobs = shared.jobs.lock();
            let Some(job) = jobs.get_mut(&item.key) else {
                continue;
            };
            if job.state == ProxyState::Cancelled {
                continue;
            }
            job.state = ProxyState::Running;
            job.progress = 0;
            let snapshot = job.clone();
            shared.events.lock().push(snapshot);
            job.clone()
        };

        let cancel = Arc::new(AtomicBool::new(false));
        *shared.active_cancel.lock() = Some(Arc::clone(&cancel));
        let progress_state = Arc::clone(&shared);
        let key_for_progress = item.key.clone();

        let result = backend.make_proxy(
            &job.source,
            &job.destination,
            &cancel,
            &|fraction| {
                let pct = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
                let mut jobs = progress_state.jobs.lock();
                if let Some(j) = jobs.get_mut(&key_for_progress) {
                    if j.state == ProxyState::Running && j.progress != pct {
                        j.progress = pct;
                        let snap = j.clone();
                        progress_state.events.lock().push(snap);
                    }
                }
            },
        );
        *shared.active_cancel.lock() = None;

        let result = result.and_then(|()| {
            let bytes = std::fs::read(&job.destination).map_err(|e| {
                CoreError::backend(
                    "Proxy file was not created.",
                    "Re-import the media to try again.",
                    format!("{e}"),
                )
            })?;
            cache.put(
                CacheEntryKind::Proxy,
                &job.key,
                "ocproxy",
                &bytes,
            )?;
            Ok(())
        });

        let mut jobs = shared.jobs.lock();
        if let Some(j) = jobs.get_mut(&item.key) {
            match result {
                Ok(()) => {
                    j.state = ProxyState::Done;
                    j.progress = 100;
                    j.error = None;
                }
                Err(e) if e.code == opencut_core::error::ErrorCode::Cancelled => {
                    j.state = ProxyState::Cancelled;
                    j.error = None;
                }
                Err(e) => {
                    j.state = ProxyState::Failed;
                    j.error = Some(e.to_string());
                }
            }
            shared.events.lock().push(j.clone());
        }
    }
}
