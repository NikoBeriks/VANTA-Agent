use super::{Call, Workspace};
use crate::{
    agent::Mode,
    store::{Run, Store},
};
use serde_json::{json, Value};
use std::fs;
use tempfile::tempdir;

async fn call(workspace: &mut Workspace, tool: Value, write: bool) -> Result<String, String> {
    workspace
        .execute(
            &serde_json::from_value::<Call>(tool).unwrap(),
            write,
            &mut |_| Ok(()),
        )
        .await
}

#[tokio::test]
async fn journal_failure_blocks_a_file_change() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("notes.txt");
    fs::write(&file, "original").unwrap();
    let mut workspace = Workspace::new(dir.path().to_str().unwrap()).unwrap();
    let action = serde_json::from_value(json!({"tool":"trash","path":"notes.txt"})).unwrap();
    let result = workspace
        .execute(&action, true, &mut |_| Err("disk full".into()))
        .await;
    assert_eq!(result.unwrap_err(), "disk full");
    assert_eq!(fs::read_to_string(file).unwrap(), "original");
    assert!(workspace.changes().is_empty());
}

#[tokio::test]
async fn process_exit_recovery_distinguishes_checkpoint_before_and_after_write() {
    const FIXTURE: &str = "GIGA_TEST_FILE_CHECKPOINT_EXIT";
    if let Some(directory) = std::env::var_os(FIXTURE) {
        let directory = std::path::PathBuf::from(directory);
        let store = Store::open(directory.join("state.db")).unwrap();
        let mut run = store
            .get_run(&fs::read_to_string(directory.join("run-id")).unwrap())
            .unwrap();
        let mut workspace = Workspace::new(&run.workspace).unwrap();
        let stop_before_write = directory.join("before-write").is_file();
        let action =
            serde_json::from_value(json!({"tool":"write","path":"notes.txt","text":"updated"}))
                .unwrap();
        workspace
            .execute(&action, true, &mut |changes| {
                run.pending_changes = changes.to_vec();
                store.save_run(&run)?;
                if stop_before_write {
                    std::process::exit(42);
                }
                Ok(())
            })
            .await
            .unwrap();
        std::process::exit(43);
    }

    for stop_before_write in [true, false] {
        let profile = tempdir().unwrap();
        let project = tempdir().unwrap();
        let file = project.path().join("notes.txt");
        fs::write(&file, "original").unwrap();
        let db_path = profile.path().join("state.db");
        let run = Run::new(
            "Update notes".into(),
            Mode::Agent,
            project.path().display().to_string(),
        );
        Store::open(&db_path).unwrap().save_run(&run).unwrap();
        fs::write(profile.path().join("run-id"), &run.id).unwrap();
        if stop_before_write {
            fs::write(profile.path().join("before-write"), "").unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "workspace::tests::process_exit_recovery_distinguishes_checkpoint_before_and_after_write"])
            .env(FIXTURE, profile.path())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if stop_before_write { 42 } else { 43 }),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let store = Store::open(db_path).unwrap();
        store.mark_interrupted().unwrap();
        let mut reopened = store.get_run(&run.id).unwrap();
        assert_eq!(reopened.status, "interrupted");
        assert_eq!(reopened.pending_changes.len(), 1);
        assert_eq!(
            reopened.recover_file_change(&store).unwrap(),
            !stop_before_write
        );
        let mut reopened = store.get_run(&run.id).unwrap();
        assert!(reopened.pending_changes.is_empty());
        assert!(!reopened.recover_file_change(&store).unwrap());
        if stop_before_write {
            assert!(reopened.changes.is_empty());
        } else {
            assert_eq!(fs::read_to_string(&file).unwrap(), "updated");
            Workspace::undo(&run.workspace, &reopened.changes).unwrap();
        }
        assert_eq!(fs::read_to_string(file).unwrap(), "original");
    }
}

#[tokio::test]
async fn interrupted_move_keeps_both_paths_in_the_undo_journal() {
    let dir = tempdir().unwrap();
    let profile = tempdir().unwrap();
    let store = Store::open(profile.path().join("state.sqlite3")).unwrap();
    let root = dir.path().to_str().unwrap();
    let from = dir.path().join("old.txt");
    let to = dir.path().join("new.txt");
    fs::write(&from, "original").unwrap();
    let mut workspace = Workspace::new(root).unwrap();
    let action =
        serde_json::from_value(json!({"tool":"move","from":"old.txt","to":"new.txt"})).unwrap();
    let mut run = Run::new("Move file".into(), Mode::Agent, root.into());
    workspace
        .execute(&action, true, &mut |changes| {
            assert!(from.is_file());
            assert!(!to.exists());
            run.pending_changes = changes.to_vec();
            store.save_run(&run)
        })
        .await
        .unwrap();
    drop(workspace);
    let pending = run.pending_changes;
    let mut restarted = store.get_run(&run.id).unwrap();
    assert!(restarted.recover_file_change(&store).unwrap());
    let mut reopened = store.get_run(&run.id).unwrap();
    assert!(!reopened.recover_file_change(&store).unwrap());
    assert_eq!(reopened.changes.len(), 2);
    Workspace::undo(root, &reopened.changes).unwrap();
    assert_eq!(fs::read_to_string(&from).unwrap(), "original");
    assert!(!to.exists());
    assert!(!Workspace::new(root)
        .unwrap()
        .recover_pending(&pending)
        .unwrap());
    fs::write(&to, "external change").unwrap();
    assert!(Workspace::new(root)
        .unwrap()
        .recover_pending(&pending)
        .is_err());
    assert_eq!(fs::read_to_string(to).unwrap(), "external change");
}

#[tokio::test]
async fn read_returns_only_requested_lines() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("notes.txt"), "alpha\nbravo\nчарли\n").unwrap();
    let mut workspace = Workspace::new(dir.path().to_str().unwrap()).unwrap();
    let result = call(
        &mut workspace,
        json!({"tool":"read","path":"notes.txt","start_line":2,"line_count":1}),
        false,
    )
    .await
    .unwrap();
    assert!(result.contains("bravo"));
    assert!(!result.contains("alpha") && !result.contains("чарли"));
}

#[tokio::test]
async fn paths_cannot_escape_or_open_sensitive_names() {
    let parent = tempdir().unwrap();
    fs::write(parent.path().join("outside.txt"), "sensitive").unwrap();
    let project = parent.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join(".env.local"), "GIGA_SECRET=example").unwrap();
    fs::write(project.join("notes.txt"), "content").unwrap();
    let mut workspace = Workspace::new(project.to_str().unwrap()).unwrap();
    for path in [
        "../outside.txt",
        "..\\outside.txt",
        ".env.local",
        "notes.txt:alternate",
        "CON.txt",
        "notes.txt.",
        "N445~1.TXT",
        "C:\\",
        "\\\\?\\C:\\",
        "notes.txt/..",
    ] {
        assert!(
            call(&mut workspace, json!({"tool":"read","path":path}), false)
                .await
                .is_err(),
            "{path}"
        );
    }
    assert!(call(
        &mut workspace,
        json!({"tool":"read","path":parent.path().join("outside.txt")}),
        false
    )
    .await
    .is_err());
}

#[tokio::test]
async fn read_cannot_open_an_outside_hard_link() {
    let parent = tempdir().unwrap();
    let outside = parent.path().join("external.txt");
    fs::write(&outside, "outside").unwrap();
    let project = parent.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::hard_link(&outside, project.join("shortcut.txt")).unwrap();
    let mut workspace = Workspace::new(project.to_str().unwrap()).unwrap();
    assert!(call(
        &mut workspace,
        json!({"tool":"read","path":"shortcut.txt"}),
        false
    )
    .await
    .is_err());
    assert!(call(
        &mut workspace,
        json!({"tool":"write","path":"shortcut.txt","text":"clobber"}),
        true
    )
    .await
    .is_err());
    assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
}

#[cfg(windows)]
#[tokio::test]
async fn blocks_windows_junctions_even_for_new_file_paths() {
    let parent = tempdir().unwrap();
    let outside = parent.path().join("outside");
    let project = parent.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("existing.txt"), "outside").unwrap();
    let status = std::process::Command::new("cmd.exe")
        .arg("/d")
        .arg("/c")
        .arg("mklink")
        .arg("/J")
        .arg(project.join("junction"))
        .arg(&outside)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let mut workspace = Workspace::new(project.to_str().unwrap()).unwrap();
    assert!(call(
        &mut workspace,
        json!({"tool":"read","path":"junction/existing.txt"}),
        false
    )
    .await
    .is_err());
    assert!(call(
        &mut workspace,
        json!({"tool":"write","path":"junction/new.txt","text":"changed"}),
        true
    )
    .await
    .is_err());
    assert!(!outside.join("new.txt").exists());
    let found = call(
        &mut workspace,
        json!({"tool":"find","query":"existing"}),
        false,
    )
    .await
    .unwrap();
    assert!(!found.contains("existing.txt"));
}

#[tokio::test]
async fn ignores_project_exclusions_without_git_init() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".gitignore"), "private.txt\n").unwrap();
    fs::write(dir.path().join("private.txt"), "needle").unwrap();
    fs::write(dir.path().join("visible.txt"), "needle").unwrap();
    fs::create_dir(dir.path().join("node_modules")).unwrap();
    fs::write(dir.path().join("node_modules/generated.txt"), "needle").unwrap();
    let mut workspace = Workspace::new(dir.path().to_str().unwrap()).unwrap();
    let result = call(
        &mut workspace,
        json!({"tool":"search","query":"needle"}),
        false,
    )
    .await
    .unwrap();
    assert!(result.contains("visible.txt"));
    assert!(!result.contains("private.txt") && !result.contains("generated.txt"));
}

#[tokio::test]
async fn write_permission_and_unique_patch_match_are_required() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("report.txt");
    fs::write(&file, "old old").unwrap();
    let mut workspace = Workspace::new(dir.path().to_str().unwrap()).unwrap();
    assert!(call(
        &mut workspace,
        json!({"tool":"write","path":"report.txt","text":"overwrite"}),
        false
    )
    .await
    .is_err());
    assert!(call(
        &mut workspace,
        json!({"tool":"replace","path":"report.txt","old":"old","new":"new"}),
        true
    )
    .await
    .is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), "old old");
    assert!(workspace.changes().is_empty());
}

#[tokio::test]
async fn restores_existing_and_removes_new_files_without_clobbering_user_edits() {
    let dir = tempdir().unwrap();
    let old = dir.path().join("existing.txt");
    let new = dir.path().join("new.txt");
    fs::write(&old, "old").unwrap();
    let root = dir.path().to_str().unwrap();
    let mut workspace = Workspace::new(root).unwrap();
    call(
        &mut workspace,
        json!({"tool":"replace","path":"existing.txt","old":"old","new":"fixed"}),
        true,
    )
    .await
    .unwrap();
    call(
        &mut workspace,
        json!({"tool":"write","path":"new.txt","text":"new"}),
        true,
    )
    .await
    .unwrap();
    assert_eq!(fs::read_to_string(&old).unwrap(), "fixed");
    fs::write(&old, "manual").unwrap();
    assert!(Workspace::undo(root, &workspace.changes()).is_err());
    assert_eq!(fs::read_to_string(&old).unwrap(), "manual");
    assert!(new.exists(), "undo must preflight all paths");
    fs::write(&old, "fixed").unwrap();
    Workspace::undo(root, &workspace.changes()).unwrap();
    assert_eq!(fs::read_to_string(old).unwrap(), "old");
    assert!(!new.exists());
}

#[tokio::test]
async fn move_never_overwrites_and_trash_can_be_undone() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    fs::write(dir.path().join("from.txt"), "from").unwrap();
    fs::write(dir.path().join("present.txt"), "present").unwrap();
    let mut workspace = Workspace::new(root).unwrap();
    assert!(call(
        &mut workspace,
        json!({"tool":"move","from":"from.txt","to":"present.txt"}),
        true
    )
    .await
    .is_err());
    call(
        &mut workspace,
        json!({"tool":"move","from":"from.txt","to":"moved.txt"}),
        true,
    )
    .await
    .unwrap();
    call(
        &mut workspace,
        json!({"tool":"trash","path":"moved.txt"}),
        true,
    )
    .await
    .unwrap();
    assert!(!dir.path().join("from.txt").exists());
    assert!(!dir.path().join("moved.txt").exists());
    Workspace::undo(root, &workspace.changes()).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("from.txt")).unwrap(),
        "from"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("present.txt")).unwrap(),
        "present"
    );
}

#[tokio::test]
async fn undo_refuses_to_remove_new_directory_containing_user_files() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let mut workspace = Workspace::new(root).unwrap();
    call(&mut workspace, json!({"tool":"mkdir","path":"new"}), true)
        .await
        .unwrap();
    call(
        &mut workspace,
        json!({"tool":"write","path":"new/report.txt","text":"written"}),
        true,
    )
    .await
    .unwrap();
    fs::write(dir.path().join("new/notes.txt"), "added later").unwrap();
    assert!(Workspace::undo(root, &workspace.changes()).is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("new/report.txt")).unwrap(),
        "written"
    );
    fs::remove_file(dir.path().join("new/notes.txt")).unwrap();
    Workspace::undo(root, &workspace.changes()).unwrap();
    assert!(!dir.path().join("new").exists());
}

#[tokio::test]
async fn journal_resume_retains_original_content() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let path = dir.path().join("notes.txt");
    fs::write(&path, "original").unwrap();
    let journal = {
        let mut workspace = Workspace::new(root).unwrap();
        call(
            &mut workspace,
            json!({"tool":"write","path":"notes.txt","text":"partial"}),
            true,
        )
        .await
        .unwrap();
        workspace.changes()
    };
    let mut workspace = Workspace::new(root).unwrap();
    workspace.restore_journal(journal).unwrap();
    call(
        &mut workspace,
        json!({"tool":"write","path":"notes.txt","text":"complete"}),
        true,
    )
    .await
    .unwrap();
    Workspace::undo(root, &workspace.changes()).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "original");
}

fn git_fixture(dir: &std::path::Path, args: &[&str]) {
    let result = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[tokio::test]
async fn git_views_show_worktree_diff_without_exposing_denied_files() {
    let dir = tempdir().unwrap();
    git_fixture(dir.path(), &["init", "--quiet"]);
    fs::write(dir.path().join("notes.txt"), "original\n").unwrap();
    fs::write(dir.path().join(".env.local"), "secret=before\n").unwrap();
    git_fixture(dir.path(), &["add", "notes.txt", ".env.local"]);
    git_fixture(
        dir.path(),
        &[
            "-c",
            "user.name=Giga Test",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
    );
    fs::write(dir.path().join("notes.txt"), "changed\n").unwrap();
    fs::write(dir.path().join(".env.local"), "secret=after\n").unwrap();
    let root = dir.path().to_str().unwrap();
    let diff = Workspace::git(root, "diff").await.unwrap();
    assert!(diff.contains("+changed"));
    assert!(!diff.contains("secret=") && !diff.contains(".env.local"));
    let status = Workspace::git(root, "status").await.unwrap();
    assert!(status.contains("notes.txt") && !status.contains(".env.local"));
    assert!(Workspace::git(root, "log")
        .await
        .unwrap()
        .contains("fixture"));
    git_fixture(
        dir.path(),
        &["config", "filter.unreviewed.clean", "no-such-executable"],
    );
    assert!(Workspace::git(root, "diff").await.is_err());
}

#[cfg(windows)]
#[tokio::test]
async fn scans_a_directory_named_with_different_casing() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("Source")).unwrap();
    fs::write(dir.path().join("Source/module.txt"), "needle").unwrap();
    let mut workspace = Workspace::new(dir.path().to_str().unwrap()).unwrap();
    let result = call(
        &mut workspace,
        json!({"tool":"list","path":"sOUrcE"}),
        false,
    )
    .await
    .unwrap();
    assert!(result.contains("Source/module.txt"), "{result:?}");
}

#[tokio::test]
async fn git_diff_does_not_display_a_hard_link_to_an_outside_file() {
    let parent = tempdir().unwrap();
    let repo = parent.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git_fixture(&repo, &["init", "--quiet"]);
    fs::write(repo.join("notes.txt"), "inside\n").unwrap();
    fs::write(repo.join("rules.txt"), "working code\n").unwrap();
    git_fixture(&repo, &["add", "notes.txt", "rules.txt"]);
    git_fixture(
        &repo,
        &[
            "-c",
            "user.name=Giga Test",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
    );
    fs::write(parent.path().join("outside.txt"), "outside-data-long\n").unwrap();
    fs::remove_file(repo.join("notes.txt")).unwrap();
    fs::hard_link(parent.path().join("outside.txt"), repo.join("notes.txt")).unwrap();
    fs::write(repo.join("rules.txt"), "new code\n").unwrap();
    let diff = Workspace::git(repo.to_str().unwrap(), "diff")
        .await
        .unwrap();
    assert!(!diff.contains("outside-data-long"), "{diff}");
    assert!(diff.contains("+new code"), "{diff}");
}

#[tokio::test]
async fn git_writes_support_branches_commits_and_file_restore_safely() {
    let dir = tempdir().unwrap();
    git_fixture(dir.path(), &["init", "--quiet"]);
    git_fixture(dir.path(), &["config", "user.name", "Giga Test"]);
    git_fixture(
        dir.path(),
        &["config", "user.email", "fixture@example.invalid"],
    );
    fs::write(dir.path().join("app.txt"), "v1\n").unwrap();
    git_fixture(dir.path(), &["add", "app.txt"]);
    git_fixture(dir.path(), &["commit", "--quiet", "-m", "init"]);

    let root = dir.path().to_str().unwrap();
    assert!(Workspace::git_branch(root, "--malicious").await.is_err());
    assert!(Workspace::git_branch(root, "feat/giga-loop").await.is_ok());
    let branches = Workspace::git(root, "branches").await.unwrap();
    assert!(branches.contains("feat/giga-loop"), "{branches}");

    fs::write(dir.path().join("app.txt"), "v2\n").unwrap();
    let diffs = Workspace::git_diff_files(root).await.unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].path, "app.txt");
    assert!(diffs[0].diff.contains("+v2"));

    Workspace::git_restore(root, "app.txt").await.unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("app.txt")).unwrap(),
        "v1\n"
    );

    fs::write(dir.path().join("app.txt"), "v3\n").unwrap();
    fs::write(dir.path().join(".env"), "SECRET=123\n").unwrap();
    git_fixture(dir.path(), &["add", "--", ".env"]);
    fs::write(
        dir.path().join(".git/hooks/pre-commit"),
        "#!/bin/sh\nprintf unsafe > hook-executed.txt\n",
    )
    .unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub/.env"), "INTERNAL=456\n").unwrap();
    let commit_msg = Workspace::git_commit(root, "feat: update app", &["app.txt".into()])
        .await
        .unwrap();
    assert!(commit_msg.contains("feat: update app"), "{commit_msg}");
    assert!(!dir.path().join("hook-executed.txt").exists());
    assert!(Workspace::git_commit(root, "bad", &[".env".into()])
        .await
        .is_err());
    assert!(
        Workspace::git_commit(root, "bad directory", &["sub".into()])
            .await
            .is_err()
    );
    let names = std::process::Command::new("git")
        .args(["show", "--format=", "--name-only", "HEAD"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(names.status.success());
    assert_eq!(String::from_utf8_lossy(&names.stdout).trim(), "app.txt");
    let staged = std::process::Command::new("git")
        .args(["diff", "--cached", "--name-only"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), ".env");
    let log = Workspace::git(root, "log").await.unwrap();
    assert!(log.contains("feat: update app"), "{log}");
}
#[test]
fn lists_and_opens_project_skills_with_file_guards() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".agents/skills/fixture")).unwrap();
    fs::write(
        root.join(".agents/skills/fixture/SKILL.md"),
        "---\nname: fixture\ndescription: Used in tests\n---\nRead the fixture",
    )
    .unwrap();
    fs::create_dir_all(root.join(".agents/skills/incomplete")).unwrap();
    let workspace = Workspace::new(root.to_str().unwrap()).unwrap();
    let list: Call =
        serde_json::from_value(serde_json::json!({"tool":"skill","action":"list"})).unwrap();
    let read: Call = serde_json::from_value(
        serde_json::json!({"tool":"skill","action":"read","name":"fixture"}),
    )
    .unwrap();
    let escape: Call = serde_json::from_value(
        serde_json::json!({"tool":"skill","action":"read","name":"../fixture"}),
    )
    .unwrap();
    let listed = workspace.skill(&list).unwrap();
    assert!(listed.contains("fixture"));
    assert!(!listed.contains("incomplete"));
    assert!(workspace.skill(&read).unwrap().contains("Read the fixture"));
    assert!(workspace.skill(&escape).is_err());
}
