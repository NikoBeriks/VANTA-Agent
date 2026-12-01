use super::*;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};

const TITLE: &str = "Giga Harness UIA fixture";

struct Fixture(Child);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn wait_for_fixture(pid: u32, title: &str) -> Window {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(window) = list_windows()
            .unwrap()
            .into_iter()
            .find(|window| window.pid == pid && window.title == title)
        {
            return window;
        }
        assert!(
            Instant::now() < deadline,
            "fixture window did not appear: {title}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
#[ignore = "requires an interactive Windows desktop"]
async fn edits_and_invokes_controls_in_an_explicitly_selected_window() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("fixture.ps1");
    std::fs::write(&script, include_str!("fixture.ps1")).unwrap();

    let mut fixture = Fixture(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Sta", "-File"])
            .arg(&script)
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = fixture.0.id();
    let listed = wait_for_fixture(pid, TITLE).await;
    assert!(select_window(&listed.handle, pid ^ 1).is_err());
    let target = select_window(&listed.handle, pid).unwrap();

    let snapshot = inspect(&target).await.unwrap();
    let edit = snapshot
        .elements
        .iter()
        .find(|element| element.name == "Fixture edit")
        .unwrap_or_else(|| panic!("expected named edit control in {snapshot:?}"));
    let button = snapshot
        .elements
        .iter()
        .find(|element| element.name == "Fixture apply")
        .unwrap_or_else(|| panic!("expected named button in {snapshot:?}"));

    assert!(edit.can_set_value);
    assert!(button.can_invoke);
    assert!(!snapshot
        .elements
        .iter()
        .any(|element| element.name.contains("Secret")));
    assert!(invoke(&target, "123.456").await.is_err());
    let other = wait_for_fixture(pid, "Giga Harness other fixture").await;
    let other_target = select_window(&other.handle, pid).unwrap();
    let other_snapshot = inspect(&other_target).await.unwrap();
    let other_button = other_snapshot
        .elements
        .iter()
        .find(|element| element.name == "Other window apply")
        .unwrap();
    assert!(other_button.can_invoke);
    assert!(invoke(&target, &other_button.id).await.is_err());
    set_value(&target, &edit.id, "text entered with UI Automation".into())
        .await
        .unwrap();
    invoke(&target, &button.id).await.unwrap();
    wait_for_fixture(pid, "text entered with UI Automation").await;
    fixture.0.kill().unwrap();
    fixture.0.wait().unwrap();
    assert!(inspect(&target).await.is_err());
}
