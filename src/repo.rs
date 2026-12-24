//! Git access. The caller's repository is only read. All work happens in a private clone that borrows its objects.

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::exec::{self, Interrupt, Spec};
use crate::stop::{Failure, Result, Stage, Stop, internal};

const GIT_LIMIT: Duration = Duration::from_secs(300);

pub struct Repo {
    dir: PathBuf,
    interrupt: Interrupt,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub old_mode: String,
    pub new_mode: String,
    pub old_blob: String,
    pub new_blob: String,
}

impl Change {
    pub fn deleted(&self) -> bool {
        self.new_mode == "000000"
    }

    pub fn added(&self) -> bool {
        self.old_mode == "000000"
    }

    /// The file started or stopped being a program.
    pub fn changes_mode(&self) -> bool {
        self.is_file() && !self.added() && self.old_mode != self.new_mode
    }

    /// Both versions of the file, for the identity of the diff.
    pub fn versions(&self) -> (String, String) {
        let version = |mode, blob| format!("{mode} {blob}");
        (
            version(&self.old_mode, &self.old_blob),
            version(&self.new_mode, &self.new_blob),
        )
    }

    /// Regular files only. Symlinks and submodules have no source text of their own.
    pub fn is_file(&self) -> bool {
        self.new_mode.starts_with("100") && (self.added() || self.old_mode.starts_with("100"))
    }
}

pub fn sha256(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}

fn git(
    dir: &Path,
    args: &[&str],
    interrupt: &Interrupt,
) -> Result<Vec<u8>> {
    git_with(dir, args, &[], interrupt)
}

fn git_with(
    dir: &Path,
    args: &[&str],
    env: &[(String, OsString)],
    interrupt: &Interrupt,
) -> Result<Vec<u8>> {
    let command: Vec<String> = [
        "git",
        // A replacement or a setting on one machine must not hide a change.
        "--no-replace-objects",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.autocrlf=false",
    ]
    .iter()
    .chain(args)
    .map(|&arg| arg.to_owned())
    .collect();
    let spec = Spec {
        argv: &command,
        cwd: dir,
        only_env: None,
        env,
        stdin: None,
        limit: GIT_LIMIT,
    };
    let mut out = exec::run(&spec, Stage::Diff, interrupt)?;
    if out.succeeded() {
        out.stdout()
    } else {
        Err(out.failure(Stage::Diff, "git failed", &command)?.into())
    }
}

fn line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\n')
        .to_owned()
}

/// For the reader. Git gets the full name.
fn short_name(full: &str) -> &str {
    ["refs/remotes/", "refs/heads/"]
        .iter()
        .find_map(|place| full.strip_prefix(place))
        .unwrap_or(full)
}

impl Repo {
    pub fn open(
        dir: &Path,
        interrupt: Interrupt,
    ) -> Result<Self> {
        let dir = fs::canonicalize(dir)
            .map_err(|e| Stop::Usage(format!("--repo {}: {e}", dir.display())))?;
        Ok(Self { dir, interrupt })
    }

    fn git(
        &self,
        args: &[&str],
    ) -> Result<Vec<u8>> {
        git(&self.dir, args, &self.interrupt)
    }

    pub fn commit(
        &self,
        rev: &str,
    ) -> Result<String> {
        self.need_one_meaning(rev)?;
        let wanted = format!("{rev}^{{commit}}");
        self.git(&["rev-parse", "--verify", "--end-of-options", &wanted])
            .map(|bytes| line(&bytes))
            .map_err(|_| Stop::Usage(format!("{rev:?} is not a commit in this repository")))
    }

    /// Git prefers a tag over a branch with the same short name, and only warns about it. The wrong one can leave changes
    /// untested.
    fn need_one_meaning(
        &self,
        rev: &str,
    ) -> Result<()> {
        // The name in an expression such as `main~2`.
        let name = rev.split(['~', '^', ':']).next().unwrap_or_default();
        let name = name.split("@{").next().unwrap_or_default();
        // Git reads a full name and HEAD in only one way.
        if name.is_empty() || name == "HEAD" || name.starts_with("refs/") {
            return Ok(());
        }
        let places = [
            format!("refs/{name}"),
            format!("refs/tags/{name}"),
            format!("refs/heads/{name}"),
            format!("refs/remotes/{name}"),
            format!("refs/remotes/{name}/HEAD"),
        ];
        let mut list = vec!["for-each-ref", "--format=%(refname)"];
        list.extend(places.iter().map(String::as_str));
        let found = line(&self.git(&list)?);
        // A pattern also matches everything below it.
        let found: Vec<&str> = found
            .lines()
            .filter(|full| places.iter().any(|place| place == full))
            .collect();
        if found.len() < 2 {
            return Ok(());
        }
        Err(Stop::Usage(format!(
            "{name:?} is the name of more than one thing, pass the full name: {}",
            found.join(" or ")
        )))
    }

    /// Where `head` left the main branch, and the name of that branch.
    pub fn fork_point(
        &self,
        head: &str,
    ) -> Result<(String, String)> {
        let main = self.main_branch()?;
        let name = short_name(&main);
        let base = self.git(&["merge-base", &main, head]).map_err(|_| {
            Stop::Usage(format!(
                "{head} and {name} have no common commit, pass --base"
            ))
        })?;
        Ok((line(&base), name.to_owned()))
    }

    /// The full name, because a tag can have the same short name. Never a guess between two, because a wrong base would
    /// leave changes untested.
    fn main_branch(&self) -> Result<String> {
        let exists = |name: &&str| self.commit(name).is_ok();
        if let Ok(name) = self.git(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
            && let name = line(&name)
            && exists(&name.as_str())
        {
            return Ok(name);
        }
        for pair in [
            ["refs/remotes/origin/main", "refs/remotes/origin/master"],
            ["refs/heads/main", "refs/heads/master"],
        ] {
            match pair.iter().copied().filter(exists).collect::<Vec<_>>()[..] {
                [] => {},
                [name] => return Ok(name.to_owned()),
                _ => {
                    let [one, two] = pair.map(short_name);
                    let why = format!("{one} and {two} both exist, pass --base");
                    return Err(Stop::Usage(why));
                },
            }
        }
        let why = "no main branch found (origin/HEAD, main or master), pass --base";
        Err(Stop::Usage(why.to_owned()))
    }

    /// Files with changes that are not in `head`, when `head` is what is checked out. It is only for a warning, so a
    /// failure here is no reason to stop. `git diff` would write the index of the user's repository.
    pub fn uncommitted(
        &self,
        head: &str,
    ) -> Vec<String> {
        if self.commit("HEAD").ok().as_deref() != Some(head) {
            return Vec::new();
        }
        let changed = [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
            "--no-renames",
            "--ignore-submodules=dirty",
        ];
        let names = self.git(&changed).unwrap_or_default();
        String::from_utf8_lossy(&names)
            .split_terminator('\0')
            // Two letters for the state and a space.
            .filter_map(|entry| entry.get(3..).map(str::to_owned))
            .collect()
    }

    /// The number of commits between the two. A base that is not an ancestor would mix in changes made by others.
    pub fn distance(
        &self,
        base: &str,
        head: &str,
    ) -> Result<u64> {
        if self
            .git(&["merge-base", "--is-ancestor", base, head])
            .is_err()
        {
            return Err(Stop::Usage(
                "base is not an ancestor of head, pass their merge base".to_owned(),
            ));
        }
        let count = line(&self.git(&["rev-list", "--count", &format!("{base}..{head}")])?);
        count.parse().map_err(|e| internal("git rev-list", e))
    }

    pub fn changes(
        &self,
        base: &str,
        head: &str,
    ) -> Result<Vec<Change>> {
        let raw = self.git(&[
            "diff",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-relative",
            "--ignore-submodules=none",
            base,
            head,
        ])?;
        let broken = || Failure::new(Stage::Diff, "cannot read the list of changed files");
        let text = String::from_utf8(raw)
            .map_err(|_| Failure::new(Stage::Diff, "a changed path is not UTF-8"))?;
        let mut fields = text.split_terminator('\0');
        let mut changes = Vec::new();
        while let Some(meta) = fields.next() {
            let path = fields.next().ok_or_else(broken)?.to_owned();
            let meta: Vec<&str> = meta
                .strip_prefix(':')
                .ok_or_else(broken)?
                .split(' ')
                .collect();
            let [old_mode, new_mode, old_blob, new_blob, _status] = meta[..] else {
                return Err(broken().into());
            };
            let own = str::to_owned;
            changes.push(Change {
                path,
                old_mode: own(old_mode),
                new_mode: own(new_mode),
                old_blob: own(old_blob),
                new_blob: own(new_blob),
            });
        }
        Ok(changes)
    }

    /// Every regular file at a commit.
    pub fn files(
        &self,
        commit: &str,
    ) -> Result<Vec<String>> {
        let raw = self.git(&["ls-tree", "-r", "-z", commit])?;
        // Paths that are not UTF-8 cannot match a pattern in the config.
        Ok(raw
            .split(|byte| *byte == 0)
            .filter_map(|entry| std::str::from_utf8(entry).ok()?.split_once('\t'))
            .filter(|(meta, _)| meta.starts_with("100"))
            .map(|(_, path)| path.to_owned())
            .collect())
    }

    pub fn blob(
        &self,
        id: &str,
    ) -> Result<Vec<u8>> {
        self.git(&["cat-file", "blob", id])
    }

    pub fn file_at(
        &self,
        commit: &str,
        path: &str,
    ) -> Option<Vec<u8>> {
        self.git(&["cat-file", "blob", &format!("{commit}:{path}")])
            .ok()
    }

    /// This repository's place in the cache. The lock lives as long as the returned value.
    pub fn home(
        &self,
        cache: &Path,
        wait: Duration,
    ) -> Result<Home> {
        let common =
            line(&self.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?);
        let dir = cache.join(&sha256(&[common.as_bytes()])[..16]);
        let io = |e| internal("cache folder", e);
        fs::create_dir_all(&dir).map_err(io)?;
        // Test runners print real paths, and on macOS the folder for temporary files is behind a link.
        let dir = fs::canonicalize(dir).map_err(io)?;
        let lock = File::create(dir.join("lock")).map_err(io)?;
        self.acquire(&lock, wait)?;
        Ok(Home {
            dir,
            objects: Path::new(&common).join("objects"),
            _lock: lock,
        })
    }

    /// Check out `head` in one of the private clones. Only one worker may use a number at a time.
    pub fn workspace(
        &self,
        home: &Home,
        head: &str,
        number: usize,
    ) -> Result<Workspace> {
        let place = |name: &str| match number {
            0 => home.dir.join(name),
            _ => home.dir.join(format!("{name}-{number}")),
        };
        let workspace = Workspace {
            root: place("clone"),
            state: place("setup"),
            build: place("build"),
        };
        let io = |e| internal("cache folder", e);
        if self.check_out(&workspace, &home.objects, head).is_err() {
            // The clone can be damaged by a power cut. It holds nothing that cannot be rebuilt.
            for dir in [&workspace.root, &workspace.state] {
                if dir.exists() {
                    fs::remove_dir_all(dir).map_err(io)?;
                }
            }
            self.check_out(&workspace, &home.objects, head)?;
        }
        Ok(workspace)
    }

    fn acquire(
        &self,
        lock: &File,
        wait: Duration,
    ) -> Result<()> {
        let started = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(()),
                Err(TryLockError::Error(e)) => return Err(internal("workspace lock", e)),
                Err(TryLockError::WouldBlock) if self.interrupt.is_set() => {
                    return Err(Failure::new(Stage::Interrupted, "stopped by a signal").into());
                },
                Err(TryLockError::WouldBlock) if started.elapsed() >= wait => {
                    return Err(
                        Failure::new(Stage::Baseline, "another run holds the workspace").into(),
                    );
                },
                Err(TryLockError::WouldBlock) => sleep(Duration::from_millis(200)),
            }
        }
    }

    fn check_out(
        &self,
        workspace: &Workspace,
        objects: &Path,
        head: &str,
    ) -> Result<()> {
        let root = &workspace.root;
        let io = |e| internal("private clone", e);
        fs::create_dir_all(root).map_err(io)?;
        fs::create_dir_all(&workspace.state).map_err(io)?;
        if !root.join(".git").exists() {
            let format = line(&self.git(&["rev-parse", "--show-object-format"])?);
            git(
                root,
                &["init", "--quiet", &format!("--object-format={format}")],
                &self.interrupt,
            )?;
        }
        let info = root.join(".git/objects/info");
        fs::create_dir_all(&info).map_err(io)?;
        fs::write(info.join("alternates"), format!("{}\n", objects.display())).map_err(io)?;
        // Left by a killed run. No other run can own it, because this one holds the lock.
        let _ = fs::remove_file(root.join(".git/index.lock"));
        // Ignored files stay, because they are the warm build and the installed dependencies.
        git(
            root,
            &["checkout", "--quiet", "--force", "--detach", head],
            &self.interrupt,
        )?;
        git(root, &["clean", "-ffdq"], &self.interrupt).map(drop)
    }
}

pub struct Home {
    dir: PathBuf,
    objects: PathBuf,
    _lock: File,
}

pub struct Workspace {
    pub root: PathBuf,
    /// One file per finished setup command.
    pub state: PathBuf,
    /// Outside the clone, so `git clean` leaves it alone.
    pub build: PathBuf,
}

impl Workspace {
    /// Remember the files as they are after the setup. The list is our own, because a test may use the one of the clone.
    pub fn keep(
        &self,
        interrupt: &Interrupt,
    ) -> Result<()> {
        let io = |e| internal("private clone", e);
        // New files of the setup stay like ignored ones, also in the next run, which may skip the setup.
        let others = [
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--directory",
        ];
        let others = git(&self.root, &others, interrupt)?;
        let info = self.root.join(".git/info");
        fs::create_dir_all(&info).map_err(io)?;
        let mut exclude = File::options()
            .create(true)
            .append(true)
            .open(info.join("exclude"))
            .map_err(io)?;
        for path in others
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            exclude.write_all(&ignore_rule(path)).map_err(io)?;
        }
        let own = self.root.join(".git/index");
        fs::copy(&own, self.index()).map_err(io)?;
        // Git reads a file again when it is as new as the list. With a later time it would miss a change made just now.
        let time = fs::metadata(&own).and_then(|index| index.modified());
        let copy = File::options().write(true).open(self.index());
        copy.and_then(|copy| copy.set_modified(time?)).map_err(io)?;
        self.git(&["add", "--update", "."], interrupt)
    }

    /// The next `restore` brings back this file as it is now.
    pub fn keep_file(
        &self,
        path: &str,
        interrupt: &Interrupt,
    ) -> Result<()> {
        self.git(&["update-index", "--", path], interrupt)
    }

    /// Undo what a command did to the files, so that it cannot decide about the next one. Ignored files stay.
    pub fn restore(
        &self,
        interrupt: &Interrupt,
    ) -> Result<()> {
        // Files with the right text keep their time, or the build tool would build them again.
        self.git(&["add", "--refresh", "."], interrupt)?;
        self.git(
            &["checkout-index", "--quiet", "--force", "--all"],
            interrupt,
        )?;
        self.git(&["clean", "-ffdq"], interrupt)
    }

    fn index(&self) -> PathBuf {
        self.state.join("index")
    }

    fn git(
        &self,
        args: &[&str],
        interrupt: &Interrupt,
    ) -> Result<()> {
        let index = [("GIT_INDEX_FILE".to_owned(), self.index().into())];
        git_with(&self.root, args, &index, interrupt).map(drop)
    }
}

/// A line of a `.gitignore` file that means this path and nothing else.
fn ignore_rule(path: &[u8]) -> Vec<u8> {
    let mut rule = b"/".to_vec();
    for &byte in path {
        if b"\\*?[ ".contains(&byte) {
            rule.push(b'\\');
        }
        rule.push(byte);
    }
    rule.push(b'\n');
    rule
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ignore_rule_names_one_path() {
        assert_eq!(ignore_rule(b"a/b"), b"/a/b\n");
        assert_eq!(ignore_rule(b"!a [*?\\"), b"/!a\\ \\[\\*\\?\\\\\n");
    }

    #[test]
    fn links_and_submodules_are_not_files() {
        let is_file = |old: &str, new: &str| {
            Change {
                path: String::new(),
                old_mode: old.to_owned(),
                new_mode: new.to_owned(),
                old_blob: String::new(),
                new_blob: String::new(),
            }
            .is_file()
        };
        assert!(is_file("100644", "100755") && is_file("000000", "100644"));
        assert!(!is_file("100644", "120000") && !is_file("120000", "100644"));
        assert!(!is_file("000000", "120000") && !is_file("000000", "160000"));
    }
}
