use super::*;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};

const TITLE: &str = "Giga Harness UIA fixture";

#[test]
fn monitor_coordinates_preserve_negative_origins_and_reject_edges() {
    let monitor = display::Monitor {
        id: "display-fixture".into(),
        primary: false,
        x: -1920,
        y: -300,
        width: 1920,
        height: 1080,
    };
    assert_eq!(monitor.point(0, 0).unwrap(), (-1920, -300));
    assert_eq!(monitor.point(1919, 1079).unwrap(), (-1, 779));
    assert!(monitor.point(1920, 10).is_err());
    assert!(monitor.point(10, 1080).is_err());
}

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
    assert!(edit.bounds.is_some());
    assert!(button.bounds.is_some());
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

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn captures_a_real_bmp_from_each_monitor() {
    let monitors = display::monitors().unwrap();
    assert!(!monitors.is_empty());
    for monitor in &monitors {
        let bmp = display::capture(monitor).unwrap();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(
            u32::from_le_bytes(bmp[2..6].try_into().unwrap()) as usize,
            bmp.len()
        );
        let width = i32::from_le_bytes(bmp[18..22].try_into().unwrap());
        let height = i32::from_le_bytes(bmp[22..26].try_into().unwrap()).abs();
        assert_eq!(bmp.len(), 54 + (width * height * 4) as usize);
        assert!(width <= monitor.width && height <= monitor.height);
        assert!(bmp[54..].as_chunks::<4>().0.iter().any(|pixel| pixel[..3] != [0; 3]));
    }
    println!("Captured {} Windows monitor(s)", monitors.len());
}

#[tokio::test]
#[ignore = "moves the physical Windows pointer and types into a fixture window"]
async fn clicks_and_types_in_one_window_and_refuses_a_second_window() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("fixture.ps1");
    std::fs::write(&script, include_str!("fixture.ps1")).unwrap();
    let fixture = Fixture(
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
    let window = wait_for_fixture(pid, TITLE).await;
    let other = wait_for_fixture(pid, "Giga Harness other fixture").await;
    let target = select_window(&window.handle, pid).unwrap();
    let other_target = select_window(&other.handle, pid).unwrap();
    let main_tree = inspect(&target).await.unwrap();
    let other_tree = inspect(&other_target).await.unwrap();
    fn center(tree: &Snapshot, name: &str) -> (i32, i32) {
        let [left, top, right, bottom] = tree
            .elements
            .iter()
            .find(|element| element.name == name)
            .unwrap()
            .bounds
            .unwrap();
        ((left + right) / 2, (top + bottom) / 2)
    }
    let (x, y) = center(&other_tree, "Other window apply");
    assert!(input::perform(
        &target,
        input::DesktopInput::Click {
            x,
            y,
            coord_space: input::CoordSpace::Physical
        }
    )
    .await
    .is_err());
    let (x, y) = center(&main_tree, "Fixture edit");
    input::perform(
        &target,
        input::DesktopInput::Click {
            x,
            y,
            coord_space: input::CoordSpace::Physical
        },
    )
    .await
    .unwrap();
    let title = "Ввод мышью и клавиатурой";
    input::perform(&target, input::DesktopInput::Text { text: title.into() })
        .await
        .unwrap();
    input::perform(
        &target,
        input::DesktopInput::Key {
            key: input::Key::Space,
        },
    )
    .await
    .unwrap();
    input::perform(
        &target,
        input::DesktopInput::Key {
            key: input::Key::Backspace,
        },
    )
    .await
    .unwrap();
    let (x, y) = center(&main_tree, "Fixture apply");
    input::perform(
        &target,
        input::DesktopInput::Move {
            x,
            y,
            coord_space: input::CoordSpace::Physical,
        },
    )
    .await
    .unwrap();
    input::perform(
        &target,
        input::DesktopInput::Click {
            x,
            y,
            coord_space: input::CoordSpace::Physical,
        },
    )
    .await
    .unwrap();
    wait_for_fixture(pid, title).await;
    assert_eq!(other_target.title().unwrap(), "Giga Harness other fixture");
}
