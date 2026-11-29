//! The file explorer: `file_explorer_request`, `fs.file.write.request` and the four `fs.entry.*` requests.
//!
//! These change the user's files, so the tests that matter most are the refusals: nothing outside the
//! workspace, and nothing in `.git`. Every test builds its own directory.

mod common;

use std::path::Path;

use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

const OUTSIDE: &str = "Access outside of workspace is not allowed";
const GUARD: &str = "The .git directory cannot be changed from the file explorer";

async fn daemon_over(cwd: &Path) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

async fn ask(ws: &mut Ws, message: Value, expect: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], expect, "got {frame}");
    frame["message"]["payload"].clone()
}

async fn explorer(ws: &mut Ws, cwd: &Path, path: &str, mode: &str) -> Value {
    ask(
        ws,
        json!({ "type": "file_explorer_request", "requestId": "x-1",
                "cwd": cwd.to_string_lossy(), "path": path, "mode": mode }),
        "file_explorer_response",
    )
    .await
}

async fn entry(ws: &mut Ws, cwd: &Path, kind: &str, fields: Value) -> Value {
    let mut message = json!({ "type": format!("fs.entry.{kind}.request"), "requestId": "e-1",
                              "cwd": cwd.to_string_lossy() });
    for (key, value) in fields.as_object().unwrap() {
        message[key] = value.clone();
    }
    ask(ws, message, &format!("fs.entry.{kind}.response")).await
}

async fn write(ws: &mut Ws, cwd: &Path, path: &str, content: &str, expected: &Value) -> Value {
    let mut message = json!({ "type": "fs.file.write.request", "requestId": "w-1",
        "cwd": cwd.to_string_lossy(), "path": path, "content": content,
        "expectedModifiedAt": expected["modifiedAt"] });
    if let Some(revision) = expected.get("revision") {
        message["expectedRevision"] = revision.clone();
    }
    ask(ws, message, "fs.file.write.response").await
}

/// The current version of a file, as the app would hold it after reading.
async fn version(ws: &mut Ws, cwd: &Path, path: &str) -> Value {
    explorer(ws, cwd, path, "file").await["file"].clone()
}

// ---------------------------------------------------------------- list and read

#[tokio::test]
async fn a_directory_lists_its_entries_with_relative_paths() {
    let repo = Repo::new("explorer-list");
    repo.write("a.txt", "alpha");
    repo.write("src/lib.rs", "pub fn x() {}\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let root = explorer(&mut ws, repo.root(), ".", "list").await;
    assert_eq!(root["error"], Value::Null, "answer = {root}");
    assert_eq!(root["path"], ".");
    assert_eq!(root["file"], Value::Null);
    let entries = root["directory"]["entries"].as_array().unwrap();
    let find = |name: &str| {
        entries
            .iter()
            .find(|e| e["name"] == name)
            .unwrap_or_else(|| panic!("no {name}: {entries:?}"))
    };
    assert_eq!(find("a.txt")["kind"], "file");
    assert_eq!(find("a.txt")["size"], 5);
    assert_eq!(find("a.txt")["path"], "a.txt");
    assert_eq!(find("src")["kind"], "directory");

    let src = explorer(&mut ws, repo.root(), "src", "list").await;
    assert_eq!(src["directory"]["path"], "src");
    assert_eq!(src["directory"]["entries"][0]["path"], "src/lib.rs");
}

#[tokio::test]
async fn a_file_is_read_inline_by_its_kind() {
    let repo = Repo::new("explorer-read");
    repo.write("notes.md", "# hi\n");
    repo.write_bytes("logo.png", &[0x89, b'P', b'N', b'G', 0, 1]);
    repo.write_bytes("blob.bin", &[1, 2, 0, 3]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let text = explorer(&mut ws, repo.root(), "notes.md", "file").await;
    assert_eq!(text["directory"], Value::Null);
    assert_eq!(text["file"]["kind"], "text");
    assert_eq!(text["file"]["encoding"], "utf-8");
    assert_eq!(text["file"]["content"], "# hi\n");
    assert_eq!(text["file"]["mimeType"], "text/markdown");
    assert!(text["file"]["revision"].as_str().is_some());

    let image = explorer(&mut ws, repo.root(), "logo.png", "file").await;
    assert_eq!(image["file"]["kind"], "image");
    assert_eq!(image["file"]["encoding"], "base64");
    assert_eq!(image["file"]["content"], "iVBORwAB");

    let binary = explorer(&mut ws, repo.root(), "blob.bin", "file").await;
    assert_eq!(binary["file"]["kind"], "binary");
    assert_eq!(binary["file"]["encoding"], "none");
    assert!(binary["file"].get("content").is_none());
}

#[tokio::test]
async fn the_wrong_kind_of_path_and_a_missing_one_are_errors_in_the_payload() {
    let repo = Repo::new("explorer-errors");
    repo.write("a.txt", "x");
    repo.write("src/lib.rs", "y");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let not_dir = explorer(&mut ws, repo.root(), "a.txt", "list").await;
    assert_eq!(not_dir["error"], "Requested path is not a directory");
    assert_eq!(not_dir["directory"], Value::Null);
    let not_file = explorer(&mut ws, repo.root(), "src", "file").await;
    assert_eq!(not_file["error"], "Requested path is not a file");
    let missing = explorer(&mut ws, repo.root(), "nope.txt", "file").await;
    assert!(missing["error"].is_string(), "answer = {missing}");
}

#[tokio::test]
async fn max_bytes_refuses_a_larger_file() {
    let repo = Repo::new("explorer-max");
    repo.write("big.txt", "0123456789");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let answer = ask(
        &mut ws,
        json!({ "type": "file_explorer_request", "requestId": "x-1", "cwd": repo.root().to_string_lossy(),
                "path": "big.txt", "mode": "file", "maxBytes": 5 }),
        "file_explorer_response",
    )
    .await;
    assert_eq!(answer["error"], "File is too large to display");
}

#[tokio::test]
async fn nothing_outside_the_workspace_is_listed_or_read() {
    let repo = Repo::new("explorer-confine");
    repo.write("a.txt", "x");
    let secret = Repo::new("explorer-secret");
    secret.write("secret.txt", "classified");
    let stranger = Repo::new("explorer-stranger");
    stranger.write("a.txt", "x");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let absolute = secret.root().join("secret.txt");
    for (path, mode) in [
        ("../x", "list"),
        ("src/../../x", "file"),
        (absolute.to_str().unwrap(), "file"),
    ] {
        let answer = explorer(&mut ws, repo.root(), path, mode).await;
        assert_eq!(answer["error"], OUTSIDE, "path {path}: {answer}");
        assert!(!answer.to_string().contains("classified"));
    }
    let foreign = explorer(&mut ws, stranger.root(), "a.txt", "file").await;
    assert_eq!(foreign["error"], OUTSIDE);
}

// ---------------------------------------------------------------- write

#[tokio::test]
async fn a_write_replaces_the_content_when_the_expectation_holds() {
    let repo = Repo::new("explorer-write");
    repo.write("a.txt", "one\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let held = version(&mut ws, repo.root(), "a.txt").await;

    let result = write(&mut ws, repo.root(), "a.txt", "two\n", &held).await;
    assert_eq!(result["result"]["status"], "written", "answer = {result}");
    assert_eq!(result["result"]["size"], 4);
    assert_eq!(result["requestId"], "w-1");
    assert_eq!(
        std::fs::read_to_string(repo.root().join("a.txt")).unwrap(),
        "two\n"
    );
    let after = version(&mut ws, repo.root(), "a.txt").await;
    assert_eq!(after["revision"], result["result"]["revision"]);
    assert!(!std::fs::read_dir(repo.root()).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".tmp")));
}

#[tokio::test]
async fn a_stale_expectation_is_a_conflict_carrying_the_current_version() {
    let repo = Repo::new("explorer-conflict");
    repo.write("a.txt", "one\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let held = version(&mut ws, repo.root(), "a.txt").await;

    repo.write("a.txt", "changed elsewhere\n");
    let result = write(&mut ws, repo.root(), "a.txt", "mine\n", &held).await;
    assert_eq!(result["result"]["status"], "conflict", "answer = {result}");
    assert_eq!(result["result"]["version"]["status"], "ready");
    assert_eq!(result["result"]["version"]["size"], 18);
    assert_eq!(
        std::fs::read_to_string(repo.root().join("a.txt")).unwrap(),
        "changed elsewhere\n"
    );
}

#[tokio::test]
async fn writing_a_file_that_is_gone_is_a_conflict_with_a_missing_version() {
    let repo = Repo::new("explorer-gone");
    repo.write("a.txt", "one\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let held = version(&mut ws, repo.root(), "a.txt").await;
    std::fs::remove_file(repo.root().join("a.txt")).unwrap();

    let result = write(&mut ws, repo.root(), "a.txt", "x", &held).await;
    assert_eq!(result["result"]["status"], "conflict");
    assert_eq!(result["result"]["version"]["status"], "missing");
    assert!(
        !repo.root().join("a.txt").exists(),
        "a write must not create the file"
    );
}

#[tokio::test]
async fn a_binary_file_a_large_body_and_a_directory_are_not_editable() {
    let repo = Repo::new("explorer-uneditable");
    repo.write_bytes("blob.bin", &[1, 2, 0, 3]);
    repo.write("src/lib.rs", "x");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let held = version(&mut ws, repo.root(), "blob.bin").await;
    let binary = write(&mut ws, repo.root(), "blob.bin", "text", &held).await;
    assert_eq!(binary["result"]["error"], "Binary files cannot be edited");

    repo.write("a.txt", "x");
    let held = version(&mut ws, repo.root(), "a.txt").await;
    let large = write(
        &mut ws,
        repo.root(),
        "a.txt",
        &"x".repeat(1024 * 1024 + 1),
        &held,
    )
    .await;
    assert_eq!(large["result"]["error"], "File is too large to edit");

    let dir = write(
        &mut ws,
        repo.root(),
        "src",
        "x",
        &json!({ "modifiedAt": "x" }),
    )
    .await;
    assert_eq!(dir["result"]["error"], "Requested path is not a file");
}

#[tokio::test]
async fn a_write_cannot_leave_the_workspace_or_enter_git() {
    let repo = Repo::new("explorer-write-refused");
    repo.write("a.txt", "x");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let held = json!({ "modifiedAt": "x" });

    let outside = write(&mut ws, repo.root(), "../x.txt", "x", &held).await;
    assert_eq!(outside["result"]["error"], OUTSIDE);
    let git = write(&mut ws, repo.root(), ".git/config", "[core]\n", &held).await;
    assert_eq!(git["result"]["error"], GUARD);
}

// ---------------------------------------------------------------- entries

#[tokio::test]
async fn an_entry_is_created_and_a_name_that_exists_or_is_invalid_is_refused() {
    let repo = Repo::new("entry-create");
    repo.write("exists.txt", "x");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let create = |parent: &str, name: &str, kind: &str| json!({ "parentPath": parent, "name": name, "kind": kind });

    let made = entry(
        &mut ws,
        repo.root(),
        "create",
        create(".", "new.txt", "file"),
    )
    .await;
    assert_eq!(
        (
            made["success"].clone(),
            made["path"].clone(),
            made["error"].clone()
        ),
        (json!(true), json!("new.txt"), Value::Null)
    );
    assert!(repo.root().join("new.txt").is_file());
    let dir = entry(
        &mut ws,
        repo.root(),
        "create",
        create(".", "folder", "directory"),
    )
    .await;
    assert_eq!(dir["path"], "folder");
    assert!(repo.root().join("folder").is_dir());
    let nested = entry(
        &mut ws,
        repo.root(),
        "create",
        create("folder", "inner.txt", "file"),
    )
    .await;
    assert_eq!(nested["path"], "folder/inner.txt");

    for (name, error) in [
        ("exists.txt", "\"exists.txt\" already exists"),
        ("  ", "Invalid name"),
        ("..", "Invalid name"),
        ("a/b", "Name cannot contain path separators"),
        ("a\\b", "Name cannot contain path separators"),
    ] {
        let refused = entry(&mut ws, repo.root(), "create", create(".", name, "file")).await;
        assert_eq!(refused["success"], false, "{name}: {refused}");
        assert_eq!(refused["error"], error, "{name}");
        assert_eq!(refused["path"], Value::Null);
    }
    let not_dir = entry(
        &mut ws,
        repo.root(),
        "create",
        create("exists.txt", "x", "file"),
    )
    .await;
    assert_eq!(not_dir["error"], "Parent path is not a directory");
}

#[tokio::test]
async fn an_entry_is_renamed_in_place() {
    let repo = Repo::new("entry-rename");
    repo.write("a.txt", "x");
    repo.write("b.txt", "y");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let done = entry(
        &mut ws,
        repo.root(),
        "rename",
        json!({ "path": "a.txt", "name": "c.txt" }),
    )
    .await;
    assert_eq!(done["renamedPath"], "c.txt");
    assert_eq!(done["path"], "a.txt");
    assert_eq!(done["success"], true);
    assert!(!repo.root().join("a.txt").exists() && repo.root().join("c.txt").exists());

    let clash = entry(
        &mut ws,
        repo.root(),
        "rename",
        json!({ "path": "c.txt", "name": "b.txt" }),
    )
    .await;
    assert_eq!(clash["error"], "\"b.txt\" already exists");
    assert_eq!(clash["renamedPath"], Value::Null);
    let root = entry(
        &mut ws,
        repo.root(),
        "rename",
        json!({ "path": ".", "name": "x" }),
    )
    .await;
    assert_eq!(root["error"], "Cannot rename the workspace root");
    let gone = entry(
        &mut ws,
        repo.root(),
        "rename",
        json!({ "path": "nope.txt", "name": "z" }),
    )
    .await;
    assert_eq!(gone["error"], "File or folder no longer exists");
}

#[tokio::test]
async fn an_entry_is_duplicated_beside_itself_without_overwriting() {
    let repo = Repo::new("entry-duplicate");
    repo.write("a.txt", "x");
    repo.write("dir/inner.txt", "y");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let first = entry(
        &mut ws,
        repo.root(),
        "duplicate",
        json!({ "path": "a.txt" }),
    )
    .await;
    assert_eq!(first["duplicatedPath"], "a copy.txt");
    let second = entry(
        &mut ws,
        repo.root(),
        "duplicate",
        json!({ "path": "a.txt" }),
    )
    .await;
    assert_eq!(second["duplicatedPath"], "a copy 2.txt");
    assert_eq!(
        std::fs::read_to_string(repo.root().join("a copy 2.txt")).unwrap(),
        "x"
    );
    let folder = entry(&mut ws, repo.root(), "duplicate", json!({ "path": "dir" })).await;
    assert_eq!(folder["duplicatedPath"], "dir copy");
    assert_eq!(
        std::fs::read_to_string(repo.root().join("dir copy/inner.txt")).unwrap(),
        "y"
    );

    let root = entry(&mut ws, repo.root(), "duplicate", json!({ "path": "." })).await;
    assert_eq!(root["error"], "Cannot duplicate the workspace root");
}

#[tokio::test]
async fn an_entry_is_deleted_and_the_root_never() {
    let repo = Repo::new("entry-delete");
    repo.write("a.txt", "x");
    repo.write("dir/inner.txt", "y");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let file = entry(&mut ws, repo.root(), "delete", json!({ "path": "a.txt" })).await;
    assert_eq!(
        (file["success"].clone(), file["path"].clone()),
        (json!(true), json!("a.txt"))
    );
    assert!(!repo.root().join("a.txt").exists());
    let tree = entry(&mut ws, repo.root(), "delete", json!({ "path": "dir" })).await;
    assert_eq!(tree["success"], true);
    assert!(!repo.root().join("dir").exists());

    let root = entry(&mut ws, repo.root(), "delete", json!({ "path": "." })).await;
    assert_eq!(root["error"], "Cannot delete the workspace root");
    assert!(repo.root().exists());
    let gone = entry(&mut ws, repo.root(), "delete", json!({ "path": "a.txt" })).await;
    assert_eq!(gone["error"], "File or folder no longer exists");
}

#[tokio::test]
async fn no_entry_operation_leaves_the_workspace_or_touches_git() {
    let repo = Repo::new("entry-refused");
    repo.write("a.txt", "x");
    let secret = Repo::new("entry-secret");
    secret.write("secret.txt", "classified");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let escape = secret.root().join("secret.txt");
    for (kind, fields) in [
        ("delete", json!({ "path": "../x" })),
        ("delete", json!({ "path": escape.to_str().unwrap() })),
        ("rename", json!({ "path": "../x", "name": "y" })),
        ("duplicate", json!({ "path": "../x" })),
        (
            "create",
            json!({ "parentPath": "..", "name": "y", "kind": "file" }),
        ),
    ] {
        let refused = entry(&mut ws, repo.root(), kind, fields.clone()).await;
        assert_eq!(refused["success"], false, "{kind} {fields}: {refused}");
        assert_eq!(refused["error"], OUTSIDE, "{kind} {fields}");
    }
    assert!(
        secret.root().join("secret.txt").exists(),
        "a file outside the workspace was touched"
    );

    for (kind, fields) in [
        ("delete", json!({ "path": ".git" })),
        ("delete", json!({ "path": ".git/HEAD" })),
        ("rename", json!({ "path": ".git/HEAD", "name": "x" })),
        ("duplicate", json!({ "path": ".git" })),
        (
            "create",
            json!({ "parentPath": ".git", "name": "x", "kind": "file" }),
        ),
    ] {
        let refused = entry(&mut ws, repo.root(), kind, fields.clone()).await;
        assert_eq!(refused["error"], GUARD, "{kind} {fields}: {refused}");
    }
    assert!(repo.root().join(".git/HEAD").exists());
}
