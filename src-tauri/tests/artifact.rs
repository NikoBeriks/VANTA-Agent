use giga_harness::workspace::Workspace;
use std::fs;

#[test]
fn artifact_export_copies_exact_bytes_and_never_overwrites_a_destination() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("report.md"), b"approved artifact").unwrap();
    let workspace = Workspace::new(root.to_str().unwrap()).unwrap();
    let destination = temp.path().join("export.md");
    let mut artifact = workspace.open_artifact("report.md").unwrap();
    artifact.save_copy(&destination).unwrap();
    assert_eq!(fs::read(&destination).unwrap(), b"approved artifact");
    assert!(workspace.open_artifact("../export.md").is_err());
    assert!(workspace.open_artifact("report.md").unwrap().save_copy(&destination).is_err());
    assert_eq!(fs::read(destination).unwrap(), b"approved artifact");
}
