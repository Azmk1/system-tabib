//! Slowdown investigation orchestration.
//!
//! This module owns no collector and no timer. It observes the existing 1 s
//! system sampler and 5 s process collector, keeps only a bounded live window,
//! and hands one summary document to the existing store writer at each state
//! transition. Closing the dashboard does not call into this module; quitting
//! does, so an unfinished session is preserved as interrupted.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use doctor_core::investigation::{
    InvestigationDashboard, InvestigationSession, MAX_BASELINE_MS, MAX_SAVED_SESSIONS,
    MAX_SESSION_PROCESSES, MAX_SESSION_SAMPLES, MAX_SLOWDOWN_MS, MIN_BASELINE_MS, MIN_SLOWDOWN_MS,
    SESSION_GAP_MS, SessionLimits, SessionSample, SessionState, close_without_comparison,
    complete_session, progress_for, select_session_processes,
};
use doctor_core::{MemoryMetrics, MetricSample, ProcessCollection};
use doctor_store::StoreSender;

struct ActiveSession {
    session: InvestigationSession,
    samples: Vec<SessionSample>,
    last_process_at_ms: u64,
}

struct ServiceState {
    active: Option<ActiveSession>,
    saved: Vec<InvestigationSession>,
    latest_system: Option<MetricSample>,
    message: Option<String>,
    counter: u64,
}

pub struct InvestigationService {
    sender: StoreSender,
    logical_cores: u32,
    state: Mutex<ServiceState>,
}

impl InvestigationService {
    pub fn new(sender: StoreSender, logical_cores: u32) -> Self {
        let note = sender.session_note();
        let mut saved = sender.sessions();
        let mut message = note;
        let mut recovered = Vec::new();
        for mut session in saved.drain(..) {
            if session.state.is_active() {
                session = close_without_comparison(
                    &session,
                    SessionState::Interrupted,
                    now_ms(),
                    "the application restarted before the investigation ended",
                    &[],
                );
                if !sender.persist_session(session.clone()) {
                    message = Some("the interrupted session could not be queued for saving".into());
                }
            }
            recovered.push(session);
        }
        sort_saved(&mut recovered);
        recovered.truncate(MAX_SAVED_SESSIONS);
        Self {
            sender,
            logical_cores: logical_cores.max(1),
            state: Mutex::new(ServiceState {
                active: None,
                saved: recovered,
                latest_system: None,
                message,
                counter: 0,
            }),
        }
    }

    pub fn dashboard(&self) -> InvestigationDashboard {
        let now = now_ms();
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.dashboard_locked(&state, now)
    }

    fn dashboard_locked(&self, state: &ServiceState, now: u64) -> InvestigationDashboard {
        let active = state
            .active
            .as_ref()
            .map(|active| progress_for(&active.session, &active.samples, now));
        InvestigationDashboard {
            active,
            latest: state.saved.first().cloned(),
            recent: state
                .saved
                .iter()
                .map(InvestigationSession::summary)
                .collect(),
            limits: SessionLimits::default(),
            message: state.message.clone().or_else(|| self.sender.session_note()),
        }
    }

    pub fn start(&self) -> Result<InvestigationDashboard, String> {
        let now = now_ms();
        {
            let mut state = self.lock_state();
            if state.active.is_some() {
                return Err("an investigation is already recording".into());
            }
            state.counter = state.counter.wrapping_add(1);
            let id = format!("session-{now}-{}", state.counter);
            let session = InvestigationSession::unmarked(id, now);
            let queued = self.sender.persist_session(session.clone());
            state.active = Some(ActiveSession {
                session,
                samples: Vec::new(),
                last_process_at_ms: 0,
            });
            if !queued {
                state.message = Some(
                    "the investigation is recording in memory, but could not be queued for saving"
                        .into(),
                );
            }
        }
        Ok(self.dashboard())
    }

    pub fn mark_slowdown(&self) -> Result<InvestigationDashboard, String> {
        let now = now_ms();
        {
            let mut state = self.lock_state();
            let active = state
                .active
                .as_mut()
                .ok_or("there is no active investigation")?;
            if active.session.state != SessionState::RecordingBaseline {
                return Err("the baseline has already been marked".into());
            }
            let elapsed = now.saturating_sub(active.session.started_at_ms);
            if elapsed < MIN_BASELINE_MS {
                return Err(format!(
                    "the baseline needs {} more seconds before it can be marked",
                    (MIN_BASELINE_MS - elapsed).div_ceil(1_000)
                ));
            }
            if elapsed > MAX_BASELINE_MS {
                let closed = close_without_comparison(
                    &active.session,
                    SessionState::Expired,
                    now,
                    "the baseline was not marked before the maximum baseline duration",
                    &active.samples,
                );
                let queued = self.sender.persist_session(closed.clone());
                push_saved(&mut state.saved, closed);
                state.active = None;
                if !queued {
                    state.message =
                        Some("the expired session could not be queued for saving".into());
                }
                return Err(
                    "the baseline expired before it was marked; start a new investigation".into(),
                );
            }
            active.session.marked_at_ms = Some(now);
            active.session.state = SessionState::RecordingSlowdown;
            active.session.state_reason = "recording the slowdown after the user mark".into();
            active.session.updated_at_ms = now;
            let queued = self.sender.persist_session(active.session.clone());
            if !queued {
                state.message =
                    Some("the mark is live, but the session could not be queued for saving".into());
            }
        }
        Ok(self.dashboard())
    }

    pub fn end(&self) -> Result<InvestigationDashboard, String> {
        let now = now_ms();
        {
            let mut state = self.lock_state();
            let active = state
                .active
                .as_mut()
                .ok_or("there is no active investigation")?;
            if active.session.state != SessionState::RecordingSlowdown {
                return Err("mark the slowdown before ending the investigation".into());
            }
            let mark = active.session.marked_at_ms.unwrap_or(now);
            let elapsed = now.saturating_sub(mark);
            if elapsed < MIN_SLOWDOWN_MS {
                return Err(format!(
                    "the slowdown window needs {} more seconds before it can be compared",
                    (MIN_SLOWDOWN_MS - elapsed).div_ceil(1_000)
                ));
            }
            let session = complete_session(
                active.session.id.clone(),
                active.session.started_at_ms,
                mark,
                now.min(mark.saturating_add(MAX_SLOWDOWN_MS)),
                &active.samples,
            );
            let queued = self.sender.persist_session(session.clone());
            push_saved(&mut state.saved, session);
            state.active = None;
            if !queued {
                state.message =
                    Some("the comparison is live, but could not be queued for saving".into());
            }
        }
        Ok(self.dashboard())
    }

    pub fn cancel(&self) -> Result<InvestigationDashboard, String> {
        let now = now_ms();
        {
            let mut state = self.lock_state();
            let Some(active) = state.active.take() else {
                return Err("there is no active investigation".into());
            };
            let closed = close_without_comparison(
                &active.session,
                SessionState::Interrupted,
                now,
                "the investigation was cancelled by the user",
                &active.samples,
            );
            let queued = self.sender.persist_session(closed.clone());
            push_saved(&mut state.saved, closed);
            if !queued {
                state.message = Some("the cancelled session could not be queued for saving".into());
            }
        }
        Ok(self.dashboard())
    }

    /// Called before the samplers stop. The session stays in memory until this
    /// method can queue its interrupted summary; the normal store shutdown
    /// drains that queue.
    pub fn shutdown(&self) {
        let now = now_ms();
        let mut state = self.lock_state();
        let Some(active) = state.active.take() else {
            return;
        };
        let closed = close_without_comparison(
            &active.session,
            SessionState::Interrupted,
            now,
            "the application exited before the investigation ended",
            &active.samples,
        );
        self.sender.persist_session(closed);
    }

    pub fn observe_system(&self, sample: &MetricSample) {
        let mut state = self.lock_state();
        if state
            .latest_system
            .as_ref()
            .is_none_or(|current| current.captured_at_ms <= sample.captured_at_ms)
        {
            state.latest_system = Some(sample.clone());
        }
    }

    pub fn observe_processes(&self, collection: &ProcessCollection) {
        let now = collection.captured_at_ms;
        let mut state = self.lock_state();
        let system = state
            .latest_system
            .as_ref()
            .filter(|sample| now.saturating_sub(sample.captured_at_ms) <= SESSION_GAP_MS)
            .cloned();
        let Some(active) = state.active.as_mut() else {
            return;
        };
        let gap_before_ms = if active.last_process_at_ms == 0 {
            0
        } else {
            let delta = now.saturating_sub(active.last_process_at_ms);
            if delta > SESSION_GAP_MS { delta } else { 0 }
        };
        let sample = combine_sample(
            now,
            self.logical_cores,
            system.as_ref(),
            collection,
            gap_before_ms,
        );
        active.last_process_at_ms = now;
        active.samples.push(sample);
        if active.samples.len() > MAX_SESSION_SAMPLES {
            active.samples.remove(0);
        }

        if active.session.state == SessionState::RecordingBaseline
            && now.saturating_sub(active.session.started_at_ms) > MAX_BASELINE_MS
        {
            let closed = close_without_comparison(
                &active.session,
                SessionState::Expired,
                now,
                "the baseline was not marked before the maximum baseline duration",
                &active.samples,
            );
            let queued = self.sender.persist_session(closed.clone());
            push_saved(&mut state.saved, closed);
            state.active = None;
            if !queued {
                state.message = Some("the expired session could not be queued for saving".into());
            }
        } else if active.session.state == SessionState::RecordingSlowdown
            && active
                .session
                .marked_at_ms
                .is_some_and(|mark| now.saturating_sub(mark) >= MAX_SLOWDOWN_MS)
        {
            let mark = active.session.marked_at_ms.unwrap_or(now);
            let session = complete_session(
                active.session.id.clone(),
                active.session.started_at_ms,
                mark,
                now,
                &active.samples,
            );
            let queued = self.sender.persist_session(session.clone());
            push_saved(&mut state.saved, session);
            state.active = None;
            if !queued {
                state.message =
                    Some("the completed comparison could not be queued for saving".into());
            }
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ServiceState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn combine_sample(
    captured_at_ms: u64,
    logical_cores: u32,
    system: Option<&MetricSample>,
    collection: &ProcessCollection,
    gap_before_ms: u64,
) -> SessionSample {
    let memory = collection.memory.as_ref();
    let memory_fallback: Option<&MemoryMetrics> = system.map(|sample| &sample.memory);
    let total = memory
        .map(|value| value.total_physical_bytes)
        .or_else(|| memory_fallback.map(|value| value.total_bytes));
    let available = memory
        .map(|value| value.available_physical_bytes)
        .or_else(|| memory_fallback.map(|value| value.available_bytes));
    let used_pct =
        system
            .map(|sample| sample.memory.used_pct)
            .or_else(|| match (total, available) {
                (Some(total), Some(available)) if total > 0 => {
                    Some(((total.saturating_sub(available)) as f64 / total as f64 * 100.0) as f32)
                }
                _ => None,
            });
    SessionSample {
        captured_at_ms,
        logical_cores,
        cpu_total_pct: system.map(|sample| sample.cpu.total_usage_pct),
        physical_total_bytes: total,
        physical_used_pct: used_pct,
        available_bytes: available,
        commit_used_bytes: memory.map(|value| value.committed_bytes),
        commit_limit_bytes: memory.map(|value| value.commit_limit_bytes),
        process_private_committed_sum_bytes: memory
            .map(|value| value.process_private_committed_sum_bytes),
        process_working_set_sum_bytes: memory.map(|value| value.process_working_set_sum_bytes),
        process_count: collection.process_count,
        denied_count: collection.denied_count,
        gap_before_ms,
        processes: select_session_processes(&collection.processes, MAX_SESSION_PROCESSES),
    }
}

fn push_saved(saved: &mut Vec<InvestigationSession>, session: InvestigationSession) {
    saved.retain(|existing| existing.id != session.id);
    saved.push(session);
    sort_saved(saved);
    saved.truncate(MAX_SAVED_SESSIONS);
}

fn sort_saved(saved: &mut [InvestigationSession]) {
    saved.sort_by(|a, b| {
        b.updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::investigation::MAX_SESSION_PROCESSES;

    #[test]
    fn sample_combines_system_and_process_evidence_without_zeros() {
        let system = doctor_core::fixtures::Scenarios::new()
            .count(1)
            .build()
            .remove(0);
        let collection = ProcessCollection {
            captured_at_ms: system.captured_at_ms,
            processes: Vec::new(),
            process_count: 0,
            observed_count: 0,
            denied_count: 4,
            memory: None,
            error: None,
        };
        let sample = combine_sample(system.captured_at_ms, 8, Some(&system), &collection, 0);
        assert_eq!(sample.logical_cores, 8);
        assert!(sample.cpu_total_pct.is_some());
        assert!(sample.available_bytes.is_some());
        assert_eq!(sample.denied_count, 4);
        assert!(sample.processes.len() <= MAX_SESSION_PROCESSES);
    }

    #[test]
    fn saved_sessions_are_newest_first_and_bounded() {
        let mut saved: Vec<InvestigationSession> = (0..20)
            .map(|index| InvestigationSession::unmarked(format!("s-{index}"), index))
            .collect();
        sort_saved(&mut saved);
        saved.truncate(MAX_SAVED_SESSIONS);
        assert_eq!(saved.len(), MAX_SAVED_SESSIONS);
        assert_eq!(saved[0].id, "s-19");
    }
}
