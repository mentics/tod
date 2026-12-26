//! Git repositories a test starts from, made once and copied.
//!
//! Making a small origin and a clone of it takes ten or more git processes, and
//! hundreds of tests start from the same few. Under nextest (a process per test)
//! the first test of a program to ask for one makes it, and every test, that one
//! included, gets its own copy: real repositories, free to change.

use std::path::{Path, PathBuf};

/// Fills `dest` (made if missing; what it holds already stays) with what
/// `make` leaves in the empty directory it is given.
///
/// `make` runs once per `name` and program build, in a directory that is not
/// `dest`: it must depend on nothing but that directory. The directory's path,
/// where git wrote it down (a remote's URL), becomes `dest`'s in the copy. Git
/// also stores a submodule's URL in a commit, which cannot be changed so: give
/// `submodule add` a relative one (`../sub.git`, beside the superproject's origin).
pub fn copy_of_repos(name: &str, dest: &Path, make: impl FnOnce(&Path)) {
    std::fs::create_dir_all(dest).expect("make the directory for the repositories");
    if std::env::var_os("NEXTEST_RUN_ID").is_none() {
        make(dest);
        return;
    }
    let made = template(name, make);
    let dest_text = dest.to_str().expect("a scratch path is text");
    copy(&made, dest, made.to_str().expect("a target path is text"), dest_text);
}

/// The directory `make` filled for this build of this program.
fn template(name: &str, make: impl FnOnce(&Path)) -> PathBuf {
    let exe = std::env::current_exe().expect("find this program");
    let modified = std::fs::metadata(&exe).and_then(|m| m.modified()).expect("when this program was built");
    let built = modified.duration_since(std::time::UNIX_EPOCH).expect("built after 1970").as_nanos();
    let program = exe.file_name().expect("this program has a name").to_string_lossy().into_owned();
    let all = exe.parent().expect("this program is in a directory").join("test-repo-templates").join(&program);
    let dir = all.join(built.to_string());
    // Written last: a directory without it was left by a run that was stopped.
    let (made, done) = (dir.join(name), dir.join(format!("{name}.done")));
    if done.exists() {
        return made;
    }
    std::fs::create_dir_all(&all).expect("make the templates' directory");
    let lock = std::fs::File::create(all.join("lock")).expect("open the templates' lock");
    lock.lock().expect("wait for the repository template");
    if done.exists() {
        return made;
    }
    // The templates of this program's earlier builds.
    for entry in std::fs::read_dir(&all).expect("list the templates") {
        let path = entry.expect("list the templates").path();
        if path.is_dir() && path != dir {
            std::fs::remove_dir_all(&path).expect("remove an earlier build's templates");
        }
    }
    if made.exists() {
        std::fs::remove_dir_all(&made).expect("remove an unfinished template");
    }
    std::fs::create_dir_all(&made).expect("make the template's directory");
    make(&made);
    std::fs::write(&done, "").expect("mark the template as finished");
    made
}

fn copy(from: &Path, to: &Path, old: &str, new: &str) {
    for entry in std::fs::read_dir(from).expect("list a template") {
        let entry = entry.expect("list a template");
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().expect("read a template's entry");
        if kind.is_dir() {
            std::fs::create_dir_all(&target).expect("make a copied directory");
            copy(&path, &target, old, new);
            continue;
        }
        assert!(kind.is_file(), "{} is not a file or directory", path.display());
        let bytes = std::fs::read(&path).expect("read a template's file");
        if !bytes.windows(old.len()).any(|w| w == old.as_bytes()) {
            std::fs::copy(&path, &target).expect("copy a template's file");
            continue;
        }
        assert!(
            entry.file_name() != ".gitmodules",
            "{} holds this directory's path, which is in a commit too: add the submodule with a relative URL",
            path.display()
        );
        let text = String::from_utf8(bytes).unwrap_or_else(|_| panic!("{} holds its path, and is not text", path.display()));
        std::fs::write(&target, text.replace(old, new)).expect("write a copied file");
    }
}

#[cfg(test)]
mod tests {
    use super::copy_of_repos;
    use std::path::Path;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn each_copy_is_a_repository_of_its_own_with_its_own_origin() {
        let make = |root: &Path| {
            git(root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
            git(root, &["clone", "-q", root.join("origin.git").to_str().unwrap(), "work"]);
            git(&root.join("work"), &["commit", "-q", "--allow-empty", "-m", "one"]);
            git(&root.join("work"), &["push", "-q", "origin", "HEAD:main"]);
        };
        let (a, b) = (crate::scratch_dir("tod-repos-"), crate::scratch_dir("tod-repos-"));
        copy_of_repos("own-origin", &a, make);
        copy_of_repos("own-origin", &b, make);
        for root in [&a, &b] {
            assert_eq!(git(&root.join("work"), &["config", "remote.origin.url"]), root.join("origin.git").to_str().unwrap());
            assert_eq!(git(&root.join("work"), &["status", "--porcelain"]), "");
        }
        git(&a.join("work"), &["commit", "-q", "--allow-empty", "-m", "two"]);
        git(&a.join("work"), &["push", "-q", "origin", "HEAD:main"]);
        assert_eq!(git(&a.join("origin.git"), &["rev-list", "--count", "main"]), "2");
        assert_eq!(git(&b.join("origin.git"), &["rev-list", "--count", "main"]), "1");
    }
}
