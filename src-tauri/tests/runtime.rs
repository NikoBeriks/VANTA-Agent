use giga_harness::{
    agent::{self, Mode},
    provider::{Provider, Source},
    store::{Run, Settings, Store},
};
use tokio_util::sync::CancellationToken;

fn fixture_execution() -> agent::Execution {
    agent::Execution {
        check_helper: env!("CARGO_BIN_EXE_giga-worker").into(),
        ..agent::Execution::current_process(true).unwrap()
    }
}

#[tokio::test]
async fn free_first_blocks_unverified_model_before_any_generation() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path().join("db")).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
    let mut settings = Settings {
        source: Source::Custom,
        custom_base_url: Some("https://openrouter.ai/api/v1".into()),
        model: "example/model".into(),
        free_first: true,
        ..Settings::default()
    };
    let run = agent::execute(
        &store,
        Run::new("Synthetic chat".into(), Mode::Chat, String::new()),
        &settings,
        provider,
        fixture_execution(),
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(run.status, "error", "{:?}", run.events);
    assert_eq!(run.api_requests, 0);
    assert!(run.events.iter().any(|e| e.kind == "error" && e.text.contains("Free First")));

    settings.model = "example/model:free".into();
    assert!(settings.validate_generation_cost().is_ok());
    settings.custom_base_url = Some("https://example.test/api/v1".into());
    assert!(settings.validate_generation_cost().is_err());
}

#[tokio::test]
async fn fixture_repairs_file_and_runs_a_real_check() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("workspace");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("answer.txt"), "bad\n").unwrap();
    std::fs::write(work.join("test_answer.py"), "import unittest\nfrom pathlib import Path\nclass TestAnswer(unittest.TestCase):\n def test_answer(self): self.assertEqual(Path('answer.txt').read_text().strip(), 'good')\n").unwrap();
    let store = Store::open(dir.path().join("db")).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
    let settings = Settings {
        source: Source::Mock,
        model: "giga-harness-mock".into(),
        workspace: work.display().to_string(),
        ..Settings::default()
    };
    let mut run = Run::new(
        "GIGA_FIXTURE_TEST исправь тест".into(),
        Mode::Agent,
        settings.workspace.clone(),
    );
    store.save_run(&run).unwrap();
    run = agent::execute(
        &store,
        run,
        &settings,
        provider,
        fixture_execution(),
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(run.status, "done", "{:?}", run.events);
    assert_eq!(
        std::fs::read_to_string(work.join("answer.txt")).unwrap(),
        "good\n"
    );
    assert!(run
        .events
        .iter()
        .any(|e| e.kind == "output" && e.text.contains("OK")));
    assert_eq!(store.get_run(&run.id).unwrap().status, "done");
    assert_eq!(run.changes.len(), 1);
}

#[test]
fn persisted_running_task_is_interrupted_and_no_plaintext_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let store = Store::open(&path).unwrap();
    let run = Run::new("continue".into(), Mode::Chat, String::new());
    store.save_run(&run).unwrap();
    store
        .save_connection(
            &Settings::default(),
            &["model".into()],
            Some("fixture-key-not-for-logs"),
        )
        .unwrap();
    assert_eq!(
        store.key().unwrap().as_deref(),
        Some("fixture-key-not-for-logs")
    );
    assert!(!std::fs::read(&path)
        .unwrap()
        .windows(24)
        .any(|p| p == b"fixture-key-not-for-logs"));
    store.mark_interrupted().unwrap();
    assert_eq!(store.get_run(&run.id).unwrap().status, "interrupted");
}

#[tokio::test]
async fn retry_fixture_observes_failed_check_and_repairs_it() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("workspace");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("answer.txt"), "bad\n").unwrap();
    std::fs::write(work.join("test_answer.py"), "import unittest\nfrom pathlib import Path\nclass TestAnswer(unittest.TestCase):\n def test_answer(self): self.assertEqual(Path('answer.txt').read_text().strip(), 'good')\n").unwrap();
    let store = Store::open(dir.path().join("db")).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
    let settings = Settings {
        source: Source::Mock,
        model: "giga-harness-mock".into(),
        workspace: work.display().to_string(),
        ..Settings::default()
    };
    let run = Run::new(
        "GIGA_RETRY_FIXTURE".into(),
        Mode::Agent,
        settings.workspace.clone(),
    );
    let run = agent::execute(
        &store,
        run,
        &settings,
        provider,
        fixture_execution(),
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(run.status, "done", "{:?}", run.events);
    let results: Vec<_> = run
        .events
        .iter()
        .filter(|event| event.kind == "result")
        .map(|event| event.text.as_str())
        .collect();
    assert!(
        results.first().unwrap().contains("код выхода 1"),
        "{results:?}"
    );
    assert!(
        results.last().unwrap().contains("код выхода 0"),
        "{results:?}"
    );
}

#[tokio::test]
async fn cancellation_kills_check_and_its_child_process() {
    let dir = tempfile::tempdir().unwrap();
    let script = "import subprocess,sys,time,unittest\nfrom pathlib import Path\nclass TestChild(unittest.TestCase):\n def test_child(self):\n  subprocess.Popen([sys.executable,'-c',\"import time; from pathlib import Path; Path('child_started').touch(); time.sleep(3); Path('child_survived').touch()\"]).wait()\n";
    std::fs::write(dir.path().join("test_cancel.py"), script).unwrap();
    let cancel = CancellationToken::new();
    let signal = cancel.clone();
    let started = dir.path().join("child_started");
    let started_probe = started.clone();
    let watcher = tokio::spawn(async move {
        for _ in 0..300 {
            if started_probe.exists() {
                signal.cancel();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
        signal.cancel();
    });
    let outcome = giga_harness::checks::run(
        "python_test",
        dir.path(),
        &fixture_execution().check_helper,
        &cancel,
        &mut |_| {},
    )
    .await;
    watcher.await.unwrap();
    assert!(started.exists(), "{outcome:?}");
    assert_eq!(outcome.unwrap_err(), "Проверка отменена");
    tokio::time::sleep(std::time::Duration::from_millis(3200)).await;
    assert!(!dir.path().join("child_survived").exists());
}

#[tokio::test]
async fn exhausted_step_budget_persists_progress_and_resumes_same_run() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("workspace");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("answer.txt"), "bad\n").unwrap();
    let store = Store::open(dir.path().join("db")).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
    let settings = Settings {
        source: Source::Mock,
        model: "giga-harness-mock".into(),
        workspace: work.display().to_string(),
        max_steps: 2,
        ..Settings::default()
    };
    let run = Run::new(
        "GIGA_FIXTURE_TEST".into(),
        Mode::Worker,
        settings.workspace.clone(),
    );
    let run = agent::execute(
        &store,
        run,
        &settings,
        provider.clone(),
        fixture_execution(),
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(run.status, "paused", "{:?}", run.events);
    assert_eq!(run.stop_reason.as_deref(), Some("step_limit"));
    assert_eq!(
        std::fs::read_to_string(work.join("answer.txt")).unwrap(),
        "good\n"
    );
    assert!(run.events.iter().any(|e| e.kind == "warning"));
    assert!(run.events.iter().any(|e| e.kind == "progress"));
    let persisted = store.get_run(&run.id).unwrap();
    assert_eq!(persisted.steps_used, 2);
    assert_eq!(persisted.changes.len(), 1);
    let mut execution = fixture_execution();
    execution.allow_checks = false;
    execution.extra_steps = Some(2);
    let resumed = agent::execute(
        &store,
        persisted,
        &settings,
        provider,
        execution,
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(resumed.id, run.id);
    assert_eq!(resumed.status, "done", "{:?}", resumed.events);
    assert_eq!(resumed.steps_used, 4);
    assert_eq!(resumed.max_steps, 4);
    assert_eq!(resumed.changes.len(), 1);
    assert!(resumed
        .events
        .iter()
        .any(|e| e.kind == "result" && e.text.contains("не разрешён")));
}

#[tokio::test]
async fn token_budget_checks_prompt_when_provider_usage_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("db")).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
    let settings = Settings {
        source: Source::Mock,
        model: "giga-harness-mock".into(),
        token_limit: 1_000,
        ..Settings::default()
    };
    let run = Run::new("x".repeat(9000), Mode::Chat, String::new());
    let run = agent::execute(
        &store,
        run,
        &settings,
        provider,
        fixture_execution(),
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(run.status, "paused");
    assert_eq!(run.stop_reason.as_deref(), Some("token_limit"));
    assert_eq!(run.steps_used, 0);
    assert_eq!(run.tokens, None);
}

#[tokio::test]
async fn alternating_actions_with_unchanged_results_warn_then_pause() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("workspace");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("answer.txt"), "fixture").unwrap();
    let store = Store::open(dir.path().join("db")).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
    let settings = Settings {
        source: Source::Mock,
        model: "giga-harness-mock".into(),
        workspace: work.display().to_string(),
        ..Settings::default()
    };
    let run = Run::new(
        "GIGA_LOOP_FIXTURE".into(),
        Mode::Agent,
        settings.workspace.clone(),
    );
    let mut warnings = Vec::new();
    let run = agent::execute(
        &store,
        run,
        &settings,
        provider,
        fixture_execution(),
        CancellationToken::new(),
        &mut |event| {
            if event.kind == "warning" {
                warnings.push(event.text);
            }
        },
    )
    .await;
    assert_eq!(run.status, "paused", "{:?}", run.events);
    assert_eq!(run.stop_reason.as_deref(), Some("repeated_actions"));
    assert_eq!(run.steps_used, 6);
    assert!(warnings
        .iter()
        .any(|message| message.contains("повторяющаяся последовательность")));
}

#[tokio::test]
async fn terminal_recipe_runs_only_after_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("workspace");
    std::fs::create_dir(&work).unwrap();
    let store = Store::open(dir.path().join("db")).unwrap();
    let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
    let settings = Settings {
        source: Source::Mock,
        model: "giga-harness-mock".into(),
        workspace: work.display().to_string(),
        ..Settings::default()
    };
    for allow in [false, true] {
        let run = Run::new(
            "GIGA_TERMINAL_FIXTURE".into(),
            Mode::Agent,
            settings.workspace.clone(),
        );
        let mut execution = fixture_execution();
        execution.allow_commands = true;
        execution.confirm = Some(std::sync::Arc::new(move |_| {
            Box::pin(async move {
                if allow {
                    agent::ConfirmDecision::AllowOnce
                } else {
                    agent::ConfirmDecision::Deny("Запрещено пользователем".into())
                }
            })
        }));
        let run = agent::execute(
            &store,
            run,
            &settings,
            provider.clone(),
            execution,
            CancellationToken::new(),
            &mut |_| {},
        )
        .await;
        assert_eq!(run.status, "done", "{:?}", run.events);
        if allow {
            assert_eq!(run.commands_run.len(), 1, "{:?}", run.events);
            assert_eq!(run.commands_run[0].exit_code, 0, "{:?}", run.events);
        } else {
            assert!(run.commands_run.is_empty());
            assert!(run
                .events
                .iter()
                .any(|e| e.kind == "result" && e.text.contains("Запрещено")));
        }
    }
}
