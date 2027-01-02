//! Git access. The caller's repository is only read. All work happens in a private clone that borrows its objects.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
    git_with(dir, args, &[], None, interrupt)
}

fn git_with(
    dir: &Path,
    args: &[&str],
    env: &[(String, OsString)],
    stdin: Option<&[u8]>,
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
        hide_env: &[],
        env,
        stdin,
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

/// Only for the reader, because a tag can have the same short name.
fn short_name(full: &str) -> &str {
    ["refs/remotes/", "refs/heads/"]
        .iter()
        .find_map(|place| full.strip_prefix(place))
        .unwrap_or(full)
}

fn unclear(rev: &str) -> Stop {
    Stop::Usage(format!(
        "{rev:?} can have a meaning that git does not show, pass a branch, a tag, a hash or HEAD, if needed with ~ or ^ and \
         a number after it"
    ))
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

    /// The only way from a name to a commit. Everything after it works with the hash. Git reads some names in more than one
    /// way, takes one of them and only warns. The wrong one can leave changes untested. So only a name whose every meaning
    /// is known and is the same commit gets through, with nothing but `~` or `^` and numbers after it.
    pub fn commit(
        &self,
        rev: &str,
    ) -> Result<String> {
        let unknown = || Stop::Usage(format!("{rev:?} is not a commit in this repository"));
        let commit = self.peel(rev).map_err(|_| unknown())?;
        let (name, steps) = rev.split_at(rev.find(['~', '^']).unwrap_or(rev.len()));
        let named = if steps.is_empty() {
            commit.clone()
        } else {
            self.peel(name).map_err(|_| unknown())?
        };
        if !steps.chars().all(|c| "~^0123456789".contains(c)) {
            return Err(unclear(rev));
        }
        // HEAD stands for a branch, or for a commit when no branch is checked out.
        let head = match name {
            "@" | "HEAD" => line(&self.git(&["rev-parse", "--symbolic-full-name", "HEAD"])?),
            _ => name.to_owned(),
        };
        // Git reads a full hash in only one way.
        if ["HEAD", &named].contains(&head.as_str()) {
            return Ok(commit);
        }
        let meanings = self.meanings(&head)?;
        // Such as `@{-1}`, which git replaces with the name of a branch before it looks for that name.
        if meanings.is_empty() {
            return Err(unclear(rev));
        }
        if meanings.iter().all(|(_, other)| *other == named) {
            return Ok(commit);
        }
        let list: Vec<String> = meanings
            .iter()
            .map(|(full, other)| format!("{full} ({other:.12})"))
            .collect();
        Err(Stop::Usage(format!(
            "{name:?} is a name for more than one commit, pass the full name or the full hash: {}. Git takes {named:.12}",
            list.join(", ")
        )))
    }

    fn peel(
        &self,
        rev: &str,
    ) -> Result<String> {
        let wanted = format!("{rev}^{{commit}}");
        self.git(&["rev-parse", "--verify", "--end-of-options", &wanted])
            .map(|bytes| line(&bytes))
    }

    /// The full names and hashes that `name` can stand for, each with its commit.
    fn meanings(
        &self,
        name: &str,
    ) -> Result<Vec<(String, String)>> {
        let mut found;
        if name.starts_with("refs/") {
            // Git would also take a tag that is called `refs/heads/main`.
            found = self.refs(&[name.to_owned()])?;
        } else {
            found = self.refs(&[
                format!("refs/{name}"),
                format!("refs/tags/{name}"),
                format!("refs/heads/{name}"),
                format!("refs/remotes/{name}"),
                format!("refs/remotes/{name}/HEAD"),
            ])?;
            // The end of a name from `git describe` is a hash as well.
            let hash = name.rsplit("-g").next().unwrap_or_default();
            let hashes = line(&self.git(&["rev-parse", &format!("--disambiguate={hash}")])?);
            found.extend(
                hashes
                    .lines()
                    .map(|hash| (hash.to_owned(), hash.to_owned())),
            );
        }
        // A file can have the same short hash, but it is no commit.
        let commit =
            |(full, hash): (String, String)| self.peel(&hash).ok().map(|commit| (full, commit));
        Ok(found.into_iter().filter_map(commit).collect())
    }

    /// Those of the full names that exist, each with its hash. The hash comes from the list of all refs, because a file
    /// system that ignores letter case can give git the file of `Main` when it looks for `main`.
    fn refs(
        &self,
        names: &[String],
    ) -> Result<Vec<(String, String)>> {
        let mut list = vec![
            "for-each-ref",
            "--format=%(refname) %(objectname) %(symref)",
        ];
        list.extend(names.iter().map(String::as_str));
        let mut found = Vec::new();
        for entry in line(&self.git(&list)?).lines() {
            let mut parts = entry.split(' ').map(str::to_owned);
            let mut next = || parts.next().unwrap_or_default();
            let (full, hash, target) = (next(), next(), next());
            // A pattern also matches everything below it.
            if !names.contains(&full) {
                continue;
            }
            if target.is_empty() {
                found.push((full, hash));
            } else {
                // Git looks for the target by its name, so its hash must come from the list as well.
                let target = self.refs(&[target])?;
                found.extend(target.into_iter().map(|(_, hash)| (full.clone(), hash)));
            }
        }
        Ok(found)
    }

    /// Where `head` left the main branch, and the name of that branch.
    pub fn fork_point(
        &self,
        head: &str,
    ) -> Result<(String, String)> {
        let (main, name) = self.main_branch()?;
        let base = self.git(&["merge-base", &main, head]).map_err(|_| {
            Stop::Usage(format!(
                "{head} and {name} have no common commit, pass --base"
            ))
        })?;
        Ok((line(&base), name))
    }

    /// Its commit, and its name for the reader. Never a guess between two, because a wrong base would leave changes
    /// untested.
    fn main_branch(&self) -> Result<(String, String)> {
        let find = |full: &str| -> Result<Option<(String, String)>> {
            if self.refs(&[full.to_owned()])?.is_empty() {
                return Ok(None);
            }
            Ok(Some((self.commit(full)?, short_name(full).to_owned())))
        };
        if let Ok(full) = self.git(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
            && let Some(found) = find(&line(&full))?
        {
            return Ok(found);
        }
        for [main, master] in [
            ["refs/remotes/origin/main", "refs/remotes/origin/master"],
            ["refs/heads/main", "refs/heads/master"],
        ] {
            match [find(main)?, find(master)?] {
                [None, None] => {},
                [Some(found), None] | [None, Some(found)] => return Ok(found),
                [Some((_, one)), Some((_, two))] => {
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

    pub fn blobs(
        &self,
        ids: &[&str],
    ) -> Result<BTreeMap<String, Vec<u8>>> {
        let wanted: BTreeSet<&str> = ids
            .iter()
            .copied()
            .filter(|id| !id.is_empty() && !id.bytes().all(|b| b == b'0'))
            .collect();
        if wanted.is_empty() {
            return Ok(BTreeMap::new());
        }
        if wanted
            .iter()
            .any(|id| id.bytes().any(|b| matches!(b, b'\n' | b'\r' | b' ')))
        {
            return Err(Failure::new(Stage::Diff, "cannot read git blobs").into());
        }
        let input: String = wanted.iter().map(|id| format!("{id}\n")).collect();
        let args = ["cat-file", "--batch"];
        let raw = git_with(
            &self.dir,
            &args,
            &[],
            Some(input.as_bytes()),
            &self.interrupt,
        )?;
        parse_batch_blobs(&raw, wanted.len())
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
            dirty: AtomicBool::new(true),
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

fn parse_batch_blobs(
    mut rest: &[u8],
    expected: usize,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let broken = || Failure::new(Stage::Diff, "cannot read git blobs");
    let mut blobs = BTreeMap::new();
    while !rest.is_empty() {
        let newline = rest.iter().position(|&b| b == b'\n').ok_or_else(broken)?;
        let header = std::str::from_utf8(&rest[..newline]).map_err(|_| broken())?;
        let parts: Vec<&str> = header.split(' ').collect();
        let [oid, "blob", size] = parts[..] else {
            return Err(broken().into());
        };
        let size: usize = size.parse().map_err(|_| broken())?;
        let start = newline + 1;
        let end = start.checked_add(size).ok_or_else(broken)?;
        if rest.get(end) != Some(&b'\n') {
            return Err(broken().into());
        }
        blobs.insert(oid.to_owned(), rest[start..end].to_vec());
        rest = &rest[end + 1..];
    }
    if blobs.len() != expected {
        return Err(broken().into());
    }
    Ok(blobs)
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
    dirty: AtomicBool,
}

const SETUP_EXCLUDE: &[u8] = b"# saboteur setup\n";
const INLINE_SETUP_EXCLUDE: &[u8] = b"\n# saboteur setup\n";

impl Workspace {
    #[cfg(test)]
    pub fn dummy(root: PathBuf) -> Self {
        Self {
            state: root.join("state"),
            build: root.join("build"),
            root,
            dirty: AtomicBool::new(false),
        }
    }

    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Remember the files as they are after the setup. The list is our own, because a test may use the one of the clone.
    pub fn keep(
        &self,
        interrupt: &Interrupt,
    ) -> Result<()> {
        let io = |e| internal("private clone", e);
        let info = self.root.join(".git/info");
        fs::create_dir_all(&info).map_err(io)?;
        let exclude = info.join("exclude");
        let existing = fs::read(&exclude).unwrap_or_default();
        let user_exclude = strip_setup_exclude(&existing);
        fs::write(&exclude, user_exclude).map_err(io)?;
        // New files of the setup stay like ignored ones, also in the next run, which may skip the setup.
        let others = [
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--directory",
        ];
        let others = git(&self.root, &others, interrupt)?;
        fs::write(&exclude, update_exclude(user_exclude, &others)).map_err(io)?;
        let own = self.root.join(".git/index");
        fs::copy(&own, self.index()).map_err(io)?;
        // Git reads a file again when it is as new as the list. With a later time it would miss a change made just now.
        let time = fs::metadata(&own).and_then(|index| index.modified());
        let copy = File::options().write(true).open(self.index());
        copy.and_then(|copy| copy.set_modified(time?)).map_err(io)?;
        self.git(&["add", "--update", "."], interrupt)?;
        self.dirty.store(false, Ordering::Relaxed);
        Ok(())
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
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return Ok(());
        }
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
        git_with(&self.root, args, &index, None, interrupt).map(drop)
    }
}

fn strip_setup_exclude(existing: &[u8]) -> &[u8] {
    if existing.starts_with(SETUP_EXCLUDE) {
        return b"";
    }
    let marker = existing
        .windows(INLINE_SETUP_EXCLUDE.len())
        .position(|window| window == INLINE_SETUP_EXCLUDE);
    marker.map_or(existing, |pos| &existing[..=pos])
}

fn update_exclude(
    existing: &[u8],
    others: &[u8],
) -> Vec<u8> {
    let mut out = strip_setup_exclude(existing).to_vec();
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(SETUP_EXCLUDE);
    for path in others
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        out.extend_from_slice(&ignore_rule(path));
    }
    out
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
    fn repeated_exclude_updates_replace_only_the_managed_section() {
        let first = update_exclude(b"# user note\n*.tmp", b"dist\0vendor/\0");
        assert_eq!(
            first,
            b"# user note\n*.tmp\n# saboteur setup\n/dist\n/vendor/\n"
        );
        let second = update_exclude(&first, b"vendor/\0out\0");
        assert_eq!(
            second,
            b"# user note\n*.tmp\n# saboteur setup\n/vendor/\n/out\n"
        );
        let cleared = update_exclude(&second, b"");
        assert_eq!(cleared, b"# user note\n*.tmp\n# saboteur setup\n");

        let from_empty = update_exclude(b"", b"a\0");
        assert_eq!(from_empty, b"# saboteur setup\n/a\n");
        let replaced = update_exclude(&from_empty, b"b\0");
        assert_eq!(replaced, b"# saboteur setup\n/b\n");

        let with_blank = b"# user note\n\n# saboteur setup\n/dist\n";
        assert_eq!(strip_setup_exclude(with_blank), b"# user note\n\n");
        assert_eq!(
            update_exclude(with_blank, b"out\0"),
            b"# user note\n\n# saboteur setup\n/out\n"
        );
    }

    #[test]
    fn batch_blob_records_are_parsed_and_checked() {
        let raw = b"aa blob 5\nhi\n!\0\nbb blob 0\n\n";
        let blobs = parse_batch_blobs(raw, 2).unwrap();
        assert_eq!(blobs["aa"], b"hi\n!\0");
        assert_eq!(blobs["bb"], b"");
        for bad in [
            &b"aa missing\n"[..],
            b"aa tree 0\n\n",
            b"aa blob 3\nhi\n",
            b"aa blob 2\nhi",
        ] {
            assert!(parse_batch_blobs(bad, 1).is_err());
        }
        assert!(parse_batch_blobs(b"", 1).is_err());
    }

    #[test]
    fn blobs_and_workspace_dirty_tracking_work_in_a_clone() {
        let dir = tempfile::tempdir().unwrap();
        let (repo_dir, cache_dir) = (dir.path().join("repo"), dir.path().join("cache"));
        fs::create_dir_all(&repo_dir).unwrap();
        let interrupt = Interrupt::default();
        let run_git = |args: &[&str]| git(&repo_dir, args, &interrupt).unwrap();
        run_git(&["init", "-q", "-b", "main"]);
        fs::write(repo_dir.join("a.txt"), "one\n").unwrap();
        fs::write(repo_dir.join("b.txt"), "two\n").unwrap();
        run_git(&["add", "-A"]);
        run_git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "commit",
            "-qm",
            "init",
        ]);

        let repo = Repo::open(&repo_dir, interrupt.clone()).unwrap();
        let head = repo.commit("HEAD").unwrap();
        let id_a = line(&run_git(&["rev-parse", "HEAD:a.txt"]));
        let id_b = line(&run_git(&["rev-parse", "HEAD:b.txt"]));
        let zero = "0".repeat(id_a.len());
        assert!(repo.blobs(&["", &zero]).unwrap().is_empty());
        let fetched = repo.blobs(&[&id_a, &id_b, &id_a, &zero]).unwrap();
        assert_eq!(fetched.len(), 2);
        assert_eq!(fetched[&id_a], b"one\n");
        assert_eq!(fetched[&id_b], b"two\n");
        assert!(repo.blobs(&["deadbeef"]).is_err());

        let home = repo.home(&cache_dir, Duration::from_secs(5)).unwrap();
        let ws = repo.workspace(&home, &head, 0).unwrap();
        let exclude_file = ws.root.join(".git/info/exclude");
        fs::write(&exclude_file, "# keep me\n").unwrap();
        fs::write(ws.root.join("setup_out"), "built").unwrap();
        ws.keep(&interrupt).unwrap();
        ws.keep(&interrupt).unwrap();
        let exclude = fs::read_to_string(&exclude_file).unwrap();
        assert_eq!(exclude, "# keep me\n# saboteur setup\n/setup_out\n");

        let read = |name: &str| fs::read_to_string(ws.root.join(name)).unwrap();
        fs::write(ws.root.join("a.txt"), "changed\n").unwrap();
        ws.restore(&interrupt).unwrap();
        assert_eq!(read("a.txt"), "changed\n");
        ws.mark_dirty();
        ws.restore(&interrupt).unwrap();
        assert_eq!(read("a.txt"), "one\n");
        assert_eq!(read("setup_out"), "built");
        fs::write(ws.root.join("a.txt"), "changed again\n").unwrap();
        ws.restore(&interrupt).unwrap();
        assert_eq!(read("a.txt"), "changed again\n");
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
