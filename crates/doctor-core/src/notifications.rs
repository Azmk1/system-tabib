//! Deterministic notification policy.
//!
//! The rule engine decides what is true; this module decides whether the user
//! should be interrupted. It is pure apart from the policy state it mutates, so
//! every branch is testable with an injected clock.
//!
//! Runtime cooldowns prefer the monotonic clock. Persisted records use wall time
//! so a restart cannot forget them; a backwards wall clock is treated as "no
//! time has passed", which suppresses rather than bypasses.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::diagnosis::{
    Confidence, DiagnosticReport, Evidence, Finding, MIN_EVIDENCE_SPAN_MS, MIN_SAMPLES_FOR_VERDICT,
    Severity,
};

/// One critical notification per rule per 30 minutes.
pub const RULE_COOLDOWN_MS: u64 = 30 * 60 * 1_000;
/// No more than five submissions in any rolling hour, globally.
pub const GLOBAL_LIMIT: usize = 5;
pub const GLOBAL_WINDOW_MS: u64 = 60 * 60 * 1_000;
/// The dashboard decision list is deliberately small.
pub const MAX_DECISIONS: usize = 32;
const MAX_DELIVERIES: usize = 64;
const MAX_ACTIVE_KEYS: usize = 32;
const STALE_INTERVALS: u64 = 3;
const MIN_STALE_MS: u64 = 5_000;
const MAX_BODY_CHARS: usize = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPermission {
    Granted,
    Denied,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationReason {
    NotificationsDisabled,
    NotCritical,
    InsufficientEvidence,
    StaleFinding,
    CooldownActive,
    GlobalRateLimit,
    Snoozed,
    DuplicateActive,
    PermissionUnavailable,
    DeliveryFailed,
    /// The persisted policy state is unreadable. Delivery is paused until the
    /// user explicitly re-enables it; resetting cooldowns silently would make
    /// a damaged file a rate-limit bypass.
    PersistenceUncertain,
    /// The OS accepted the request. This is not proof that a toast was shown.
    SubmittedToWindows,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationSettings {
    pub enabled: bool,
    pub snoozed_until_ms: Option<u64>,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            snoozed_until_ms: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDelivery {
    pub rule_id: String,
    pub key: String,
    pub wall_ms: u64,
    /// Runtime-only monotonic timestamp. Never deserialized; after restart the
    /// conservative wall-clock comparison takes over.
    #[serde(skip)]
    pub mono_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDecision {
    pub decided_at_ms: u64,
    pub rule_id: String,
    pub key: String,
    pub title: String,
    pub severity: Severity,
    pub reason: NotificationReason,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationState {
    pub deliveries: Vec<NotificationDelivery>,
    pub active_keys: Vec<String>,
    pub decisions: Vec<NotificationDecision>,
}

impl NotificationState {
    fn sanitize(&mut self) {
        if self.deliveries.len() > MAX_DELIVERIES {
            let drop = self.deliveries.len() - MAX_DELIVERIES;
            self.deliveries.drain(0..drop);
        }
        let mut seen = BTreeSet::new();
        self.active_keys.retain(|key| seen.insert(key.clone()));
        if self.active_keys.len() > MAX_ACTIVE_KEYS {
            let drop = self.active_keys.len() - MAX_ACTIVE_KEYS;
            self.active_keys.drain(0..drop);
        }
        if self.decisions.len() > MAX_DECISIONS {
            let drop = self.decisions.len() - MAX_DECISIONS;
            self.decisions.drain(0..drop);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationPersisted {
    pub settings: NotificationSettings,
    pub state: NotificationState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    pub key: String,
    pub rule_id: String,
    pub title: String,
    pub body: String,
    pub severity: Severity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDashboard {
    pub enabled: bool,
    pub snoozed_until_ms: Option<u64>,
    pub permission: NotificationPermission,
    pub cooldown_ms: u64,
    pub global_limit: usize,
    pub global_window_ms: u64,
    /// Newest first.
    pub decisions: Vec<NotificationDecision>,
    pub evaluations: u64,
    pub last_evaluation_micros: u64,
    pub peak_evaluation_micros: u64,
    pub submitted: u64,
    pub failed: u64,
    pub queue_capacity: usize,
    pub dropped_reports: u64,
    pub detail: Option<String>,
}

impl NotificationDashboard {
    pub fn unavailable(detail: impl Into<String>) -> Self {
        Self {
            enabled: false,
            snoozed_until_ms: None,
            permission: NotificationPermission::Unavailable,
            cooldown_ms: RULE_COOLDOWN_MS,
            global_limit: GLOBAL_LIMIT,
            global_window_ms: GLOBAL_WINDOW_MS,
            decisions: Vec::new(),
            evaluations: 0,
            last_evaluation_micros: 0,
            peak_evaluation_micros: 0,
            submitted: 0,
            failed: 0,
            queue_capacity: 0,
            dropped_reports: 0,
            detail: Some(detail.into()),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EvaluationContext {
    pub now_wall_ms: u64,
    pub now_mono_ms: Option<u64>,
    pub interval_ms: u64,
    pub permission: NotificationPermission,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum PersistenceState {
    #[default]
    Healthy,
    Recovered,
    Uncertain,
}

#[derive(Debug, Clone, Default)]
pub struct NotificationPolicy {
    settings: NotificationSettings,
    state: NotificationState,
    dirty: bool,
    persistence: PersistenceState,
    persistence_detail: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotificationRuntimeStats {
    pub evaluations: u64,
    pub last_evaluation_micros: u64,
    pub peak_evaluation_micros: u64,
    pub submitted: u64,
    pub failed: u64,
    pub queue_capacity: usize,
    pub dropped_reports: u64,
}

impl NotificationPolicy {
    pub fn from_persisted(mut persisted: NotificationPersisted) -> Self {
        persisted.state.sanitize();
        Self {
            settings: persisted.settings,
            state: persisted.state,
            dirty: false,
            persistence: PersistenceState::Healthy,
            persistence_detail: None,
        }
    }

    /// A backup may predate an already submitted notification, so recovery
    /// remains paused until the user explicitly re-enables notifications.
    pub fn from_recovered(persisted: NotificationPersisted, detail: impl Into<String>) -> Self {
        let mut policy = Self::from_persisted(persisted);
        policy.settings.enabled = false;
        policy.persistence = PersistenceState::Recovered;
        policy.persistence_detail = Some(detail.into());
        policy
    }

    /// Conservative state for a damaged file with no valid backup. Delivery is
    /// disabled until an explicit user action successfully writes a new state.
    pub fn from_uncertain(detail: impl Into<String>) -> Self {
        let mut policy = Self::default();
        policy.settings.enabled = false;
        policy.persistence = PersistenceState::Uncertain;
        policy.persistence_detail = Some(detail.into());
        policy
    }

    pub fn persistence_uncertain(&self) -> bool {
        self.persistence != PersistenceState::Healthy
    }

    /// Recovery cannot reconstruct recent submissions. Reserve the whole global
    /// allowance for one hour before permitting new notifications.
    pub fn prepare_recovery(&mut self, now_wall_ms: u64) {
        self.state.deliveries.clear();
        for index in 0..GLOBAL_LIMIT {
            self.state.deliveries.push(NotificationDelivery {
                rule_id: format!("recovery.{index}"),
                key: format!("recovery.{index}"),
                wall_ms: now_wall_ms,
                mono_ms: None,
            });
        }
        self.dirty = true;
    }

    pub fn recovered(&self) -> bool {
        self.persistence == PersistenceState::Recovered
    }

    pub fn mark_persistence_healthy(&mut self) {
        if self.persistence != PersistenceState::Healthy {
            self.persistence = PersistenceState::Healthy;
            self.persistence_detail = None;
        }
    }

    /// A write failure pauses delivery rather than retrying once per report.
    /// Retrying a full disk every second would add I/O without making progress;
    /// the next explicit user action attempts the write again.
    pub fn mark_persistence_uncertain(&mut self, detail: impl Into<String>) {
        self.settings.enabled = false;
        self.persistence = PersistenceState::Uncertain;
        self.persistence_detail = Some(detail.into());
        self.dirty = false;
    }

    pub fn persisted(&self) -> NotificationPersisted {
        NotificationPersisted {
            settings: self.settings.clone(),
            state: self.state.clone(),
        }
    }

    pub fn settings(&self) -> &NotificationSettings {
        &self.settings
    }

    pub fn decisions(&self) -> &[NotificationDecision] {
        &self.state.decisions
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.settings.enabled != enabled {
            self.settings.enabled = enabled;
            self.dirty = true;
        }
    }

    pub fn snooze_until(&mut self, until_ms: u64) {
        if self.settings.snoozed_until_ms != Some(until_ms) {
            self.settings.snoozed_until_ms = Some(until_ms);
            self.dirty = true;
        }
    }

    pub fn resume(&mut self) {
        if self.settings.snoozed_until_ms.take().is_some() {
            self.dirty = true;
        }
    }

    pub fn dashboard(
        &self,
        permission: NotificationPermission,
        stats: NotificationRuntimeStats,
    ) -> NotificationDashboard {
        NotificationDashboard {
            enabled: self.settings.enabled,
            snoozed_until_ms: self.settings.snoozed_until_ms,
            permission,
            cooldown_ms: RULE_COOLDOWN_MS,
            global_limit: GLOBAL_LIMIT,
            global_window_ms: GLOBAL_WINDOW_MS,
            decisions: self.state.decisions.iter().rev().cloned().collect(),
            evaluations: stats.evaluations,
            last_evaluation_micros: stats.last_evaluation_micros,
            peak_evaluation_micros: stats.peak_evaluation_micros,
            submitted: stats.submitted,
            failed: stats.failed,
            queue_capacity: stats.queue_capacity,
            dropped_reports: stats.dropped_reports,
            detail: self.persistence_detail.clone(),
        }
    }

    /// Evaluates one report and returns the notifications that may be submitted.
    ///
    /// Reserve each request durably before calling the OS, then record the
    /// submission or failure without claiming that a banner was displayed.
    pub fn evaluate(
        &mut self,
        report: &DiagnosticReport,
        context: EvaluationContext,
    ) -> Vec<NotificationRequest> {
        self.prune_deliveries(context);
        let mut eligible: Vec<(&Finding, String)> = Vec::new();
        let mut current_keys = Vec::new();

        for finding in &report.findings {
            let key = notification_key(finding);
            if finding.severity != Severity::Critical {
                self.record_decision(
                    context.now_wall_ms,
                    finding,
                    &key,
                    NotificationReason::NotCritical,
                    None,
                );
                continue;
            }
            match eligibility(finding, report, context) {
                Ok(()) => {
                    current_keys.push(key.clone());
                    eligible.push((finding, key));
                }
                Err((reason, detail)) => {
                    self.record_decision(context.now_wall_ms, finding, &key, reason, Some(detail));
                }
            }
        }

        // A finding that is no longer an eligible critical candidate has
        // resolved for notification purposes. It may notify again if it recurs.
        let before = self.state.active_keys.len();
        let current: BTreeSet<&str> = current_keys.iter().map(String::as_str).collect();
        self.state
            .active_keys
            .retain(|key| current.contains(key.as_str()));
        if self.state.active_keys.len() != before {
            self.dirty = true;
        }

        if self.persistence_uncertain() {
            for (finding, key) in &eligible {
                self.record_decision(
                    context.now_wall_ms,
                    finding,
                    key,
                    NotificationReason::PersistenceUncertain,
                    self.persistence_detail.clone(),
                );
            }
            return Vec::new();
        }

        if !self.settings.enabled {
            for (finding, key) in &eligible {
                self.record_decision(
                    context.now_wall_ms,
                    finding,
                    key,
                    NotificationReason::NotificationsDisabled,
                    None,
                );
            }
            return Vec::new();
        }

        if context.permission != NotificationPermission::Granted {
            for (finding, key) in &eligible {
                self.record_decision(
                    context.now_wall_ms,
                    finding,
                    key,
                    NotificationReason::PermissionUnavailable,
                    Some(permission_detail(context.permission).into()),
                );
            }
            return Vec::new();
        }

        if let Some(until) = self.settings.snoozed_until_ms {
            if until > context.now_wall_ms {
                for (finding, key) in &eligible {
                    self.record_decision(
                        context.now_wall_ms,
                        finding,
                        key,
                        NotificationReason::Snoozed,
                        Some(format!("until {until}")),
                    );
                }
                return Vec::new();
            }
            self.settings.snoozed_until_ms = None;
            self.dirty = true;
        }

        let mut requests = Vec::new();
        let mut requested_rules: BTreeSet<&str> = BTreeSet::new();
        for (finding, key) in eligible {
            if self.state.active_keys.iter().any(|active| active == &key) {
                self.record_decision(
                    context.now_wall_ms,
                    finding,
                    &key,
                    NotificationReason::DuplicateActive,
                    None,
                );
                continue;
            }
            if requested_rules.contains(finding.rule_id.as_str())
                || self.cooldown_active(&finding.rule_id, context)
            {
                self.record_decision(
                    context.now_wall_ms,
                    finding,
                    &key,
                    NotificationReason::CooldownActive,
                    Some(format!(
                        "{} minute rule cooldown",
                        RULE_COOLDOWN_MS / 60_000
                    )),
                );
                continue;
            }
            if self.recent_delivery_count(context) + requests.len() >= GLOBAL_LIMIT {
                self.record_decision(
                    context.now_wall_ms,
                    finding,
                    &key,
                    NotificationReason::GlobalRateLimit,
                    Some(format!("{GLOBAL_LIMIT} per rolling hour")),
                );
                continue;
            }
            requests.push(NotificationRequest {
                key,
                rule_id: finding.rule_id.clone(),
                title: finding.title.clone(),
                body: notification_body(finding),
                severity: finding.severity,
            });
            requested_rules.insert(finding.rule_id.as_str());
        }
        requests
    }

    /// Persist this reservation before invoking the OS. A crash during delivery
    /// then consumes the allowance rather than allowing a duplicate on restart.
    pub fn reserve_submission(
        &mut self,
        request: &NotificationRequest,
        context: EvaluationContext,
    ) {
        self.state.deliveries.push(NotificationDelivery {
            rule_id: request.rule_id.clone(),
            key: request.key.clone(),
            wall_ms: context.now_wall_ms,
            mono_ms: context.now_mono_ms,
        });
        self.add_active(&request.key);
        self.dirty = true;
    }

    pub fn record_submitted(&mut self, request: &NotificationRequest, context: EvaluationContext) {
        if !self.state.deliveries.iter().any(|delivery| {
            delivery.key == request.key
                && delivery.wall_ms == context.now_wall_ms
                && delivery.mono_ms == context.now_mono_ms
        }) {
            self.reserve_submission(request, context);
        }
        self.state.decisions.push(NotificationDecision {
            decided_at_ms: context.now_wall_ms,
            rule_id: request.rule_id.clone(),
            key: request.key.clone(),
            title: request.title.clone(),
            severity: request.severity,
            reason: NotificationReason::SubmittedToWindows,
            detail: Some("submitted; Windows display not confirmed".into()),
        });
        self.trim_after_change();
        self.dirty = true;
    }

    pub fn record_failed(
        &mut self,
        request: &NotificationRequest,
        context: EvaluationContext,
        error: &str,
    ) {
        // Count the attempt as active so an unavailable OS cannot cause a
        // once-per-second retry storm. The episode must resolve before retrying.
        self.add_active(&request.key);
        self.state.decisions.push(NotificationDecision {
            decided_at_ms: context.now_wall_ms,
            rule_id: request.rule_id.clone(),
            key: request.key.clone(),
            title: request.title.clone(),
            severity: request.severity,
            reason: NotificationReason::DeliveryFailed,
            detail: Some(error.into()),
        });
        self.trim_after_change();
        self.dirty = true;
    }

    fn add_active(&mut self, key: &str) {
        if !self.state.active_keys.iter().any(|active| active == key) {
            self.state.active_keys.push(key.to_string());
        }
    }

    fn trim_after_change(&mut self) {
        if self.state.decisions.len() > MAX_DECISIONS {
            let drop = self.state.decisions.len() - MAX_DECISIONS;
            self.state.decisions.drain(0..drop);
        }
    }

    fn record_decision(
        &mut self,
        at_ms: u64,
        finding: &Finding,
        key: &str,
        reason: NotificationReason,
        detail: Option<String>,
    ) {
        if self
            .state
            .decisions
            .iter()
            .any(|decision| decision.key == key && decision.reason == reason)
        {
            return;
        }
        self.state.decisions.push(NotificationDecision {
            decided_at_ms: at_ms,
            rule_id: finding.rule_id.clone(),
            key: key.to_string(),
            title: finding.title.clone(),
            severity: finding.severity,
            reason,
            detail,
        });
        self.trim_after_change();
        self.dirty = true;
    }

    fn cooldown_active(&self, rule_id: &str, context: EvaluationContext) -> bool {
        self.state
            .deliveries
            .iter()
            .filter(|delivery| delivery.rule_id == rule_id)
            .map(|delivery| delivery_age(delivery, context))
            .min()
            .is_some_and(|age| age < RULE_COOLDOWN_MS)
    }

    fn recent_delivery_count(&self, context: EvaluationContext) -> usize {
        self.state
            .deliveries
            .iter()
            .filter(|delivery| delivery_age(delivery, context) < GLOBAL_WINDOW_MS)
            .count()
    }

    fn prune_deliveries(&mut self, context: EvaluationContext) {
        let before = self.state.deliveries.len();
        self.state
            .deliveries
            .retain(|delivery| delivery_age(delivery, context) <= GLOBAL_WINDOW_MS * 2);
        let after = self.state.deliveries.len();
        if self.state.deliveries.len() > MAX_DELIVERIES {
            let drop = self.state.deliveries.len() - MAX_DELIVERIES;
            self.state.deliveries.drain(0..drop);
        }
        if before != after {
            self.dirty = true;
        }
    }
}

fn notification_key(finding: &Finding) -> String {
    // A disk finding is per-volume; its title carries the volume. Other rules
    // have one subject per rule, so the rule id is the stable dedupe key.
    if finding.rule_id == "disk.low_space" {
        format!("{}|{}", finding.rule_id, finding.title)
    } else {
        finding.rule_id.clone()
    }
}

fn eligibility(
    finding: &Finding,
    report: &DiagnosticReport,
    context: EvaluationContext,
) -> Result<(), (NotificationReason, String)> {
    if finding.evidence.is_empty() {
        return Err((
            NotificationReason::InsufficientEvidence,
            "no evidence rows".into(),
        ));
    }
    if finding.limitations.is_empty() {
        return Err((
            NotificationReason::InsufficientEvidence,
            "no stated limitations".into(),
        ));
    }
    if finding.recommendation.trim().is_empty() {
        return Err((
            NotificationReason::InsufficientEvidence,
            "no supported investigation path".into(),
        ));
    }
    if finding.confidence != Confidence::High {
        return Err((
            NotificationReason::InsufficientEvidence,
            "confidence is not high".into(),
        ));
    }
    if finding
        .evidence
        .iter()
        .any(|evidence| evidence.source.trim().is_empty() || evidence.source == "unspecified")
    {
        return Err((
            NotificationReason::InsufficientEvidence,
            "evidence source is missing".into(),
        ));
    }
    // Capacity is a direct measurement; it does not need a trend window. CPU and
    // memory are trend findings and need the same evidence floor as the rules.
    if !finding.direct_measurement
        && (report.samples_analyzed < MIN_SAMPLES_FOR_VERDICT
            || report.evidence_span_ms < MIN_EVIDENCE_SPAN_MS)
    {
        return Err((
            NotificationReason::InsufficientEvidence,
            "contiguous evidence window is too short".into(),
        ));
    }
    let interval = context.interval_ms.max(1_000);
    let max_age = interval.saturating_mul(STALE_INTERVALS).max(MIN_STALE_MS);
    if report.generated_at_ms == 0
        || context.now_wall_ms < report.generated_at_ms
        || context.now_wall_ms - report.generated_at_ms > max_age
    {
        return Err((
            NotificationReason::StaleFinding,
            "the report is older than the current sampling window".into(),
        ));
    }
    Ok(())
}

fn permission_detail(permission: NotificationPermission) -> &'static str {
    match permission {
        NotificationPermission::Granted => "granted",
        NotificationPermission::Denied => "Windows denied notification permission",
        NotificationPermission::Unavailable => "notification API is unavailable",
    }
}

fn notification_body(finding: &Finding) -> String {
    let mut body = finding.summary.clone();
    if let Some(evidence) = finding.evidence.first() {
        body.push_str(" Evidence: ");
        body.push_str(&evidence_sentence(evidence));
    }
    if body.chars().count() > MAX_BODY_CHARS {
        body = body.chars().take(MAX_BODY_CHARS - 1).collect();
        body.push('…');
    }
    body
}

fn evidence_sentence(evidence: &Evidence) -> String {
    format!(
        "{} {}{} {} {}{} (source: {})",
        evidence.metric,
        format_number(evidence.observed),
        evidence.unit,
        evidence.comparator,
        format_number(evidence.threshold),
        evidence.unit,
        evidence.source
    )
}

fn format_number(value: f64) -> String {
    if value.fract().abs() < f64::EPSILON {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn delivery_age(delivery: &NotificationDelivery, context: EvaluationContext) -> u64 {
    if let (Some(recorded), Some(now)) = (delivery.mono_ms, context.now_mono_ms) {
        return now.saturating_sub(recorded);
    }
    // A future wall timestamp means the clock moved backwards. Treat it as
    // "just delivered" rather than allowing a restart or clock change to bypass
    // the cooldown.
    context.now_wall_ms.saturating_sub(delivery.wall_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(rule_id: &str, severity: Severity, confidence: Confidence, direct: bool) -> Finding {
        Finding {
            rule_id: rule_id.into(),
            severity,
            confidence,
            title: format!("{rule_id} title"),
            summary: format!("{rule_id} summary"),
            evidence: vec![
                Evidence::new("CPU busy time", 97.0, "%", 95.0, ">=")
                    .with_source("test collector")
                    .over_window(15_000),
            ],
            limitations: vec!["test limitation".into()],
            recommendation: "investigate the finding".into(),
            direct_measurement: direct,
        }
    }

    fn report(now: u64, findings: Vec<Finding>) -> DiagnosticReport {
        DiagnosticReport::from_findings(now, 20, MIN_EVIDENCE_SPAN_MS, 3, findings)
    }

    fn ctx(wall: u64, mono: u64) -> EvaluationContext {
        EvaluationContext {
            now_wall_ms: wall,
            now_mono_ms: Some(mono),
            interval_ms: 1_000,
            permission: NotificationPermission::Granted,
        }
    }

    #[test]
    fn warnings_and_info_never_notify() {
        for severity in [Severity::Info, Severity::Warning] {
            let mut policy = NotificationPolicy::default();
            let requests = policy.evaluate(
                &report(
                    10_000,
                    vec![finding(
                        "cpu.sustained_high",
                        severity,
                        Confidence::High,
                        false,
                    )],
                ),
                ctx(10_000, 0),
            );
            assert!(requests.is_empty());
            assert!(policy.decisions().iter().any(|decision| {
                decision.reason == NotificationReason::NotCritical && decision.severity == severity
            }));
        }
    }

    #[test]
    fn critical_needs_high_confidence_evidence_limits_and_action() {
        let mut policy = NotificationPolicy::default();
        let mut low = finding(
            "cpu.sustained_high",
            Severity::Critical,
            Confidence::Medium,
            false,
        );
        assert!(
            policy
                .evaluate(&report(10_000, vec![low.clone()]), ctx(10_000, 0))
                .is_empty()
        );

        low.confidence = Confidence::High;
        low.evidence.clear();
        assert!(
            policy
                .evaluate(&report(10_000, vec![low]), ctx(10_000, 0))
                .is_empty()
        );

        let mut no_limits = finding(
            "memory.sustained_high",
            Severity::Critical,
            Confidence::High,
            false,
        );
        no_limits.limitations.clear();
        assert!(
            policy
                .evaluate(&report(10_000, vec![no_limits]), ctx(10_000, 0))
                .is_empty()
        );

        let mut no_action = finding("disk.low_space", Severity::Critical, Confidence::High, true);
        no_action.recommendation.clear();
        assert!(
            policy
                .evaluate(&report(10_000, vec![no_action]), ctx(10_000, 0))
                .is_empty()
        );
    }

    #[test]
    fn one_critical_finding_submits_once_and_then_is_a_duplicate() {
        let mut policy = NotificationPolicy::default();
        let report = report(
            10_000,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let requests = policy.evaluate(&report, ctx(10_000, 0));
        assert_eq!(requests.len(), 1);
        assert!(requests[0].body.contains("Evidence: CPU busy time"));
        policy.record_submitted(&requests[0], ctx(10_000, 0));

        let second = policy.evaluate(&report, ctx(10_000, 1_000));
        assert!(second.is_empty());
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::DuplicateActive })
        );
    }

    #[test]
    fn resolved_then_recurring_obeys_the_thirty_minute_rule_cooldown() {
        let mut policy = NotificationPolicy::default();
        let critical = report(
            10_000,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let requests = policy.evaluate(&critical, ctx(10_000, 0));
        policy.record_submitted(&requests[0], ctx(10_000, 0));
        policy.evaluate(&report(20_000, vec![]), ctx(20_000, 1_000));

        let almost_report = report(
            10_000 + RULE_COOLDOWN_MS - 1,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let almost = policy.evaluate(
            &almost_report,
            ctx(10_000 + RULE_COOLDOWN_MS - 1, RULE_COOLDOWN_MS - 1),
        );
        assert!(almost.is_empty());
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::CooldownActive })
        );

        let after_report = report(
            10_000 + RULE_COOLDOWN_MS + 1,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let after = policy.evaluate(
            &after_report,
            ctx(10_000 + RULE_COOLDOWN_MS + 1, RULE_COOLDOWN_MS + 1),
        );
        assert_eq!(after.len(), 1);
    }

    #[test]
    fn global_limit_is_five_per_rolling_hour() {
        let mut policy = NotificationPolicy::default();
        let findings = (0..6)
            .map(|index| {
                finding(
                    &format!("rule.{index}"),
                    Severity::Critical,
                    Confidence::High,
                    false,
                )
            })
            .collect();
        let requests = policy.evaluate(&report(10_000, findings), ctx(10_000, 0));
        assert_eq!(requests.len(), GLOBAL_LIMIT);
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::GlobalRateLimit })
        );
    }

    #[test]
    fn multiple_critical_findings_are_batched_and_each_consumes_the_limit() {
        let mut policy = NotificationPolicy::default();
        let requests = policy.evaluate(
            &report(
                10_000,
                vec![
                    finding(
                        "cpu.sustained_high",
                        Severity::Critical,
                        Confidence::High,
                        false,
                    ),
                    finding(
                        "memory.sustained_high",
                        Severity::Critical,
                        Confidence::High,
                        false,
                    ),
                ],
            ),
            ctx(10_000, 0),
        );
        assert_eq!(requests.len(), 2);
        for request in &requests {
            policy.record_submitted(request, ctx(10_000, 0));
        }
        assert!(
            policy
                .evaluate(&report(10_001, vec![]), ctx(10_001, 1))
                .is_empty()
        );
        assert_eq!(policy.persisted().state.deliveries.len(), 2);
    }

    #[test]
    fn two_volumes_from_one_rule_in_a_single_report_do_not_bypass_the_cooldown() {
        let mut first = finding("disk.low_space", Severity::Critical, Confidence::High, true);
        first.title = "C: low".into();
        let mut second = finding("disk.low_space", Severity::Critical, Confidence::High, true);
        second.title = "D: low".into();
        let mut policy = NotificationPolicy::default();
        let requests = policy.evaluate(&report(10_000, vec![first, second]), ctx(10_000, 0));
        assert_eq!(requests.len(), 1);
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::CooldownActive })
        );
    }

    #[test]
    fn snooze_suppresses_and_resume_releases() {
        let mut policy = NotificationPolicy::default();
        policy.snooze_until(20_000);
        let critical = report(
            10_000,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        assert!(policy.evaluate(&critical, ctx(10_000, 0)).is_empty());
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::Snoozed })
        );

        policy.resume();
        assert_eq!(policy.evaluate(&critical, ctx(10_001, 1)).len(), 1);
    }

    #[test]
    fn disabled_and_denied_permission_are_explicit() {
        let critical = report(
            10_000,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let mut disabled = NotificationPolicy::default();
        disabled.set_enabled(false);
        assert!(disabled.evaluate(&critical, ctx(10_000, 0)).is_empty());
        assert!(
            disabled
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::NotificationsDisabled })
        );
        for permission in [
            NotificationPermission::Denied,
            NotificationPermission::Unavailable,
        ] {
            let mut blocked = NotificationPolicy::default();
            let blocked_ctx = EvaluationContext {
                permission,
                ..ctx(10_000, 0)
            };
            assert!(blocked.evaluate(&critical, blocked_ctx).is_empty());
            assert!(
                blocked.decisions().iter().any(|decision| {
                    decision.reason == NotificationReason::PermissionUnavailable
                })
            );
        }
    }

    #[test]
    fn stale_report_and_backward_wall_clock_are_suppressed() {
        let mut policy = NotificationPolicy::default();
        let old = report(
            1_000,
            vec![finding(
                "disk.low_space",
                Severity::Critical,
                Confidence::High,
                true,
            )],
        );
        assert!(policy.evaluate(&old, ctx(20_000, 0)).is_empty());
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::StaleFinding })
        );

        let mut policy = NotificationPolicy::default();
        let critical = report(
            10_000,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let requests = policy.evaluate(&critical, ctx(10_000, 100));
        policy.record_submitted(&requests[0], ctx(10_000, 100));
        // A backward wall clock does not make the active finding vanish.
        let backwards_report = report(
            1,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let backwards = policy.evaluate(&backwards_report, ctx(1, 101));
        assert!(backwards.is_empty());
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::DuplicateActive })
        );
    }

    #[test]
    fn forward_wall_clock_jump_does_not_evacuate_the_monotonic_cooldown() {
        let mut policy = NotificationPolicy::default();
        let first = report(
            10_000,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let requests = policy.evaluate(&first, ctx(10_000, 100));
        policy.record_submitted(&requests[0], ctx(10_000, 100));
        policy.evaluate(&report(20_000, vec![]), ctx(20_000, 200));

        let jumped = report(
            10_000 + GLOBAL_WINDOW_MS,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let suppressed = policy.evaluate(&jumped, ctx(10_000 + GLOBAL_WINDOW_MS, 201));
        assert!(suppressed.is_empty());
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::CooldownActive })
        );
    }

    #[test]
    fn restart_cannot_reset_the_five_per_hour_limit() {
        let mut policy = NotificationPolicy::default();
        let findings = (0..GLOBAL_LIMIT)
            .map(|index| {
                finding(
                    &format!("rule.{index}"),
                    Severity::Critical,
                    Confidence::High,
                    false,
                )
            })
            .collect();
        let requests = policy.evaluate(&report(10_000, findings), ctx(10_000, 0));
        for request in &requests {
            policy.record_submitted(request, ctx(10_000, 0));
        }
        let persisted = serde_json::to_string(&policy.persisted()).unwrap();
        let mut restarted =
            NotificationPolicy::from_persisted(serde_json::from_str(&persisted).unwrap());
        let sixth = report(
            10_001,
            vec![finding(
                "rule.six",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        assert!(restarted.evaluate(&sixth, ctx(10_001, 1_000)).is_empty());
        assert!(
            restarted
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::GlobalRateLimit })
        );
    }

    #[test]
    fn restart_preserves_cooldown_and_active_state() {
        let mut policy = NotificationPolicy::default();
        let critical = report(
            10_000,
            vec![finding(
                "memory.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let requests = policy.evaluate(&critical, ctx(10_000, 0));
        policy.record_submitted(&requests[0], ctx(10_000, 0));

        let persisted = serde_json::to_string(&policy.persisted()).unwrap();
        let mut restarted =
            NotificationPolicy::from_persisted(serde_json::from_str(&persisted).unwrap());
        let after = restarted.evaluate(&critical, ctx(10_000, 0));
        assert!(after.is_empty());
        assert!(
            restarted
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::DuplicateActive })
        );
    }

    #[test]
    fn delivery_failure_is_recorded_and_does_not_retry_in_a_storm() {
        let mut policy = NotificationPolicy::default();
        let critical = report(
            10_000,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        let requests = policy.evaluate(&critical, ctx(10_000, 0));
        policy.record_failed(&requests[0], ctx(10_000, 0), "toast unavailable");
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::DeliveryFailed })
        );
        assert!(policy.evaluate(&critical, ctx(10_000, 1_000)).is_empty());
    }

    #[test]
    fn decisions_are_bounded() {
        let mut policy = NotificationPolicy::default();
        for index in 0..100 {
            let mut warning = finding(
                &format!("rule.{index}"),
                Severity::Warning,
                Confidence::High,
                false,
            );
            warning.title = format!("warning {index}");
            policy.evaluate(&report(10_000, vec![warning]), ctx(10_000, 0));
        }
        assert!(policy.decisions().len() <= MAX_DECISIONS);
        assert!(policy.persisted().state.decisions.len() <= MAX_DECISIONS);
    }

    #[test]
    fn uncertain_persistence_blocks_delivery_and_is_explicit() {
        let mut policy = NotificationPolicy::from_uncertain("state is unreadable");
        assert!(!policy.settings().enabled);
        assert!(policy.persistence_uncertain());
        let critical = report(
            10_000,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        assert!(policy.evaluate(&critical, ctx(10_000, 0)).is_empty());
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::PersistenceUncertain })
        );
        assert!(
            policy
                .dashboard(
                    NotificationPermission::Granted,
                    NotificationRuntimeStats::default()
                )
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("unreadable"))
        );
    }

    #[test]
    fn recovered_state_stays_paused_until_explicit_repair() {
        let mut policy = NotificationPolicy::from_recovered(
            NotificationPersisted::default(),
            "recovered from backup",
        );
        assert!(policy.recovered());
        assert!(policy.persistence_uncertain());
        assert!(!policy.settings().enabled);
        assert!(!policy.dirty());
        assert_eq!(
            policy
                .dashboard(
                    NotificationPermission::Granted,
                    NotificationRuntimeStats::default()
                )
                .detail
                .as_deref(),
            Some("recovered from backup")
        );
        policy.mark_persistence_healthy();
        assert!(!policy.recovered());
        assert!(
            policy
                .dashboard(
                    NotificationPermission::Granted,
                    NotificationRuntimeStats::default()
                )
                .detail
                .is_none()
        );
    }

    #[test]
    fn disk_capacity_allows_short_history_but_cpu_does_not() {
        let mut policy = NotificationPolicy::default();
        let short = DiagnosticReport::from_findings(
            10_000,
            2,
            1_000,
            3,
            vec![finding(
                "disk.low_space",
                Severity::Critical,
                Confidence::High,
                true,
            )],
        );
        assert_eq!(policy.evaluate(&short, ctx(10_000, 0)).len(), 1);

        let mut policy = NotificationPolicy::default();
        let short_cpu = DiagnosticReport::from_findings(
            10_000,
            2,
            1_000,
            3,
            vec![finding(
                "cpu.sustained_high",
                Severity::Critical,
                Confidence::High,
                false,
            )],
        );
        assert!(policy.evaluate(&short_cpu, ctx(10_000, 0)).is_empty());
        assert!(
            policy
                .decisions()
                .iter()
                .any(|decision| { decision.reason == NotificationReason::InsufficientEvidence })
        );
    }
}
