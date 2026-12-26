//! Answers the commonest questions tod asks git by reading the few small files
//! that hold the answer, instead of starting a process for each.
//!
//! A run asks which branch is checked out, what HEAD is, whether origin has a
//! ref, and whether there are submodules, many times a step: thousands of
//! processes at 6 ms or more each. [`answer`] handles exactly those argument
//! lists, for a checkout on this machine, and returns `None` for anything it is
//! not certain of (another command, an unusual repository, a file it cannot
//! read): the caller then runs git, which stays the authority. An answer is
//! what git would have printed, with its exit status; the tests ask both.
//!
//! Never a cache: every call reads the files again, as git does.

use std::path::Path;
use std::process::Output;

/// What `git -C dir args…` would print, when it can be told from its files.
#[cfg(not(unix))]
pub fn answer(_dir: &Path, _args: &[&str]) -> Option<Output> {
    None
}

#[cfg(unix)]
pub use files::{answer, head_resolves};

#[cfg(unix)]
mod files {
    use super::*;
    use std::ffi::OsStr;
    use std::io::ErrorKind;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;

    const SUBMODULE_PATHS: [&str; 5] =
        ["config", "-f", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"];

    pub fn answer(dir: &Path, args: &[&str]) -> Option<Output> {
        // These move the repository, or what is in it, away from `dir/.git`.
        const REDIRECTS: [&str; 8] = [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_NAMESPACE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_SHALLOW_FILE",
            "GIT_DEFAULT_REF_FORMAT",
        ];
        if REDIRECTS.iter().any(|name| std::env::var_os(name).is_some()) {
            return None;
        }
        if args == SUBMODULE_PATHS {
            // No such file is git's "no match"; its contents are git's to parse.
            return match std::fs::symlink_metadata(dir.join(".gitmodules")) {
                Err(e) if e.kind() == ErrorKind::NotFound && dir.is_dir() => no(),
                _ => None,
            };
        }
        match args {
            ["symbolic-ref", "-q", "HEAD"] => match Repo::open(dir)?.head()? {
                Head::Branch(name) => say(&name),
                Head::Detached(_) => no(),
            },
            ["symbolic-ref", "--short", "-q", "HEAD"] => {
                let repo = Repo::open(dir)?;
                match repo.head()? {
                    Head::Branch(name) => {
                        let short = name.strip_prefix("refs/heads/")?;
                        // Git says `heads/x` when `x` alone could mean another ref.
                        (!repo.means_another_ref(short, "refs/heads/")?).then(|| say(short))?
                    }
                    Head::Detached(_) => no(),
                }
            }
            ["rev-parse", "HEAD"] | ["rev-parse", "--verify", "HEAD"] => {
                let repo = Repo::open(dir)?;
                say(&repo.head_commit()??)
            }
            ["rev-parse", "--verify", "-q", "HEAD"] => match Repo::open(dir)?.head_commit()? {
                Some(commit) => say(&commit),
                None => no(),
            },
            ["rev-parse", "--verify", "-q" | "--quiet", name] => {
                let repo = Repo::open(dir)?;
                let (name, commit) = match name.strip_suffix("^{commit}") {
                    Some(name) => (name, true),
                    None => (*name, false),
                };
                let branch = name.starts_with("refs/heads/") || name.starts_with("refs/remotes/");
                if !branch || !plain_ref_name(name) {
                    return None;
                }
                match repo.resolve(name)? {
                    // `^{commit}` also promises that the object is there.
                    Some(oid) => (!commit || repo.has_loose_object(&oid)).then(|| say(&oid))?,
                    // `x-gabc123` can name a commit the way `git describe` does.
                    None if name.contains("-g") || repo.means_another_ref(name, "")? => None,
                    None => no(),
                }
            }
            ["for-each-ref", "--format=%(refname) %(symref)", names @ ..]
                if !names.is_empty() && names.iter().all(|n| n.starts_with("refs/remotes/") && plain_ref_name(n)) =>
            {
                let repo = Repo::open(dir)?;
                let mut names = names.to_vec();
                names.sort_unstable();
                names.dedup();
                let mut lines = Vec::new();
                for name in names {
                    // A name also matches everything below it as a directory.
                    if repo.common.join(name).is_dir() || repo.packed_below(name)? {
                        return None;
                    }
                    if repo.resolve(name)?.is_some() {
                        let target = match repo.loose(name)? {
                            Some(Loose::Symbolic(target)) => target,
                            _ => String::new(),
                        };
                        lines.push(format!("{name} {target}"));
                    }
                }
                Some(output(0, if lines.is_empty() { String::new() } else { lines.join("\n") + "\n" }))
            }
            ["rev-parse", "--is-inside-work-tree"] => {
                Repo::open(dir)?;
                say("true")
            }
            ["rev-parse", "--show-toplevel"] => {
                Repo::open(dir)?;
                say(&ascii_path(dir)?)
            }
            // Empty with status 0: not a submodule's checkout. That is certain when
            // no directory above could be a repository, bare ones included.
            ["rev-parse", "--show-superproject-working-tree"] => {
                Repo::open(dir)?;
                let real = std::fs::canonicalize(dir).ok()?;
                for above in real.ancestors().skip(1) {
                    if !absent(&above.join(".git"))? || !absent(&above.join("HEAD"))? {
                        return None;
                    }
                }
                Some(output(0, String::new()))
            }
            ["rev-parse", "--absolute-git-dir"] => say(&ascii_path(&Repo::open(dir)?.git_dir)?),
            ["rev-parse", "--is-shallow-repository"] => {
                absent(&Repo::open(dir)?.common.join("shallow"))?.then(|| say("false"))?
            }
            ["config", "--get", "remote.origin.url"] => say(&Repo::open(dir)?.origin_url()?),
            ["ls-files", "--", ".gitmodules" | ":/.gitmodules"] => {
                let repo = Repo::open(dir)?;
                let index = match std::fs::read(repo.git_dir.join("index")) {
                    Ok(index) => index,
                    Err(e) if e.kind() == ErrorKind::NotFound => return Some(output(0, String::new())),
                    Err(_) => return None,
                };
                // Versions 2 and 3 hold every path whole (4 shares prefixes, and a
                // split index keeps paths in another file), so an index without
                // the bytes has no such file. With them, git is asked.
                let whole = index.starts_with(b"DIRC")
                    && matches!(index.get(4..8), Some([0, 0, 0, 2 | 3]))
                    && !contains(&index, b"link");
                (whole && !contains(&index, b".gitmodules")).then(|| output(0, String::new()))
            }
            _ => None,
        }
    }

    /// Whether `dir` is a repository whose HEAD names a commit; `None` when it
    /// cannot be told from here.
    pub fn head_resolves(dir: &Path) -> Option<bool> {
        Some(answer(dir, &["rev-parse", "--verify", "-q", "HEAD"])?.status.success())
    }

    fn output(code: i32, stdout: String) -> Output {
        Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: stdout.into_bytes(),
            stderr: Vec::new(),
        }
    }

    fn say(line: &str) -> Option<Output> {
        Some(output(0, format!("{line}\n")))
    }

    /// Git's quiet "there is none": status 1 and nothing printed.
    fn no() -> Option<Output> {
        Some(output(1, String::new()))
    }

    fn contains(bytes: &[u8], what: &[u8]) -> bool {
        bytes.windows(what.len()).any(|w| w == what)
    }

    /// `Some(true)` only when there is certainly nothing at `path`.
    fn absent(path: &Path) -> Option<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Some(false),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Some(true),
            Err(_) => None,
        }
    }

    /// `path` as git prints it: real, and plain ASCII (macOS has more than one
    /// spelling for anything else).
    fn ascii_path(path: &Path) -> Option<String> {
        let real = std::fs::canonicalize(path).ok()?;
        real.to_str().filter(|p| p.is_ascii()).map(str::to_string)
    }

    fn is_oid(text: &str) -> bool {
        text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    /// A ref name with nothing in it that git reads as anything but a name.
    fn plain_ref_name(name: &str) -> bool {
        name.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with(['.', '-'])
                && !part.ends_with('.')
                && !part.ends_with(".lock")
                && !part.contains("..")
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
    }

    enum Head {
        /// The full name, `refs/heads/…`.
        Branch(String),
        Detached(String),
    }

    enum Loose {
        Commit(String),
        Symbolic(String),
    }

    /// An ordinary checkout: `dir/.git` is its git directory or names it, and
    /// its refs are files.
    struct Repo {
        /// The checkout's own (`.git`, or `.git/worktrees/<name>`).
        git_dir: PathBuf,
        /// The one every worktree of the repository shares.
        common: PathBuf,
        config: String,
    }

    impl Repo {
        fn open(dir: &Path) -> Option<Self> {
            let dot_git = dir.join(".git");
            let git_dir = if std::fs::symlink_metadata(&dot_git).ok()?.is_dir() {
                dot_git
            } else {
                let text = std::fs::read_to_string(&dot_git).ok()?;
                dir.join(text.strip_prefix("gitdir: ")?.trim_end_matches(['\n', '\r']))
            };
            let common = match std::fs::read_to_string(git_dir.join("commondir")) {
                Ok(text) => git_dir.join(text.trim_end_matches(['\n', '\r'])),
                Err(e) if e.kind() == ErrorKind::NotFound => git_dir.clone(),
                Err(_) => return None,
            };
            if !common.join("objects").is_dir() || !common.join("refs").is_dir() {
                return None;
            }
            let config = std::fs::read_to_string(common.join("config")).ok()?;
            for line in config.lines() {
                let line = line.trim_start().to_ascii_lowercase();
                // Another ref or hash format, a config of the worktree's own, or
                // settings kept in another file.
                if line.starts_with("[extensions") || line.starts_with("[include") {
                    return None;
                }
                let Some((key, value)) = line.split_once('=') else { continue };
                match (key.trim(), value.trim()) {
                    ("bare", "false") => {}
                    ("bare", _) => return None,
                    // A submodule's names its checkout; anything else is unusual.
                    ("worktree", at) if git_dir == common => {
                        let _ = at;
                        let at = config_value(&config, "core", "worktree")?;
                        if std::fs::canonicalize(git_dir.join(at)).ok()? != std::fs::canonicalize(dir).ok()? {
                            return None;
                        }
                    }
                    _ => {}
                }
            }
            let repo = Self { git_dir, common, config };
            repo.head()?;
            Some(repo)
        }

        fn head(&self) -> Option<Head> {
            let path = self.git_dir.join("HEAD");
            if std::fs::symlink_metadata(&path).ok()?.is_symlink() {
                return None;
            }
            match parse_ref(&std::fs::read_to_string(path).ok()?)? {
                // `refs/heads/.invalid` is what a reftable repository says.
                Loose::Symbolic(name) => {
                    (name.starts_with("refs/heads/") && plain_ref_name(&name)).then_some(Head::Branch(name))
                }
                Loose::Commit(oid) => Some(Head::Detached(oid)),
            }
        }

        /// `Some(None)` on a branch with no commit yet.
        fn head_commit(&self) -> Option<Option<String>> {
            match self.head()? {
                Head::Branch(name) => self.resolve(&name),
                Head::Detached(oid) => Some(Some(oid)),
            }
        }

        /// The ref's own file. `Some(None)` when it has none (it may be packed).
        fn loose(&self, name: &str) -> Option<Option<Loose>> {
            let path = self.common.join(name);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() => {}
                Ok(meta) if meta.is_dir() => return Some(None),
                Ok(_) => return None,
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Some(None),
                Err(_) => return None,
            }
            match std::fs::read_to_string(&path) {
                Ok(text) => parse_ref(&text).map(Some),
                // Packed or deleted in between.
                Err(e) if e.kind() == ErrorKind::NotFound => Some(None),
                Err(_) => None,
            }
        }

        fn packed(&self) -> Option<String> {
            match std::fs::read_to_string(self.common.join("packed-refs")) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == ErrorKind::NotFound => Some(String::new()),
                Err(_) => None,
            }
        }

        fn packed_below(&self, name: &str) -> Option<bool> {
            let below = format!("{name}/");
            Some(packed_names(&self.packed()?).any(|(_, n)| n.starts_with(&below)))
        }

        /// The commit the ref leads to. `Some(None)` when there is none.
        fn resolve(&self, name: &str) -> Option<Option<String>> {
            let mut name = name.to_string();
            for _ in 0..5 {
                match self.loose(&name)? {
                    Some(Loose::Commit(oid)) => return Some(Some(oid)),
                    Some(Loose::Symbolic(target)) => {
                        let shared = target.starts_with("refs/heads/") || target.starts_with("refs/remotes/");
                        if !shared || !plain_ref_name(&target) {
                            return None;
                        }
                        name = target;
                    }
                    None => {
                        let packed = self.packed()?;
                        let found = packed_names(&packed).find(|(_, n)| *n == name).map(|(oid, _)| oid.to_string());
                        return match found {
                            Some(oid) if !is_oid(&oid) => None,
                            found => Some(found),
                        };
                    }
                }
            }
            None
        }

        /// Whether `name` could mean a ref by one of the rules git tries
        /// (`refs/<name>`, `refs/tags/<name>`, …) other than under `own`.
        fn means_another_ref(&self, name: &str, own: &str) -> Option<bool> {
            let packed = self.packed()?;
            for prefix in ["", "refs/", "refs/tags/", "refs/heads/", "refs/remotes/"] {
                if prefix == own {
                    continue;
                }
                let full = format!("{prefix}{name}");
                if !absent(&self.git_dir.join(&full))? || !absent(&self.common.join(&full))? {
                    return Some(true);
                }
                let head = format!("{full}/HEAD");
                if packed_names(&packed).any(|(_, n)| n == full || n == head) {
                    return Some(true);
                }
            }
            Some(false)
        }

        fn has_loose_object(&self, oid: &str) -> bool {
            self.common.join("objects").join(&oid[..2]).join(&oid[2..]).is_file()
        }

        /// The last value wins, and the repository's own config is read after
        /// the user's; only the command line's (the environment's) is later.
        fn origin_url(&self) -> Option<String> {
            let overridden = std::env::vars_os().any(|(key, value)| {
                key == "GIT_CONFIG_PARAMETERS"
                    || (key.as_bytes().starts_with(b"GIT_CONFIG_KEY_") && is_remote_or_include(&value))
            });
            if overridden {
                return None;
            }
            config_value(&self.config, "remote \"origin\"", "url")
        }
    }

    fn is_remote_or_include(key: &OsStr) -> bool {
        let key = key.to_string_lossy().to_ascii_lowercase();
        key.starts_with("remote.") || key.starts_with("include")
    }

    fn parse_ref(text: &str) -> Option<Loose> {
        let text = text.trim_end();
        if let Some(target) = text.strip_prefix("ref:") {
            return Some(Loose::Symbolic(target.trim_start().to_string()));
        }
        is_oid(text).then(|| Loose::Commit(text.to_string()))
    }

    fn packed_names(packed: &str) -> impl Iterator<Item = (&str, &str)> {
        packed.lines().filter(|l| !l.starts_with(['#', '^'])).filter_map(|l| l.split_once(' '))
    }

    /// `key` in `[section]`, when it is there and written plainly: no quotes,
    /// escapes, comments or continued lines, and the section on its own line.
    fn config_value(config: &str, section: &str, key: &str) -> Option<String> {
        let header = format!("[{section}]");
        let (mut inside, mut value) = (false, None);
        for line in config.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                inside = line == header;
                if !inside && line.to_ascii_lowercase().starts_with(&header.to_ascii_lowercase()) {
                    return None;
                }
                continue;
            }
            if !inside {
                continue;
            }
            let Some((name, text)) = line.split_once('=') else { continue };
            if name.trim().eq_ignore_ascii_case(key) {
                let text = text.trim();
                if text.is_empty() || text.contains(['"', '\\', '#', ';']) {
                    return None;
                }
                value = Some(text.to_string());
            }
        }
        value
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::answer;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    const COMMIT: [&str; 8] = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m"];

    fn ask(dir: &Path, args: &[&str]) -> Output {
        Command::new("git").arg("-C").arg(dir).args(args).output().unwrap()
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = ask(dir, args);
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn commit(dir: &Path, message: &str) {
        git(dir, &[&COMMIT[..], &[message]].concat());
    }

    /// Every question [`answer`] knows, about names that are and are not there.
    fn questions() -> Vec<Vec<&'static str>> {
        let mut all: Vec<Vec<&str>> = vec![
            vec!["config", "-f", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"],
            vec!["symbolic-ref", "-q", "HEAD"],
            vec!["symbolic-ref", "--short", "-q", "HEAD"],
            vec!["rev-parse", "HEAD"],
            vec!["rev-parse", "--verify", "HEAD"],
            vec!["rev-parse", "--verify", "-q", "HEAD"],
            vec!["rev-parse", "--is-inside-work-tree"],
            vec!["rev-parse", "--show-toplevel"],
            vec!["rev-parse", "--absolute-git-dir"],
            vec!["rev-parse", "--show-superproject-working-tree"],
            vec!["rev-parse", "--is-shallow-repository"],
            vec!["config", "--get", "remote.origin.url"],
            vec!["ls-files", "--", ".gitmodules"],
            vec!["ls-files", "--", ":/.gitmodules"],
            vec![
                "for-each-ref",
                "--format=%(refname) %(symref)",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
                "refs/remotes/origin/master",
            ],
        ];
        for name in [
            "refs/heads/main",
            "refs/heads/main^{commit}",
            "refs/heads/task/x",
            "refs/heads/task",
            "refs/heads/task/x/y",
            "refs/heads/none",
            "refs/heads/odd",
            "refs/heads/none-gabcdef1",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/HEAD^{commit}",
            "refs/remotes/origin/main",
            "refs/remotes/origin/main^{commit}",
            "refs/remotes/origin/none^{commit}",
        ] {
            all.push(vec!["rev-parse", "--verify", "-q", name]);
        }
        all
    }

    /// Asserts that every answer given is git's, and returns how many were given.
    fn agrees(what: &str, dir: &Path) -> usize {
        let mut given = 0;
        for args in questions() {
            let Some(mine) = answer(dir, &args) else { continue };
            given += 1;
            let theirs = ask(dir, &args);
            assert_eq!(
                (mine.status.code(), String::from_utf8_lossy(&mine.stdout)),
                (theirs.status.code(), String::from_utf8_lossy(&theirs.stdout)),
                "{what}: git {args:?} (git's stderr: {})",
                String::from_utf8_lossy(&theirs.stderr)
            );
        }
        given
    }

    /// A repository on `main` with one commit, and a clone of it.
    fn origin_and_clone() -> (PathBuf, PathBuf) {
        let root = tod_test_util::scratch_dir("tod-git-read-");
        let (origin, work) = (root.join("origin"), root.join("work"));
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        commit(&origin, "first");
        git(&root, &["clone", "-q", "origin", "work"]);
        (origin, work)
    }

    #[test]
    fn every_answer_is_gits_in_a_clone_as_it_changes() {
        let (origin, work) = origin_and_clone();
        let all = questions().len();
        // `-gabcdef1` is always git's to say.
        assert!(agrees("fresh clone", &work) >= all - 2, "an ordinary clone is answered without git");
        assert!(agrees("no origin", &origin) >= all - 5);

        git(&work, &["checkout", "-q", "-b", "task/x"]);
        commit(&work, "second");
        agrees("on a task branch", &work);
        git(&work, &["pack-refs", "--all"]);
        agrees("packed refs", &work);
        commit(&work, "third");
        agrees("a loose ref over a packed one", &work);
        git(&work, &["gc", "-q"]);
        agrees("packed objects", &work);
        git(&work, &["checkout", "-q", "--detach"]);
        agrees("detached", &work);
        git(&work, &["branch", "-D", "-q", "main"]);
        agrees("main deleted", &work);
        git(&work, &["update-ref", "-d", "refs/remotes/origin/main"]);
        agrees("a dangling origin/HEAD", &work);
        git(&work, &["checkout", "-q", "--orphan", "fresh"]);
        agrees("a branch with no commit", &work);
        std::fs::write(work.join(".gitmodules"), "[submodule \"kb\"]\n\tpath = kb\n\turl = ./kb\n").unwrap();
        agrees("an untracked .gitmodules", &work);
        git(&work, &["add", ".gitmodules"]);
        agrees("a tracked .gitmodules", &work);
        std::fs::remove_file(work.join(".gitmodules")).unwrap();
        agrees("a tracked .gitmodules that is gone", &work);
    }

    #[test]
    fn every_answer_is_gits_when_a_short_name_is_ambiguous() {
        let (_, work) = origin_and_clone();
        git(&work, &["tag", "main"]);
        agrees("a tag named like the branch", &work);
        git(&work, &["pack-refs", "--all"]);
        agrees("a packed tag named like the branch", &work);
        git(&work, &["update-ref", "refs/tags/refs/heads/odd", "HEAD"]);
        agrees("a tag named like a full ref", &work);
    }

    #[test]
    fn every_answer_is_gits_in_worktrees_submodules_and_shallow_clones() {
        let (origin, work) = origin_and_clone();
        let root = work.parent().unwrap().to_path_buf();
        git(&work, &["worktree", "add", "-q", "-b", "task/x", "../tree"]);
        assert!(agrees("a linked worktree", &root.join("tree")) > 20);
        git(&work, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", origin.to_str().unwrap(), "kb"]);
        commit(&work, "kb");
        assert!(agrees("a submodule", &work.join("kb")) > 20);
        agrees("a superproject", &work);
        std::fs::create_dir(work.join("sub")).unwrap();
        agrees("a directory inside a checkout", &work.join("sub"));
        agrees("no repository", &root);
        let url = format!("file://{}", work.display());
        commit(&work, "more");
        git(&root, &["clone", "-q", "--depth", "1", &url, "shallow"]);
        agrees("a shallow clone", &root.join("shallow"));
        git(&root, &["clone", "-q", "--bare", "work", "bare"]);
        agrees("a bare repository", &root.join("bare"));
    }

    #[test]
    fn every_answer_is_gits_whatever_the_config_says() {
        let (_, work) = origin_and_clone();
        let config = std::fs::read_to_string(work.join(".git/config")).unwrap();
        for extra in [
            "[remote \"origin\"]\n\turl = second\n",
            "[remote \"origin\"]\n\turl = \"a;b\" ; c\n",
            "[remote \"origin\"] url = same-line\n",
            "[REMOTE \"origin\"]\n\tURL = other-case\n",
            "[include]\n\tpath = more\n",
            "[core]\n\tbare = true\n",
        ] {
            std::fs::write(work.join(".git/more"), "[remote \"origin\"]\n\turl = included\n").unwrap();
            std::fs::write(work.join(".git/config"), format!("{config}{extra}")).unwrap();
            agrees(extra, &work);
        }
        std::fs::write(work.join(".git/config"), &config).unwrap();
        git(&work, &["config", "extensions.worktreeConfig", "true"]);
        git(&work, &["config", "--worktree", "remote.origin.url", "the-worktrees"]);
        agrees("a worktree config", &work);
    }

    #[test]
    fn a_broken_repository_is_left_to_git() {
        let (_, work) = origin_and_clone();
        std::fs::write(work.join(".git/HEAD"), "").unwrap();
        assert!(answer(&work, &["rev-parse", "HEAD"]).is_none());
        std::fs::write(work.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(work.join(".git/refs/heads/main"), "not a commit\n").unwrap();
        assert!(answer(&work, &["rev-parse", "HEAD"]).is_none());
        assert!(answer(&work, &["status"]).is_none());
    }
}
