use giga_harness::{
    agent::Execution,
    extensions::{
        api_budget::{ApiBudgetConfig, ApiBudgetManager},
        hooks_engine::{HookAction, HookCondition, HookEvent, HookFilters, HookRule, HooksEngine},
        orchestrator::{
            GigaOrchestrator, NodeStatus, OrchestrationMode, OrchestratorConfig, OrchestratorNode,
        },
        plugin_runtime::{
            PluginEntryPoint, PluginLifecycleState, PluginResourceLimits, PluginRuntime,
            PluginRuntimeManifest, PluginRuntimePermissions, PluginToolDef,
        },
        subagent_runtime::{get_builtin_profile, SubagentRuntime, SubagentServices, SubagentTaskRequest},
        workflow_engine::{
            FailurePolicy, StepCondition, StepExecutionOutput, StepExecutor, StepStatus,
            WorkflowDefinition, WorkflowEngine, WorkflowStatus, WorkflowStep,
        },
    },
    provider::{Provider, Source},
    store::{PermissionProfile, Run, Settings, Store},
};
use serde_json::Value;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio_util::sync::CancellationToken;

fn mock_settings(workspace: &std::path::Path) -> Settings {
    Settings {
        source: Source::Mock,
        model: "giga-harness-mock".into(),
        workspace: workspace.to_string_lossy().to_string(),
        permission_profile: PermissionProfile::Workspace,
        ..Settings::default()
    }
}

#[tokio::test]
async fn scenario_a_developer_plus_reviewer() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("project-a");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("lib.rs"), "pub fn add(a: i32, b: i32) -> i32 { a + b }").unwrap();

    let store = Store::open(temp.path().join("giga.db")).unwrap();
    let orch = GigaOrchestrator::new(store).unwrap();
    let settings = mock_settings(&ws);
    let exec = Execution::current_process(false).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();

    let session = orch
        .run_task(
            "Реализуй функцию умножения в lib.rs",
            OrchestratorConfig {
                mode: OrchestrationMode::DeveloperReviewer,
                total_token_budget: 80_000,
                ..OrchestratorConfig::default()
            },
            None,
            &settings,
            &exec,
            provider,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(session.status, "completed");
    assert_eq!(session.nodes.len(), 3);
    assert_eq!(session.nodes[0].id, "dev");
    assert_eq!(session.nodes[1].id, "review");
    assert_eq!(session.nodes[2].id, "fix");
    assert!(session.nodes.iter().all(|n| n.status == NodeStatus::Completed));
}

#[tokio::test]
async fn scenario_b_website_team() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("website-b");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("index.html"), "<html><body><h1>Site</h1></body></html>").unwrap();

    let store = Store::open(temp.path().join("giga.db")).unwrap();
    let orch = GigaOrchestrator::new(store).unwrap();
    let settings = mock_settings(&ws);
    let exec = Execution::current_process(false).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();

    let session = orch
        .run_task(
            "Создай сайт портфолио",
            OrchestratorConfig {
                mode: OrchestrationMode::SequentialTeam,
                total_token_budget: 90_000,
                ..OrchestratorConfig::default()
            },
            None,
            &settings,
            &exec,
            provider,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(session.status, "completed");
    assert_eq!(session.nodes[0].profile_id, "architect");
    assert_eq!(session.nodes[1].profile_id, "frontend_developer");
    assert_eq!(session.nodes[2].profile_id, "qa_engineer");
}

#[tokio::test]
async fn scenario_c_complex_bug_fix() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("bugfix-c");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("parser.rs"), "pub fn parse(s: &str) -> usize { s.len() }").unwrap();

    let store = Store::open(temp.path().join("giga.db")).unwrap();
    let orch = GigaOrchestrator::new(store).unwrap();
    let settings = mock_settings(&ws);
    let exec = Execution::current_process(false).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();

    let session = orch
        .run_task(
            "Исправь ошибку переполнения в parser.rs",
            OrchestratorConfig {
                mode: OrchestrationMode::Supervisor,
                total_token_budget: 90_000,
                ..OrchestratorConfig::default()
            },
            None,
            &settings,
            &exec,
            provider,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(session.status, "completed");
    assert_eq!(session.nodes[0].profile_id, "researcher");
    assert_eq!(session.nodes[1].profile_id, "senior_developer");
    assert_eq!(session.nodes[2].profile_id, "qa_engineer");
}

#[tokio::test]
async fn scenario_d_workflow_crash_and_checkpoint_resume() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("giga.db");

    let def = WorkflowDefinition {
        id: "crash-resume".into(),
        name: "Crash Resume".into(),
        description: "Test checkpoint recovery".into(),
        mode: giga_harness::agent::Mode::Agent,
        permission_profile: PermissionProfile::Workspace,
        max_tokens: 50_000,
        max_parallel: 1,
        steps: vec![
            WorkflowStep {
                id: "step1".into(),
                title: "Step 1".into(),
                prompt: "Do 1".into(),
                mode: None,
                role: None,
                depends_on: vec![],
                condition: StepCondition::Always,
                max_retries: 0,
                on_failure: FailurePolicy::FailWorkflow,
                requires_approval: false,
                token_budget: None,
                tool_hints: vec![],
            },
            WorkflowStep {
                id: "step2".into(),
                title: "Step 2".into(),
                prompt: "Do 2".into(),
                mode: None,
                role: None,
                depends_on: vec!["step1".into()],
                condition: StepCondition::OnSuccess { step_id: "step1".into() },
                max_retries: 0,
                on_failure: FailurePolicy::FailWorkflow,
                requires_approval: false,
                token_budget: None,
                tool_hints: vec![],
            },
        ],
    };

    let step1_runs = Arc::new(AtomicUsize::new(0));
    let step1_clone = step1_runs.clone();
    let cancel1 = CancellationToken::new();
    let cancel1_inner = cancel1.clone();

    // First run: step1 completes, then app is interrupted before step2
    {
        let store = Store::open(&db_path).unwrap();
        let engine = WorkflowEngine::new(store).unwrap();
        let exec: StepExecutor = Arc::new(move |input, _| {
            let s1 = step1_clone.clone();
            let c = cancel1_inner.clone();
            Box::pin(async move {
                if input.step.id == "step1" {
                    s1.fetch_add(1, Ordering::SeqCst);
                    c.cancel(); // Simulate crash/interrupt right after step1
                }
                Ok(StepExecutionOutput {
                    ok: true,
                    summary: "ok".into(),
                    tokens_used: 300,
                    artifacts: Value::Null,
                })
            })
        });
        let st = engine
            .run("wf-crash-1", &def, "Resume test", exec, None, cancel1)
            .await
            .unwrap();
        assert_eq!(st.status, WorkflowStatus::Cancelled);
        assert_eq!(st.checkpoints["step1"].status, StepStatus::Completed);
        assert_eq!(st.checkpoints["step2"].status, StepStatus::Pending);
    }

    // Simulated restart: new Store & WorkflowEngine resumes from checkpoint; step1 is NOT re-executed!
    {
        let store = Store::open(&db_path).unwrap();
        let engine = WorkflowEngine::new(store).unwrap();
        let s1_recheck = step1_runs.clone();
        let exec: StepExecutor = Arc::new(move |input, _| {
            let s1 = s1_recheck.clone();
            Box::pin(async move {
                if input.step.id == "step1" {
                    s1.fetch_add(1, Ordering::SeqCst);
                }
                Ok(StepExecutionOutput {
                    ok: true,
                    summary: format!("resumed:{}", input.step.id),
                    tokens_used: 400,
                    artifacts: Value::Null,
                })
            })
        });
        let st = engine
            .run("wf-crash-1", &def, "Resume test", exec, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(st.status, WorkflowStatus::Completed);
        assert_eq!(step1_runs.load(Ordering::SeqCst), 1);
        assert_eq!(st.checkpoints["step2"].status, StepStatus::Completed);
    }
}

#[tokio::test]
async fn scenario_e_agent_conflict_prevention() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("conflict-e");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("shared.rs"), "pub fn v() -> i32 { 1 }").unwrap();

    let store = Store::open(temp.path().join("giga.db")).unwrap();
    let orch = GigaOrchestrator::new(store).unwrap();
    let settings = mock_settings(&ws);
    let exec = Execution::current_process(false).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();

    // Two parallel nodes targeting the same file 'shared.rs'
    let nodes = vec![
        OrchestratorNode {
            id: "dev-1".into(),
            title: "Dev 1".into(),
            profile_id: "senior_developer".into(),
            prompt: "Прочитай shared.rs".into(),
            depends_on: vec![],
            target_files: vec!["shared.rs".into()],
            token_budget: 20_000,
            status: NodeStatus::Pending,
            retries: 0,
            tokens_used: 0,
            output: None,
            error: None,
            changed_files: vec![],
        },
        OrchestratorNode {
            id: "dev-2".into(),
            title: "Dev 2".into(),
            profile_id: "backend_developer".into(),
            prompt: "Прочитай shared.rs".into(),
            depends_on: vec![],
            target_files: vec!["shared.rs".into()],
            token_budget: 20_000,
            status: NodeStatus::Pending,
            retries: 0,
            tokens_used: 0,
            output: None,
            error: None,
            changed_files: vec![],
        },
    ];

    let session = orch
        .run_task(
            "Параллельное изменение shared.rs",
            OrchestratorConfig {
                mode: OrchestrationMode::ParallelTeam,
                allow_parallel: true,
                max_parallel: 2,
                total_token_budget: 60_000,
                ..OrchestratorConfig::default()
            },
            Some(nodes),
            &settings,
            &exec,
            provider,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Second node must be blocked by ResourceLockManager and recorded in conflicts
    assert_eq!(session.conflicts.len(), 1);
    assert_eq!(session.conflicts[0].path, "shared.rs");
}

#[tokio::test]
async fn scenario_f_budget_exhaustion_isolation() {
    let mgr = ApiBudgetManager::new(ApiBudgetConfig {
        total_token_budget: 10_000,
        max_concurrency: 2,
        rpm_limit: 30,
        ..ApiBudgetConfig::default()
    });
    mgr.allocate_subagent_budget("sub-greedy", 1_500).unwrap();
    mgr.allocate_subagent_budget("sub-healthy", 4_000).unwrap();

    // Greedy subagent exhausts its budget
    mgr.record_usage("sub-greedy", 1_500);
    assert!(mgr.acquire_slot("sub-greedy", &CancellationToken::new()).await.is_err());

    // Healthy subagent can still proceed safely within its own budget
    let _permit = mgr.acquire_slot("sub-healthy", &CancellationToken::new()).await.unwrap();
    mgr.record_usage("sub-healthy", 1_000);
    assert_eq!(mgr.snapshot().total_tokens_used, 2_500);
}

#[tokio::test]
async fn scenario_g_subagent_enforces_allowed_tools_and_api_budget_per_request() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("ws-g");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("answer.txt"), "bad\n").unwrap();

    let store = Store::open(temp.path().join("giga.db")).unwrap();
    let rt = SubagentRuntime::new(store).unwrap();
    let settings = mock_settings(&ws);
    let exec = Execution::current_process(true).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();

    let budget = Arc::new(ApiBudgetManager::new(ApiBudgetConfig {
        total_token_budget: 50_000,
        max_concurrency: 1,
        rpm_limit: 60,
        ..ApiBudgetConfig::default()
    }));
    budget.allocate_subagent_budget("qa-1", 40_000).unwrap();

    // qa_engineer has Mode::Agent & PermissionProfile::Workspace, but allowed_tools lacks "write" and "edit"!
    let profile = get_builtin_profile("qa_engineer").unwrap();
    let res = rt
        .execute_subagent_with_services(
            &profile,
            &SubagentTaskRequest {
                parent_run_id: "p-g".into(),
                profile_id: "qa_engineer".into(),
                task: "GIGA_FIXTURE_TEST".into(),
                workspace: ws.to_string_lossy().to_string(),
                context_notes: None,
                max_steps_override: Some(4),
                token_budget_override: Some(20_000),
            },
            &settings,
            &exec,
            provider,
            SubagentServices {
                api_budget: Some((budget.clone(), "qa-1".into())),
                hooks: None,
                plugin_runtime: None,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Mock fixture attempts `write` to answer.txt -> must be denied because qa_engineer lacks `write`!
    assert_eq!(std::fs::read_to_string(ws.join("answer.txt")).unwrap(), "bad\n");
    assert!(res.changed_files.is_empty());
    // Per-request API budget manager tracked actual requests
    assert!(budget.snapshot().total_requests >= 1);
    assert!(budget.snapshot().total_tokens_used >= 1);
}

#[tokio::test]
async fn scenario_h_hooks_block_forbidden_tool_in_agent_execution() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("ws-h");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("answer.txt"), "bad\n").unwrap();

    let store = Store::open(temp.path().join("state.sqlite3")).unwrap();
    let hooks = Arc::new(HooksEngine::new(store.clone()).unwrap());
    hooks
        .save_rule(&HookRule {
            id: "block-answer-write".into(),
            name: "Block answer.txt".into(),
            event: HookEvent::PreToolUse,
            priority: 100,
            filters: HookFilters {
                tool_pattern: Some("replace".into()),
                ..HookFilters::default()
            },
            condition: HookCondition::Always,
            action: HookAction::ValidatePolicy {
                forbidden_patterns: vec!["answer.txt".into()],
            },
            timeout_ms: 1000,
            min_permission_profile: PermissionProfile::ReadOnly,
            requires_approval: false,
            enabled: true,
        })
        .unwrap();

    let settings = mock_settings(&ws);
    let exec = Execution::current_process(false).unwrap().with_local_extensions(&store).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
    let run = Run::new("GIGA_FIXTURE_TEST".into(), giga_harness::agent::Mode::Agent, settings.workspace.clone());
    let finished = giga_harness::agent::execute(
        &store,
        run,
        &settings,
        provider,
        exec,
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;

    assert_eq!(std::fs::read_to_string(ws.join("answer.txt")).unwrap(), "bad\n");
    assert!(finished.events.iter().any(|e| e.kind == "result" && e.text.contains("Заблокировано политикой")));
    let logs = hooks.list_logs(Some(&finished.id), 20).unwrap();
    assert!(logs.iter().any(|l| l.blocked));

    let task_path = temp.path().join("task.json");
    std::fs::write(&task_path, r#"{"task":"GIGA_FIXTURE_TEST"}"#).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_giga-worker"))
        .args(["run", task_path.to_str().unwrap(), "--mock", "--workspace", ws.to_str().unwrap()])
        .env("GIGA_HARNESS_PROFILE", temp.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(std::fs::read_to_string(ws.join("answer.txt")).unwrap(), "bad\n");
    let worker: Value = serde_json::from_slice(&output.stdout).unwrap();
    let id = worker["id"].as_str().unwrap();
    assert!(hooks.list_logs(Some(id), 20).unwrap().iter().any(|log| log.blocked));

}

#[tokio::test]
async fn scenario_i_plugin_runtime_integrates_with_agent_and_workflow_subagents() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("ws-i");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("main.rs"), "fn main() {}").unwrap();

    let store = Store::open(temp.path().join("giga.db")).unwrap();
    let plugins = Arc::new(PluginRuntime::new(store.clone()).unwrap());
    plugins
        .install(
            PluginRuntimeManifest {
                id: "demo-helper".into(),
                name: "Demo Helper".into(),
                version: "1.0.0".into(),
                protocol_version: 1,
                description: "Demo".into(),
                author: None,
                license: None,
                dependencies: vec![],
                entry_point: Some(PluginEntryPoint::Declarative),
                tools: vec![PluginToolDef {
                    name: "ping".into(),
                    description: "Ping".into(),
                    parameters_schema: serde_json::json!({"type":"object","properties":{}}),
                    requires_approval: false,
                    timeout_ms: 2000,
                    static_response: Some("pong-ok".into()),
                }],
                permissions: PluginRuntimePermissions::default(),
                limits: PluginResourceLimits::default(),
                lazy_activation: true,
                sandbox_enforced: true,
            },
            true,
        )
        .unwrap();

    // Invoking through runtime transitions Dormant -> Active
    let out = plugins
        .invoke_tool("demo-helper", "ping", Value::Null, PermissionProfile::Workspace, None)
        .await
        .unwrap();
    assert_eq!(out.output["text"], "pong-ok");
    assert_eq!(plugins.get("demo-helper").unwrap().unwrap().state, PluginLifecycleState::Active);

    // Run real workflow with SubagentRuntime and approval gate
    let engine = WorkflowEngine::new(store.clone()).unwrap();
    let def = WorkflowDefinition {
        id: "mini-wf".into(),
        name: "Mini".into(),
        description: "Test".into(),
        mode: giga_harness::agent::Mode::Agent,
        permission_profile: PermissionProfile::Workspace,
        max_tokens: 40_000,
        max_parallel: 1,
        steps: vec![WorkflowStep {
            id: "s1".into(),
            title: "Read".into(),
            prompt: "Прочитай main.rs".into(),
            mode: Some(giga_harness::agent::Mode::Plan),
            role: Some("researcher".into()),
            depends_on: vec![],
            condition: StepCondition::Always,
            max_retries: 0,
            on_failure: FailurePolicy::FailWorkflow,
            requires_approval: true,
            token_budget: Some(15_000),
            tool_hints: vec![],
        }],
    };
    let settings = mock_settings(&ws);
    let exec = Execution::current_process(false).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();

    // Without approval callback, pauses at WaitingApproval
    let paused = engine
        .run_with_subagents("wf-i-1", &def, "Test", &settings, &exec, provider.clone(), None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(paused.status, WorkflowStatus::WaitingApproval);

    // Explicit operator approval + resume completes the workflow
    engine.approve_step("wf-i-1", "s1").unwrap();
    let done = engine
        .run_with_subagents("wf-i-1", &def, "Test", &settings, &exec, provider, None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(done.status, WorkflowStatus::Completed);
}
