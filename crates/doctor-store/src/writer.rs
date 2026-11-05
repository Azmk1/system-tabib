//! Bounded queue, single writer thread and the read-only snapshot the UI sees.
//!
//! The sampler calls [`StoreSender::enqueue`] and returns. It never opens SQLite,
//! never waits for the disk and never observes a database lock.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use doctor_core::investigation::InvestigationSession;
use doctor_core::{HistoryPoint, MetricSample};
use serde::{Deserialize, Serialize};

use crate::config::{CHART_POINTS, StoreConfig};
use crate::db::{Store, StoreError, StoreOpen};
use crate::metrics::StoredSample;

const RETRY_AFTER: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreState {
    Running,
    Paused,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreStatus {
    pub state: StoreState,
    /// Human-readable reason for `Paused` or `Unavailable`; never a raw path.
    pub message: Option<String>,
    pub path: String,
    pub rows: u64,
    pub oldest_ms: Option<u64>,
    pub db_bytes: u64,
    pub main_db_bytes: u64,
    pub wal_bytes: u64,
    pub pending: usize,
    pub peak_pending: usize,
    pub queue_capacity: usize,
    pub dropped: u64,
    pub clock_rejected: u64,
    pub last_flush_ms: Option<u64>,
    pub flush_count: u64,
    pub last_flush_micros: u64,
    pub avg_flush_micros: u64,
    pub peak_flush_micros: u64,
    pub retention_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreSnapshot {
    pub history: Vec<HistoryPoint>,
    pub status: StoreStatus,
}

struct StoreView {
    history: Vec<HistoryPoint>,
    recent: Vec<HistoryPoint>,
    status: StoreStatus,
    sessions: Vec<InvestigationSession>,
    session_note: Option<String>,
}

#[derive(Clone)]
pub struct StoreSender {
    queue: Option<Arc<Queue>>,
    view: Arc<RwLock<StoreView>>,
    dropped: Arc<AtomicU64>,
}

impl StoreSender {
    /// Non-blocking by contract. A full queue drops its oldest pending sample;
    /// it never applies backpressure to the sampler.
    pub fn enqueue(&self, mut sample: MetricSample, interval_ms: u64) {
        // The sampler owns the cadence; make the queued sample self-describing
        // for the dashboard and for any future in-memory evaluator.
        sample.interval_ms = interval_ms;
        let point = HistoryPoint::from(&sample);
        let Some(queue) = &self.queue else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if queue.push(PendingSample {
            sample,
            interval_ms,
        }) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        let pending = queue.len();
        if let Ok(mut view) = self.view.write() {
            view.status.peak_pending = view.status.peak_pending.max(pending);
            view.recent.push(point);
            if view.recent.len() > CHART_POINTS {
                view.recent.remove(0);
            }
        }
    }

    /// Queue one bounded summary document for the store writer. Returns false
    /// only when the writer is stopped or its queue cannot make room.
    pub fn persist_session(&self, session: InvestigationSession) -> bool {
        self.queue
            .as_ref()
            .is_some_and(|queue| queue.push_session(session))
    }

    /// The saved summaries loaded at startup and updated by the writer. This
    /// never reads SQLite from the UI thread.
    pub fn sessions(&self) -> Vec<InvestigationSession> {
        self.view
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sessions
            .clone()
    }

    pub fn session_note(&self) -> Option<String> {
        self.view
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .session_note
            .clone()
    }

    pub fn snapshot(&self) -> StoreSnapshot {
        let view = self
            .view
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut history = view.history.clone();
        for point in &view.recent {
            if history.last().map(|last| last.seq) != Some(point.seq) {
                history.push(point.clone());
            }
        }
        if history.len() > CHART_POINTS {
            history.drain(0..history.len() - CHART_POINTS);
        }
        let mut status = view.status.clone();
        status.pending = self.queue.as_ref().map_or(0, |queue| queue.len());
        status.peak_pending = status.peak_pending.max(status.pending);
        status.dropped = self.dropped.load(Ordering::Relaxed);
        StoreSnapshot { history, status }
    }

    fn stop(&self) {
        if let Some(queue) = &self.queue {
            queue.stop();
        }
    }
}

pub struct StoreHandle {
    sender: StoreSender,
    writer: Option<JoinHandle<()>>,
}

impl StoreHandle {
    pub fn sender(&self) -> StoreSender {
        self.sender.clone()
    }

    pub fn snapshot(&self) -> StoreSnapshot {
        self.sender.snapshot()
    }

    pub fn shutdown(&mut self) {
        self.sender.stop();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

impl Drop for StoreHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Opens the database and starts the writer. A failure is returned *and* the
/// handle remains usable: the UI can show "history paused" while sampling and
/// diagnosis continue.
pub fn start(
    path: impl Into<PathBuf>,
    config: StoreConfig,
) -> (StoreHandle, Result<StoreOpen, StoreError>) {
    let path = path.into();
    let config = config.sanitized();
    match Store::open(&path, config) {
        Ok((mut store, open)) => {
            let _ = store.prune_sessions(now_ms());
            let loaded_sessions = store.load_sessions().unwrap_or_default();
            let session_note = if loaded_sessions.corrupt > 0 {
                Some(format!(
                    "{} saved investigation summary could not be read and was ignored.",
                    loaded_sessions.corrupt
                ))
            } else {
                None
            };
            let initial_history = store
                .chart_points(now_ms(), CHART_POINTS)
                .unwrap_or_default();
            let stats = store.stats().unwrap_or(crate::db::StoreStats {
                rows: 0,
                oldest_ms: None,
                db_bytes: 0,
                main_bytes: 0,
                wal_bytes: 0,
            });
            let status = StoreStatus {
                state: StoreState::Running,
                message: open.recovered_from.as_ref().map(|backup| {
                    format!("recovered from a corrupt database; preserved at {backup:?}")
                }),
                path: path.display().to_string(),
                rows: stats.rows,
                oldest_ms: stats.oldest_ms,
                db_bytes: stats.db_bytes,
                main_db_bytes: stats.main_bytes,
                wal_bytes: stats.wal_bytes,
                pending: 0,
                peak_pending: 0,
                queue_capacity: config.queue_capacity,
                dropped: 0,
                clock_rejected: 0,
                last_flush_ms: None,
                flush_count: 0,
                last_flush_micros: 0,
                avg_flush_micros: 0,
                peak_flush_micros: 0,
                retention_ms: config.retention_ms,
            };
            let view = Arc::new(RwLock::new(StoreView {
                history: initial_history,
                recent: Vec::new(),
                status,
                sessions: loaded_sessions.sessions,
                session_note,
            }));
            let queue = Arc::new(Queue::new(config.queue_capacity));
            let dropped = Arc::new(AtomicU64::new(0));
            let sender = StoreSender {
                queue: Some(Arc::clone(&queue)),
                view: Arc::clone(&view),
                dropped: Arc::clone(&dropped),
            };
            let writer = thread::Builder::new()
                .name("doctor-store".into())
                .spawn(move || {
                    writer_loop(store, queue, view, config, dropped);
                });
            match writer {
                Ok(writer) => (
                    StoreHandle {
                        sender,
                        writer: Some(writer),
                    },
                    Ok(open),
                ),
                Err(error) => {
                    let status = StoreStatus {
                        state: StoreState::Unavailable,
                        message: Some(format!("could not start the store thread: {error}")),
                        path: path.display().to_string(),
                        rows: 0,
                        oldest_ms: None,
                        db_bytes: 0,
                        main_db_bytes: 0,
                        wal_bytes: 0,
                        pending: 0,
                        peak_pending: 0,
                        queue_capacity: config.queue_capacity,
                        dropped: 0,
                        clock_rejected: 0,
                        last_flush_ms: None,
                        flush_count: 0,
                        last_flush_micros: 0,
                        avg_flush_micros: 0,
                        peak_flush_micros: 0,
                        retention_ms: config.retention_ms,
                    };
                    if let Ok(mut view) = sender.view.write() {
                        view.status = status;
                    }
                    (
                        StoreHandle {
                            sender,
                            writer: None,
                        },
                        Err(StoreError::Unavailable(error.to_string())),
                    )
                }
            }
        }
        Err(error) => {
            let status = StoreStatus {
                state: StoreState::Unavailable,
                message: Some(error.to_string()),
                path: path.display().to_string(),
                rows: 0,
                oldest_ms: None,
                db_bytes: 0,
                main_db_bytes: 0,
                wal_bytes: 0,
                pending: 0,
                peak_pending: 0,
                queue_capacity: config.queue_capacity,
                dropped: 0,
                clock_rejected: 0,
                last_flush_ms: None,
                flush_count: 0,
                last_flush_micros: 0,
                avg_flush_micros: 0,
                peak_flush_micros: 0,
                retention_ms: config.retention_ms,
            };
            let sender = StoreSender {
                queue: None,
                view: Arc::new(RwLock::new(StoreView {
                    history: Vec::new(),
                    recent: Vec::new(),
                    status,
                    sessions: Vec::new(),
                    session_note: None,
                })),
                dropped: Arc::new(AtomicU64::new(0)),
            };
            (
                StoreHandle {
                    sender,
                    writer: None,
                },
                Err(error),
            )
        }
    }
}

fn writer_loop(
    mut store: Store,
    queue: Arc<Queue>,
    view: Arc<RwLock<StoreView>>,
    config: StoreConfig,
    _dropped: Arc<AtomicU64>,
) {
    let mut retry: Vec<PendingSample> = Vec::new();
    let mut session_retry: Vec<InvestigationSession> = Vec::new();
    let mut retry_at = Instant::now();
    let mut last_prune = Instant::now();
    let mut last_captured = store.latest_captured_at().ok().flatten();
    let mut clock_rejected = 0u64;

    loop {
        let stopping = queue.is_stopped();

        if !session_retry.is_empty() {
            let now = Instant::now();
            if now < retry_at {
                if stopping {
                    retry_at = now;
                } else {
                    queue.wait_for_change((retry_at - now).min(Duration::from_secs(1)));
                    continue;
                }
            }
            let mut still_failing = Vec::new();
            for session in session_retry.drain(..) {
                if let Err(error) = store.upsert_session(&session) {
                    mark_paused(&view, &error, clock_rejected);
                    still_failing.push(session);
                }
            }
            session_retry = still_failing;
            if !session_retry.is_empty() {
                if stopping {
                    break;
                }
                retry_at = Instant::now() + RETRY_AFTER;
                continue;
            }
            refresh_sessions(&view, &store);
        }

        if !retry.is_empty() {
            let now = Instant::now();
            if now < retry_at {
                if stopping {
                    retry_at = now;
                } else {
                    queue.wait_for_change((retry_at - now).min(Duration::from_secs(1)));
                    continue;
                }
            }
            let prepared = prepare(&retry, last_captured);
            let started = Instant::now();
            match store.insert_batch(&prepared.samples) {
                Ok(_) => {
                    let flush_micros = started.elapsed().as_micros() as u64;
                    last_captured = prepared.last_captured;
                    clock_rejected += prepared.rejected;
                    retry.clear();
                    mark_running(&view, &store, clock_rejected, flush_micros);
                    refresh_history(&view, &store);
                }
                Err(error) => {
                    mark_paused(&view, &error, clock_rejected);
                    if stopping {
                        break;
                    }
                    retry_at = Instant::now() + RETRY_AFTER;
                    continue;
                }
            }
        }

        // Session summaries are rare, ordered writes. Drain them before the
        // sample batch so closing the dashboard cannot leave a transition
        // waiting behind a full telemetry flush.
        let (items, stopped) = queue.pop_batch(config.flush_samples, config.flush_interval);
        let mut batch = Vec::new();
        let mut sessions = Vec::new();
        for item in items {
            match item {
                PendingItem::Sample(sample) => batch.push(sample),
                PendingItem::Session(session) => sessions.push(*session),
            }
        }
        let sessions_written = !sessions.is_empty();
        for session in sessions {
            if let Err(error) = store.upsert_session(&session) {
                session_retry.push(session);
                mark_paused(&view, &error, clock_rejected);
            }
        }
        if !session_retry.is_empty() {
            if stopping {
                break;
            }
            retry_at = Instant::now() + RETRY_AFTER;
            queue.wait_for_change(RETRY_AFTER.min(Duration::from_secs(1)));
            continue;
        }
        if sessions_written {
            let _ = store.prune_sessions(now_ms());
            refresh_sessions(&view, &store);
        }
        if !batch.is_empty() {
            let prepared = prepare(&batch, last_captured);
            let started = Instant::now();
            match store.insert_batch(&prepared.samples) {
                Ok(_) => {
                    let flush_micros = started.elapsed().as_micros() as u64;
                    last_captured = prepared.last_captured;
                    clock_rejected += prepared.rejected;
                    mark_running(&view, &store, clock_rejected, flush_micros);
                    refresh_history(&view, &store);
                }
                Err(error) => {
                    retry = batch;
                    mark_paused(&view, &error, clock_rejected);
                    if stopping {
                        break;
                    }
                    retry_at = Instant::now() + RETRY_AFTER;
                    continue;
                }
            }
        }

        if last_prune.elapsed() >= config.retention_interval {
            match store.prune(now_ms()) {
                Ok(_) => {
                    refresh_history(&view, &store);
                }
                Err(error) => mark_paused(&view, &error, clock_rejected),
            }
            last_prune = Instant::now();
        }

        if stopped && queue.is_empty() {
            break;
        }
    }

    let _ = store.checkpoint();
    if let Ok(mut view) = view.write() {
        view.recent.clear();
        if let Ok(stats) = store.stats() {
            view.status.rows = stats.rows;
            view.status.oldest_ms = stats.oldest_ms;
            view.status.db_bytes = stats.db_bytes;
            view.status.main_db_bytes = stats.main_bytes;
            view.status.wal_bytes = stats.wal_bytes;
        }
    }
}

struct PreparedBatch {
    samples: Vec<StoredSample>,
    last_captured: Option<u64>,
    rejected: u64,
}

fn prepare(batch: &[PendingSample], last_captured: Option<u64>) -> PreparedBatch {
    let mut samples = Vec::with_capacity(batch.len());
    let mut previous = last_captured;
    let mut last_accepted = last_captured;
    let mut rejected = 0;

    for pending in batch {
        let ts = pending.sample.captured_at_ms;
        if let Some(last) = previous
            && ts <= last
        {
            // A backwards or duplicate wall clock is not a gap and must not be
            // silently reordered. Keep the live sample, skip the stored one.
            rejected += 1;
            continue;
        }
        let gap_before_ms = previous.map_or(0, |last| {
            let delta = ts.saturating_sub(last);
            if delta > pending.interval_ms.saturating_mul(3) {
                delta
            } else {
                0
            }
        });
        samples.push(StoredSample::new(
            pending.sample.clone(),
            pending.interval_ms,
            gap_before_ms,
        ));
        previous = Some(ts);
        last_accepted = Some(ts);
    }

    PreparedBatch {
        samples,
        last_captured: last_accepted,
        rejected,
    }
}

fn mark_running(
    view: &Arc<RwLock<StoreView>>,
    store: &Store,
    clock_rejected: u64,
    flush_micros: u64,
) {
    if let Ok(mut view) = view.write() {
        view.status.state = StoreState::Running;
        view.status.message = None;
        view.status.clock_rejected = clock_rejected;
        view.status.last_flush_ms = Some(now_ms());
        view.status.last_flush_micros = flush_micros;
        view.status.flush_count += 1;
        view.status.avg_flush_micros = if view.status.flush_count == 1 {
            flush_micros
        } else {
            (view.status.avg_flush_micros * 4 + flush_micros) / 5
        };
        view.status.peak_flush_micros = view.status.peak_flush_micros.max(flush_micros);
        if let Ok(stats) = store.stats() {
            view.status.rows = stats.rows;
            view.status.oldest_ms = stats.oldest_ms;
            view.status.db_bytes = stats.db_bytes;
            view.status.main_db_bytes = stats.main_bytes;
            view.status.wal_bytes = stats.wal_bytes;
        }
    }
}

fn mark_paused(view: &Arc<RwLock<StoreView>>, error: &StoreError, clock_rejected: u64) {
    if let Ok(mut view) = view.write() {
        view.status.state = StoreState::Paused;
        view.status.message = Some(error.to_string());
        view.status.clock_rejected = clock_rejected;
    }
}

fn refresh_sessions(view: &Arc<RwLock<StoreView>>, store: &Store) {
    if let Ok(load) = store.load_sessions()
        && let Ok(mut view) = view.write()
    {
        view.sessions = load.sessions;
        view.session_note = if load.corrupt > 0 {
            Some(format!(
                "{} saved investigation summary could not be read and was ignored.",
                load.corrupt
            ))
        } else {
            None
        };
    }
}

fn refresh_history(view: &Arc<RwLock<StoreView>>, store: &Store) {
    if let Ok(points) = store.chart_points(now_ms(), CHART_POINTS)
        && let Ok(mut view) = view.write()
    {
        view.history = points;
        view.recent.clear();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

struct PendingSample {
    sample: MetricSample,
    interval_ms: u64,
}

enum PendingItem {
    Sample(PendingSample),
    Session(Box<InvestigationSession>),
}

struct Queue {
    state: Mutex<QueueState>,
    changed: Condvar,
    capacity: usize,
}

struct QueueState {
    items: VecDeque<PendingItem>,
    stopped: bool,
}

impl Queue {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(QueueState {
                items: VecDeque::with_capacity(capacity),
                stopped: false,
            }),
            changed: Condvar::new(),
            capacity,
        }
    }

    /// Returns `true` when an older item had to be dropped to make room.
    fn push(&self, item: PendingSample) -> bool {
        let (accepted, dropped) = self.push_item(PendingItem::Sample(item), true);
        if !accepted { true } else { dropped }
    }

    fn push_session(&self, session: InvestigationSession) -> bool {
        self.push_item(PendingItem::Session(Box::new(session)), false)
            .0
    }

    fn push_item(&self, item: PendingItem, can_drop_sample: bool) -> (bool, bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.stopped {
            return (false, false);
        }
        let mut dropped = false;
        if state.items.len() >= self.capacity {
            if can_drop_sample {
                state.items.pop_front();
                dropped = true;
            } else if let Some(position) = state
                .items
                .iter()
                .position(|queued| matches!(queued, PendingItem::Sample(_)))
            {
                state.items.remove(position);
                dropped = true;
            } else {
                return (false, false);
            }
        }
        state.items.push_back(item);
        self.changed.notify_one();
        (true, dropped)
    }

    fn pop_batch(&self, max: usize, wait: Duration) -> (Vec<PendingItem>, bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let deadline = Instant::now() + wait;
        while state.items.len() < max
            && !state.stopped
            && !state
                .items
                .iter()
                .any(|item| matches!(item, PendingItem::Session(_)))
        {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (next, _) = self
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
        }
        let take = state.items.len().min(max);
        let batch = state.items.drain(..take).collect();
        (batch, state.stopped)
    }

    fn wait_for_change(&self, wait: Duration) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = self
            .changed
            .wait_timeout(state, wait)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }

    fn stop(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.stopped = true;
        self.changed.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .stopped
    }

    fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .items
            .len()
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::fixtures::Scenarios;

    fn pending(seq: u64) -> PendingSample {
        let mut sample = Scenarios::new().count(1).build().remove(0);
        sample.seq = seq;
        sample.captured_at_ms = 1_700_000_000_000 + seq * 1_000;
        PendingSample {
            sample,
            interval_ms: 1_000,
        }
    }

    #[test]
    fn queue_is_bounded_and_drops_the_oldest() {
        let queue = Queue::new(3);
        assert!(!queue.push(pending(1)));
        assert!(!queue.push(pending(2)));
        assert!(!queue.push(pending(3)));
        assert!(queue.push(pending(4)), "oldest should be dropped");
        assert_eq!(queue.len(), 3);
        let (batch, _) = queue.pop_batch(3, Duration::from_millis(1));
        assert_eq!(batch.len(), 3);
        match (&batch[0], &batch[2]) {
            (PendingItem::Sample(first), PendingItem::Sample(last)) => {
                assert_eq!(first.sample.seq, 2);
                assert_eq!(last.sample.seq, 4);
            }
            _ => panic!("sample batch expected"),
        }
    }

    #[test]
    fn stop_wakes_the_writer_and_drains() {
        let queue = Arc::new(Queue::new(8));
        queue.push(pending(1));
        let waiter = Arc::clone(&queue);
        let thread = thread::spawn(move || waiter.pop_batch(8, Duration::from_secs(30)));
        thread::sleep(Duration::from_millis(50));
        queue.stop();
        let (batch, stopped) = thread.join().expect("writer thread");
        assert!(stopped);
        assert_eq!(batch.len(), 1);
    }
}
