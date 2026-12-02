use giga_harness::{
    agent::Execution,
    extensions::{
        api_budget::{ApiBudgetConfig, ApiBudgetManager},
        orchestrator::{
            GigaOrchestrator, NodeStatus, OrchestrationMode, OrchestratorConfig, OrchestratorNode,
        },
        workflow_engine::{
            FailurePolicy, StepCondition, StepExecutionOutput, StepExecutor, StepStatus,
            WorkflowDefinition, WorkflowEngine, WorkflowStatus, WorkflowStep,
        },
    },
    provider::{Provider, Source},
    store::{PermissionProfile, Settings, Store},
};
use serde_json::Value;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio_util::sync::CancellationToken;

fn mock_settings(workspace: &std::path::Path) -> Settings {
    let mut s = Settings::default();
    s.source = Source::Mock;
    s.model = "giga-harness-mock".into();
    s.workspace = workspace.to_string_lossy().to_string();
    s.permission_profile = PermissionProfile::Workspace;
    s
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
