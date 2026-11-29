//! The throwaway repository fixtures, checked on their own.
//!
//! Every directory is a fresh one under the system temp directory: the "remote" is a bare
//! repository on disk, so no network is reached and the daemon's own tree is never touched.

mod common;

use common::git_repo::Repo;

#[test]
fn a_clone_receives_what_was_pushed_to_the_remote() {
    let origin = Repo::new("smoke-origin");
    // The machine's `core.autocrlf` must not change the bytes the clone checks out.
    origin.write(".gitattributes", "* -text\n");
    origin.write("README.md", "hello from the origin\n");
    origin.commit("seed");

    let remote = Repo::bare("smoke-remote");
    origin.add_remote("origin", remote.root());
    origin.push_branch("origin", "main");
    // A bare repository's HEAD is not always `main`; point it there so the clone checks it out.
    remote.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);

    let clone = Repo::clone_from(remote.root(), "smoke-clone");

    let cloned = std::fs::read_to_string(clone.root().join("README.md"))
        .expect("the clone has the pushed file");
    assert_eq!(cloned, "hello from the origin\n");

    assert!(
        !origin.git(&["log", "--oneline"]).trim().is_empty(),
        "the origin has a commit"
    );
    assert!(
        !clone.git(&["log", "--oneline"]).trim().is_empty(),
        "the clone has the pushed commit"
    );
}
