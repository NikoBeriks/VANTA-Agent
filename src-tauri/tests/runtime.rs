use giga_harness::{
    agent::{self, Mode},
    provider::{Provider, Source},
    store::{Run, Settings, Store},
};
use tokio_util::sync::CancellationToken;

fn fixture_execution() -> agent::Execution {
    agent::Execution {
        allow_checks: true,
        allow_commands: false,
        allow_git_write: false,
        check_helper: env!("CARGO_BIN_EXE_giga-worker").into(),
        confirm: None,
    }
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
        for _ in 0..100 {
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
