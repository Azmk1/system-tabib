//! Integration tests for the diagnostic engine and its wire contract.
//!
//! Rule logic is exercised with the synthetic fixture builder. The collector and
//! sampling thread are tested against **real operating-system metrics** in
//! `doctor-platform/tests/platform.rs`, because a simulated reading would not
//! prove that the platform adapter works.

use doctor_core::diagnosis::HealthStatus;
use doctor_core::fixtures::Scenarios;
use doctor_core::rules;

/// One realistic timeline: idle → heavy load → recovery.
fn load_event_timeline() -> Vec<doctor_core::MetricSample> {
    Scenarios::new()
        .interval_ms(1_000)
        .count(52)
        .cpu(|i| if (12..32).contains(&i) { 94.0 } else { 9.0 })
        .build()
}

#[test]
fn finding_appears_during_the_event_and_clears_after_recovery() {
    let timeline = load_event_timeline();

    // Still warming up: the load has not started yet.
    let idle = rules::evaluate(&timeline[..10]);
    assert!(
        idle.findings
            .iter()
            .all(|f| f.rule_id != "cpu.sustained_high"),
        "idle history must produce no CPU finding"
    );

    // Load has been sustained for ~20s.
    let loaded = rules::evaluate(&timeline[..32]);
    let finding = loaded
        .findings
        .iter()
        .find(|f| f.rule_id == "cpu.sustained_high")
        .expect("sustained load must be reported");
    assert_eq!(finding.evidence[0].window_ms, Some(15_000));

    // Recovered: the window no longer contains the event, so the finding clears.
    let recovered = rules::evaluate(&timeline);
    assert!(
        recovered
            .findings
            .iter()
            .all(|f| f.rule_id != "cpu.sustained_high"),
        "a recovered machine must not keep reporting the past event"
    );
    assert_eq!(recovered.status, HealthStatus::Healthy);
}

#[test]
fn report_serializes_to_the_documented_wire_contract() {
    let timeline = load_event_timeline();
    let report = rules::evaluate(&timeline[..32]);
    let json = serde_json::to_value(&report).expect("report serializes");

    assert!(
        json["healthScore"].is_u64(),
        "healthScore must be camelCase"
    );
    assert_eq!(json["samplesAnalyzed"], 32);
    assert_eq!(json["evidenceSpanMs"], 31_000);
    assert_eq!(json["rulesEvaluated"], 3);
    assert_eq!(json["status"], "attention");

    let finding = &json["findings"][0];
    assert_eq!(finding["ruleId"], "cpu.sustained_high");
    assert_eq!(finding["severity"], "warning");
    assert_eq!(finding["confidence"], "high");
    assert!(
        finding["evidence"]
            .as_array()
            .is_some_and(|e| !e.is_empty())
    );
    assert!(finding["recommendation"].is_string());
    assert!(
        finding["limitations"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty())
    );
}
