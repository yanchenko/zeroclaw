//! Hosted, provider-free contract proof for the actual weekly QA SOP fixture.
//! Results and an HTTP approval principal are synthesized; no runtime agent,
//! network provider, real transport authentication, scheduler or side effect runs.
use std::{collections::BTreeSet, fs, path::PathBuf};

use serde_json::{Value, json};
use zeroclaw_config::schema::SopConfig;
use zeroclaw_sop::sop::{
    approval::{ApprovalDecision, ApprovalPrincipal, BrokerOutcome, ResolveOutcome},
    engine::{SopEngine, now_iso8601},
    graph::{FlowRole, PinClass, SopGraph, SopGraphExt},
    scope::resolve_excluded,
    types::{
        SopEvent, SopExecutionMode, SopRunAction, SopRunStatus, SopStep, SopStepResult,
        SopStepStatus, SopTriggerSource,
    },
    validate_sop_strict,
};

const NAME: &str = "weekly-test-quality";
const REV: &str = "21873db6e76ec43ad8bb5e5b5f177b20592e1461";
const OWNER: &str = "synthetic-pilot-owner";
const FIXTURE: &str = "fixtures/weekly-test-quality/";

fn engine() -> (tempfile::TempDir, SopEngine) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sops").join(NAME);
    fs::create_dir_all(&dir).unwrap();
    // Use exact fixture Markdown/TOML bytes from the checked-in probe.
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join(FIXTURE);
    for name in ["SOP.toml", "SOP.md"] {
        fs::copy(fixture.join(name), dir.join(name)).unwrap();
    }
    let cfg: SopConfig = serde_json::from_value(json!({
        "sops_dir": "sops",
        "persist_runs": false,
        "step_schema_enforce": true,
        "step_scope_enforce": true,
        "step_mandatory_tools": [],
        "approval_mode": "out_of_band_required",
        "approval_timeout_action": "escalate",
        "approval": {
            "groups": {"qa-owner": {"members": [format!("http:{OWNER}")]}},
            "policies": {"qa-handoff": {"required_group": "qa-owner", "quorum": 1}}
        }
    }))
    .unwrap();
    let mut e = SopEngine::new(cfg);
    e.reload(root.path());
    assert_eq!(e.sops().len(), 1, "real loader must accept exactly the pilot SOP");
    (root, e)
}

fn fixture(positive: bool) -> Value {
    let data = if positive {
        include_str!("fixtures/weekly-test-quality/duplicate.json")
    } else {
        include_str!("fixtures/weekly-test-quality/incomplete.json")
    };
    let data: Value = serde_json::from_str(data).unwrap();
    assert_eq!(data["base_sha"], REV);
    assert_eq!(data["run_kind"], "fixture");
    let source = data["source"].as_array().unwrap();
    let has_weak = source.iter().any(|s| s["path"] == "tests/integration/agent.rs");
    let has_strong = source
        .iter()
        .any(|s| s["path"] == "tests/integration/agent_robustness.rs");
    assert_eq!(has_weak, positive);
    assert!(has_strong);
    data
}

fn audit(positive: bool) -> Value {
    let data = fixture(positive);
    let candidates = if positive {
        json!([{
            "candidate_id":"unknown-tool-redundant-smoke",
            "weaker_test":"e2e_unknown_tool_recovery",
            "stronger_test":"agent_handles_nonexistent_tool_gracefully",
            "production_path":"build_agent -> NativeToolDispatcher -> Agent::turn -> unknown-tool result",
            "proof":"Same absent-tool class; weaker test only checks nonempty final response; stronger checks exact error, result ID and two model requests.",
            "retained_contract":"Unknown-tool result delivered to model, then exact recovery response.",
            "evidence_refs":["tests/integration/agent.rs:151-169","tests/integration/agent_robustness.rs:10-39,74-87","tests/support/helpers.rs:49-60","tests/support/mock_model_provider.rs:56-71"]
        }])
    } else {
        json!([])
    };
    json!({
        "run_kind":"fixture",
        "fixture_case":data["fixture_case"],
        "base_sha":data["base_sha"],
        "status":if positive {"ok"} else {"blocked"},
        "scope":data["scope"],
        "candidates":candidates,
        "reason":if positive {"same path with stronger assertions"} else {"comparison source absent"}
    })
}

fn triage(positive: bool) -> Value {
    let data = fixture(positive);
    json!({
        "run_kind":"fixture",
        "fixture_case":data["fixture_case"],
        "base_sha":data["base_sha"],
        "decision":if positive {"review_plan"} else {"stop"},
        "candidate_id":if positive {"unknown-tool-redundant-smoke"} else {""},
        "proposed_change":if positive {"Remove tests/integration/agent.rs:151-169 and retain the stronger robustness test."} else {""},
        "retained_contract":if positive {"Exact unknown-tool error, tool_call_id, two model requests and recovery response."} else {""},
        "evidence_refs":if positive {json!(["tests/integration/agent.rs:151-169","tests/integration/agent_robustness.rs:10-39,74-87"])} else {json!([])},
        "checks_to_run":if positive {json!([
            "cargo test --locked -p zeroclaw --test integration integration::agent::e2e_unknown_tool_recovery -- --exact",
            "cargo test --locked -p zeroclaw --test integration integration::agent_robustness::agent_handles_nonexistent_tool_gracefully -- --exact",
            "cargo fmt --all -- --check","git diff --check"
        ])} else {json!([])},
        "validation_status":"not_run",
        "duplicate_check_status":"not_run",
        "reason":if positive {"source-backed proposal, no execution"} else {"comparison source absent"}
    })
}

fn completed(n: u32, agent: &str, output: &Value) -> SopStepResult {
    SopStepResult {
        step_number: n,
        status: SopStepStatus::Completed,
        output: output.to_string(),
        started_at: now_iso8601(),
        completed_at: Some(now_iso8601()),
        effective_agent: Some(agent.to_string()),
        tool_calls: Vec::new(),
    }
}

fn assert_role_scope(step: &SopStep, number: u32, alias: &str) {
    assert_eq!(step.number, number);
    assert_eq!(step.agent.as_deref(), Some(alias));
    let scope = step.scope.as_ref().expect("explicit read-only scope");
    assert_eq!(scope.allow.as_ref().unwrap(), &vec!["file_read".to_string()]);
    let names = ["file_read", "file_write", "shell", "sop_status"]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    // The actual scope resolver narrows the offered registry. This is not
    // a claim that a live agent or dispatcher was invoked.
    assert_eq!(
        resolve_excluded(&names, scope, None, &[]),
        vec!["file_write".to_string(), "shell".to_string(), "sop_status".to_string()]
    );
}

fn execute(action: SopRunAction, number: u32, alias: &str) -> (String, String) {
    match action {
        SopRunAction::ExecuteStep { run_id, step, context, .. } => {
            assert_role_scope(&step, number, alias);
            (run_id, context)
        }
        other => panic!("expected ExecuteStep({number}), got {other:?}"),
    }
}

fn start(e: &mut SopEngine) -> String {
    let (id, _) = execute(
        e.start_run(NAME, SopEvent {
            source: SopTriggerSource::Manual,
            topic: None,
            payload: None,
            timestamp: now_iso8601(),
        }).unwrap(),
        1,
        "qa-audit",
    );
    assert_eq!(e.get_run(&id).unwrap().status, SopRunStatus::Running);
    id
}

fn advance_audit(e: &mut SopEngine, id: &str, positive: bool) {
    let result = audit(positive);
    let (_, context) = execute(
        e.advance_step(id, completed(1, "qa-audit", &result)).unwrap(),
        2,
        "qa-triage",
    );
    assert!(context.contains(&format!("Previous: Step 1 completed — {result}")));
}

fn advance_to_gate(e: &mut SopEngine, id: &str) -> Value {
    advance_audit(e, id, true);
    let plan = triage(true);
    let action = e.advance_step(id, completed(2, "qa-triage", &plan)).unwrap();
    match action {
        SopRunAction::WaitApproval { run_id, step, context } => {
            assert_eq!(run_id, id);
            assert_role_scope(&step, 4, "qa-handoff");
            assert_eq!(step.policy.as_deref(), Some("qa-handoff"));
            assert!(context.contains(&format!("Previous: Step 2 completed — {plan}")));
        }
        other => panic!("expected owner gate, got {other:?}"),
    }
    assert_eq!(e.get_run(id).unwrap().status, SopRunStatus::WaitingApproval);
    plan
}

fn completed_steps(e: &SopEngine, id: &str) -> Vec<u32> {
    e.get_run(id).unwrap().step_results.iter()
        .filter(|s| s.status == SopStepStatus::Completed)
        .map(|s| s.step_number)
        .collect()
}

#[test]
fn actual_parser_graph_and_scope() {
    let (_root, e) = engine();
    let sop = e.get_sop(NAME).unwrap();
    let validation = validate_sop_strict(sop);
    assert!(validation.is_ok(), "actual SOP authoring validation: {validation:?}");
    assert_eq!(sop.execution_mode, SopExecutionMode::Auto);
    assert_eq!(sop.triggers.len(), 1);
    assert_eq!(sop.triggers[0].source(), SopTriggerSource::Manual);
    assert_eq!(sop.steps.len(), 4);
    assert_eq!(sop.steps[1].routing.switch.len(), 2);
    assert_eq!(sop.steps[1].routing.switch[0].goto, Some(4));
    assert_eq!(sop.steps[1].routing.switch[1].goto, Some(3));
    assert!(sop.steps[1].routing.switch[1].when.is_none());
    for (index, alias) in ["qa-audit", "qa-triage", "qa-triage", "qa-handoff"].into_iter().enumerate() {
        assert_role_scope(&sop.steps[index], (index + 1) as u32, alias);
    }
    assert!(sop.steps[2].routing.terminal && sop.steps[3].routing.terminal);
    assert!(sop.steps[3].requires_confirmation);
    let graph = SopGraph::from_sop(sop);
    assert!(!graph.has_errors(), "{:?}", graph.diagnostics);
    let edges: BTreeSet<_> = graph.wires.iter()
        .filter(|w| w.class == PinClass::Flow && w.from_step <= 4 && w.to_step <= 4)
        .map(|w| (w.from_step, w.to_step))
        .collect();
    assert_eq!(edges, BTreeSet::from([(1,2),(2,3),(2,4)]));
    let entries: Vec<_> = graph.wires.iter()
        .filter(|w| w.flow_role == Some(FlowRole::Trigger))
        .map(|w| w.to_step).collect();
    assert_eq!(entries, vec![1]);
}

#[test]
fn incomplete_source_runs_stop_terminal_without_gate() {
    let (_root, mut e) = engine();
    let id = start(&mut e);
    advance_audit(&mut e, &id, false);
    let plan = triage(false);
    let (_, context) = execute(
        e.advance_step(&id, completed(2, "qa-triage", &plan)).unwrap(),
        3,
        "qa-triage",
    );
    assert!(context.contains(&format!("Previous: Step 2 completed — {plan}")));
    let output = json!({"run_kind":"fixture","base_sha":REV,"status":"stopped","reason":"comparison source absent"});
    let action = e.advance_step(&id, completed(3, "qa-triage", &output)).unwrap();
    assert!(matches!(action, SopRunAction::Completed { .. }));
    assert_eq!(e.get_run(&id).unwrap().status, SopRunStatus::Completed);
    assert_eq!(completed_steps(&e, &id), vec![1,2,3]);
}

#[test]
fn complete_source_waits_for_authorized_handoff_then_completes() {
    let (_root, mut e) = engine();
    let id = start(&mut e);
    let plan = advance_to_gate(&mut e, &id);
    assert_eq!(completed_steps(&e, &id), vec![1,2]);
    // Direct step completion cannot bypass the gate.
    assert!(e.advance_step(&id, completed(4, "qa-handoff", &plan)).is_err());
    let denied = e.resolve_via_broker(
        &id, ApprovalDecision::Approve, ApprovalPrincipal::http(Some("synthetic-other".into()))
    ).unwrap();
    assert!(matches!(denied, BrokerOutcome::NotAuthorized { .. }));
    assert_eq!(e.get_run(&id).unwrap().status, SopRunStatus::WaitingApproval);
    // The principal is synthetic, not proof of HTTP authentication.
    let outcome = e.resolve_via_broker(
        &id, ApprovalDecision::Approve, ApprovalPrincipal::http(Some(OWNER.into()))
    ).unwrap();
    let action = match outcome {
        BrokerOutcome::Resolved(ResolveOutcome::Resumed(action)) => *action,
        other => panic!("expected authorized resume, got {other:?}"),
    };
    let (_, context) = execute(action, 4, "qa-handoff");
    assert!(context.contains(&format!("Previous: Step 2 completed — {plan}")));
    assert_eq!(plan["validation_status"], "not_run");
    assert_eq!(plan["duplicate_check_status"], "not_run");
    let action = e.advance_step(&id, completed(4, "qa-handoff", &plan)).unwrap();
    assert!(matches!(action, SopRunAction::Completed { .. }));
    let run = e.get_run(&id).unwrap();
    assert_eq!(run.status, SopRunStatus::Completed);
    assert_eq!(completed_steps(&e, &id), vec![1,2,4]);
    assert_eq!(serde_json::from_str::<Value>(&run.step_results.last().unwrap().output).unwrap(), plan);
    assert!(run.step_results.iter().all(|r| r.tool_calls.is_empty()));
}

#[test]
fn authorized_denial_cancels_before_handoff() {
    let (_root, mut e) = engine();
    let id = start(&mut e);
    advance_to_gate(&mut e, &id);
    let outcome = e.resolve_via_broker(
        &id,
        ApprovalDecision::Deny { reason: Some("fixture operator denies handoff".into()) },
        ApprovalPrincipal::http(Some(OWNER.into())),
    ).unwrap();
    assert!(matches!(outcome, BrokerOutcome::Resolved(ResolveOutcome::Denied)));
    assert_eq!(e.get_run(&id).unwrap().status, SopRunStatus::Cancelled);
    assert_eq!(completed_steps(&e, &id), vec![1,2]);
}

#[test]
fn missing_required_field_fails_before_triage() {
    let (_root, mut e) = engine();
    let id = start(&mut e);
    let mut malformed = audit(true);
    malformed.as_object_mut().unwrap().remove("base_sha");
    let action = e.advance_step(&id, completed(1, "qa-audit", &malformed)).unwrap();
    assert!(matches!(action, SopRunAction::Failed { ref reason, .. } if reason.contains("output schema validation failed")));
    assert_eq!(e.get_run(&id).unwrap().status, SopRunStatus::Failed);
    assert!(!completed_steps(&e, &id).contains(&2));
}
