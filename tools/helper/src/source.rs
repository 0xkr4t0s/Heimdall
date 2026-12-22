//! The helper's own copy of the source (AI-016, ADR-0062, card K3): where a change that came out of a
//! coding container is looked at, and from where it is sent.
//!
//! The container is not believed. It gives a patch and the commit that patch starts from; that commit
//! must be one the repository really has, and Git applies the patch here. What the operator reviews is
//! then what this copy says is different, and what is sent is that same tree. The copy has no working
//! files: nothing of a change is ever written out as a file, so no path or link in it can lead anywhere,
//! and nothing of it is run.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_helper_protocol::change::{
    BranchState, ChangeKind, ChangeReport, ChangedFile, CodePullRequest, SentChange, Unshown,
};
use heimdall_helper_protocol::{Failure, FailureCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::http::Uri;

use crate::areas;
use crate::git::{Git, text};
use crate::program::last_words;
use crate::settings::CodeSettings;

/// What is shown of one file, and of all of them: more than anyone reads, and less than a message holds.
const FILE_MAX: usize = 512 * 1024;
const SHOWN_MAX: usize = 4 * 1024 * 1024;
/// Files listed as not committed.
const UNCOMMITTED_MAX: usize = 100;
/// A commit made for a review has no date, so that the same change always has the same name.
const NO_DATE: &str = "2000-01-01T00:00:00Z";
const CLAUDE: (&str, &str) = ("Claude Code", "noreply@anthropic.com");

/// What `images/code/change.sh` printed.
#[derive(Debug, PartialEq, Eq)]
pub struct TakenOut {
    base: String,
    head: String,
    uncommitted: Vec<String>,
    messages: Vec<String>,
    patch: Vec<u8>,
}

impl TakenOut {
    pub fn read(printed: &[u8]) -> Option<Self> {
        let mut parts = printed.splitn(5, |b| *b == b'\n');
        let mut line = || std::str::from_utf8(parts.next()?).ok();
        let (base, head) = (line()?.to_owned(), line()?.to_owned());
        let mut list = || {
            let text = STANDARD.decode(line()?).ok()?;
            let items = text.split(|b| *b == 0).map(|item| String::from_utf8_lossy(item).trim().to_owned());
            Some(items.filter(|item| !item.is_empty()).collect::<Vec<_>>())
        };
        let (mut uncommitted, messages) = (list()?, list()?);
        // Two letters for its state come before each name.
        for name in &mut uncommitted {
            *name = name.split_once(' ').map_or("", |(_, name)| name.trim_start()).to_owned();
        }
        uncommitted.truncate(UNCOMMITTED_MAX);
        let patch = parts.next()?.to_vec();
        (is_commit(&base) && is_commit(&head)).then_some(Self { base, head, uncommitted, messages, patch })
    }
}

fn is_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn refused(message: impl Into<String>) -> Failure {
    Failure::new(FailureCode::NotAllowed, message)
}

#[derive(Debug)]
pub struct Source {
    git: Git,
    /// Named after the repository, so that another one in the settings gets a copy of its own.
    folder: PathBuf,
    repository: String,
    target: String,
    /// One at a time in the copy.
    busy: Mutex<()>,
}

/// Where a session's branch is, as the repository has it now.
struct Branch {
    name: String,
    state: BranchState,
    /// Its last commit there.
    last: Option<String>,
}

impl Source {
    /// `folder` is the helper's own.
    pub fn new(settings: &CodeSettings, folder: &Path) -> Self {
        let name = hex::encode(Sha256::digest(settings.repository.as_bytes()));
        Self {
            git: Git::new(settings),
            folder: folder.join(format!("source-{}.git", &name[..16])),
            repository: settings.repository.clone(),
            target: settings.branch.clone(),
            busy: Mutex::new(()),
        }
    }

    async fn git(&self, args: &[&str]) -> Result<String, Failure> {
        text(&self.git.local(&self.folder, &[], args, b"").await?)
    }

    /// Whether `git` with `args` answers yes, for the questions it answers with its exit code.
    async fn holds(&self, args: &[&str]) -> Result<bool, Failure> {
        Ok(self.git.local(&self.folder, &[], args, b"").await?.status.success())
    }

    fn known(&self) -> String {
        format!("refs/remotes/origin/{}", self.target)
    }

    /// Makes the copy when it isn't there, and brings it up to date.
    async fn refresh(&self) -> Result<(), Failure> {
        if !self.folder.join("HEAD").is_file() {
            self.git(&["init", "--quiet", "--bare", "--template="]).await?;
        }
        let branch = format!("+refs/heads/{}:{}", self.target, self.known());
        let fetch =
            ["fetch", "--quiet", "--no-tags", "--no-recurse-submodules", "--", &self.repository, &branch];
        text(&self.git.remote(&self.folder, &fetch).await?).map(|_| ())
    }

    async fn branch(&self, session: &str) -> Result<Branch, Failure> {
        let name = format!("code/{session}");
        let full = format!("refs/heads/{name}");
        let listed =
            text(&self.git.remote(&self.folder, &["ls-remote", "--", &self.repository, &full]).await?)?;
        let last = listed.lines().find_map(|line| line.strip_suffix(&full)).map(|id| id.trim().to_owned());
        let state = match &last {
            None => BranchState::New,
            // A commit this copy doesn't have was made elsewhere.
            Some(last) if self.holds(&["merge-base", "--is-ancestor", last, &sent(session)]).await? => {
                BranchState::Sent
            }
            Some(_) => BranchState::Changed,
        };
        Ok(Branch { name, state, last })
    }

    /// Applies what came out of `session`'s container, keeps it for [`Source::send`] and says what is in
    /// it.
    pub async fn review(&self, session: &str, taken: TakenOut) -> Result<ChangeReport, Failure> {
        let _busy = self.busy.lock().await;
        self.refresh().await?;
        let TakenOut { base, head, uncommitted, messages, patch } = taken;
        if !self.holds(&["merge-base", "--is-ancestor", &base, &self.known()]).await? {
            return Err(refused(format!(
                "the session doesn't start from a commit of {} in {}; start a new session",
                self.target, self.repository
            )));
        }
        let tree = self.apply(&base, &patch).await?;
        let version = self.keep(&base, &tree, session).await?;
        let mut files = self.files(&base, &tree).await?;
        self.add_diffs(&base, &tree, &mut files).await?;
        let branch = self.branch(session).await?;

        let mut problems: Vec<String> = files.iter().filter_map(|(file, mode)| problem(file, mode)).collect();
        if branch.state == BranchState::Changed {
            problems.push(format!(
                "The branch {} has changes in the repository that didn't come from here.",
                branch.name
            ));
        }
        if problems.is_empty() && !files.is_empty() {
            self.git(&["update-ref", &reviewed(session), &version]).await?;
        } else {
            self.git(&["update-ref", "-d", &reviewed(session)]).await?;
        }
        let (name, address) = self.identity().await?;
        Ok(ChangeReport {
            session: session.to_owned(),
            version,
            base,
            head,
            files: files.into_iter().map(|(file, _)| file).collect(),
            problems,
            uncommitted,
            messages,
            repository: self.repository.clone(),
            target: self.target.clone(),
            branch: branch.name,
            branch_state: branch.state,
            author: format!("{name} <{address}>"),
        })
    }

    /// The tree that `patch` makes of `base`, in an index that is thrown away.
    async fn apply(&self, base: &str, patch: &[u8]) -> Result<String, Failure> {
        let scratch = tempfile::tempdir()
            .map_err(|e| Failure::new(FailureCode::Internal, format!("no temporary folder: {e}")))?;
        let index = scratch.path().join("index");
        let env: [(&str, &OsStr); 1] = [("GIT_INDEX_FILE", index.as_os_str())];
        text(&self.git.local(&self.folder, &env, &["read-tree", base], b"").await?)?;
        if !patch.is_empty() {
            // Git itself refuses a path that leaves the source or goes into `.git`.
            let apply = ["apply", "--cached", "--whitespace=nowarn", "-"];
            let applied = self.git.local(&self.folder, &env, &apply, patch).await?;
            if !applied.status.success() {
                let why = last_words(&applied.stderr);
                return Err(refused(format!("the change can't be applied to a clean copy: {why}")));
            }
        }
        text(&self.git.local(&self.folder, &env, &["write-tree"], b"").await?)
    }

    /// A commit of `tree` on `base` that only this copy has.
    async fn keep(&self, base: &str, tree: &str, session: &str) -> Result<String, Failure> {
        let author = (CLAUDE.0, CLAUDE.1, Some(NO_DATE));
        self.commit(tree, base, &format!("Session {session}, for review"), author).await
    }

    async fn commit(
        &self,
        tree: &str,
        parent: &str,
        message: &str,
        (name, address, date): (&str, &str, Option<&str>),
    ) -> Result<String, Failure> {
        let mut env: Vec<(&str, &OsStr)> = vec![
            ("GIT_AUTHOR_NAME", name.as_ref()),
            ("GIT_AUTHOR_EMAIL", address.as_ref()),
            ("GIT_COMMITTER_NAME", name.as_ref()),
            ("GIT_COMMITTER_EMAIL", address.as_ref()),
        ];
        if let Some(date) = date {
            env.extend([("GIT_AUTHOR_DATE", date.as_ref()), ("GIT_COMMITTER_DATE", date.as_ref())]);
        }
        let args = ["commit-tree", tree, "-p", parent, "-F", "-"];
        text(&self.git.local(&self.folder, &env, &args, message.as_bytes()).await?)
    }

    /// What `tree` changes in `base`, each with its new mode.
    async fn files(&self, base: &str, tree: &str) -> Result<Vec<(ChangedFile, String)>, Failure> {
        let diff = |what: &'static str| async move {
            self.git(&["diff-tree", "-r", what, "-z", "--no-renames", "--no-abbrev", base, tree]).await
        };
        let (raw, counts) = (diff("--raw").await?, diff("--numstat").await?);
        let unreadable = || Failure::new(FailureCode::Internal, "Git's list of the changes can't be read");
        let mut raw = raw.split_terminator('\0');
        let mut counts = counts.split_terminator('\0');
        let mut files = Vec::new();
        while let Some(entry) = raw.next() {
            let words: Vec<&str> = entry.trim_start_matches(':').split(' ').collect();
            let ([old, new, _, _, kind], Some(path)) = (&words[..], raw.next()) else {
                return Err(unreadable());
            };
            let count: Vec<&str> = counts.next().ok_or_else(unreadable)?.splitn(3, '\t').collect();
            let [added, removed, counted] = count[..] else { return Err(unreadable()) };
            if counted != path {
                return Err(unreadable());
            }
            let file = ChangedFile {
                path: path.to_owned(),
                kind: match *kind {
                    "A" => ChangeKind::Added,
                    "D" => ChangeKind::Deleted,
                    _ => ChangeKind::Modified,
                },
                areas: areas::of(path),
                executable: *new == "100755" && *old != "100755",
                added: added.parse().unwrap_or(0),
                removed: removed.parse().unwrap_or(0),
                diff: None,
                unshown: None,
            };
            files.push((file, (*new).to_owned()));
        }
        Ok(files)
    }

    async fn add_diffs(
        &self,
        base: &str,
        tree: &str,
        files: &mut [(ChangedFile, String)],
    ) -> Result<(), Failure> {
        let args = ["diff-tree", "-r", "-p", "--no-renames", "--no-ext-diff", "--no-textconv", "--no-color"];
        let output = self.git.local(&self.folder, &[], &[&args[..], &[base, tree]].concat(), b"").await?;
        text(&output)?;
        let parts = by_file(&output.stdout);
        if parts.len() != files.len() {
            return Err(Failure::new(FailureCode::Internal, "Git's differences can't be read"));
        }
        let mut shown = 0;
        for ((file, _), part) in files.iter_mut().zip(parts) {
            match hunks(part) {
                None => file.unshown = Some(Unshown::Binary),
                Some(hunks) if hunks.len() > FILE_MAX || shown + hunks.len() > SHOWN_MAX => {
                    file.unshown = Some(Unshown::TooLarge);
                }
                Some(hunks) => {
                    shown += hunks.len();
                    file.diff = Some(String::from_utf8_lossy(hunks).into_owned());
                }
            }
        }
        Ok(())
    }

    /// The name and address the operator's Git puts on commits, or Claude Code's without one.
    async fn identity(&self) -> Result<(String, String), Failure> {
        let mut both = Vec::new();
        for what in ["user.name", "user.email"] {
            let found = self.git.remote(&self.folder, &["config", "--get", what]).await?;
            both.push(text(&found).unwrap_or_default());
        }
        Ok(match &both[..] {
            [name, address] if !name.is_empty() && !address.is_empty() => (name.clone(), address.clone()),
            _ => (CLAUDE.0.to_owned(), CLAUDE.1.to_owned()),
        })
    }

    /// Sends the version that was reviewed last to the session's branch, and opens a pull request.
    pub async fn send(&self, asked: &CodePullRequest) -> Result<SentChange, Failure> {
        if let Some(problem) = asked.problem() {
            return Err(Failure::new(FailureCode::BadInput, problem));
        }
        let _busy = self.busy.lock().await;
        let kept = self.git(&["rev-parse", "--verify", "--quiet", &reviewed(&asked.session)]).await;
        if kept.ok().as_ref() != Some(&asked.version) {
            return Err(refused("this isn't the version that was looked at last; look at the changes again"));
        }
        let branch = self.branch(&asked.session).await?;
        if branch.state == BranchState::Changed {
            return Err(refused(format!(
                "the branch {} has changes in the repository that didn't come from here",
                branch.name
            )));
        }
        let commit = self.push(asked, &branch).await?;
        let sent = SentChange {
            branch: branch.name.clone(),
            commit,
            url: None,
            updated: false,
            problem: None,
            open_at: None,
        };
        // The branch is there now, so what goes wrong from here on isn't a failure of the whole.
        Ok(match self.open(asked, &branch.name).await {
            Ok((url, updated)) => SentChange { url: Some(url), updated, ..sent },
            Err(failure) => {
                SentChange { problem: Some(failure.message), open_at: self.open_at(&branch.name), ..sent }
            }
        })
    }

    /// Brings the session's branch to the reviewed tree with one commit, unless it is there already.
    async fn push(&self, asked: &CodePullRequest, branch: &Branch) -> Result<String, Failure> {
        let tree = self.git(&["rev-parse", &format!("{}^{{tree}}", asked.version)]).await?;
        let parent = match &branch.last {
            Some(last) => last.clone(),
            None => self.git(&["rev-parse", &format!("{}^", asked.version)]).await?,
        };
        if branch.last.is_some() && self.git(&["rev-parse", &format!("{parent}^{{tree}}")]).await? == tree {
            return Ok(parent);
        }
        let (name, address) = self.identity().await?;
        let (title, words) = (asked.title.trim(), asked.text.replace("\r\n", "\n"));
        let message =
            format!("{title}\n\n{}\n\nCo-Authored-By: Claude <noreply@anthropic.com>\n", words.trim());
        let commit = self.commit(&tree, &parent, &message, (&name, &address, None)).await?;
        // First, so that a branch that arrived is known to be ours whatever happens to this process.
        self.git(&["update-ref", &sent(&asked.session), &commit]).await?;
        // Without force: a branch that moved meanwhile stays as it is.
        let to = format!("{commit}:refs/heads/{}", branch.name);
        let pushed = self.git.remote(&self.folder, &["push", "--quiet", "--", &self.repository, &to]).await?;
        if pushed.status.success() {
            return Ok(commit);
        }
        let why = why_not_pushed(&pushed.stderr);
        Err(Failure::new(
            FailureCode::RepositoryFailed,
            format!("the repository didn't take the branch: {why}"),
        ))
    }

    /// The host, the owner and the name of the repository, when it is addressed as GitHub does.
    fn on_github(&self) -> Option<(String, String, String)> {
        let uri: Uri = self.repository.parse().ok()?;
        let path = uri.path().trim_matches('/');
        let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
        let named = |part: &str| {
            !part.is_empty()
                && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        (named(owner) && named(name))
            .then(|| (uri.host().unwrap_or_default().into(), owner.into(), name.into()))
    }

    fn open_at(&self, branch: &str) -> Option<String> {
        let (host, owner, name) = self.on_github().filter(|(host, ..)| host == "github.com")?;
        Some(format!("https://{host}/{owner}/{name}/compare/{}...{branch}?expand=1", self.target))
    }

    /// The pull request of `branch`: the one that is open, or a new one. `true` for the first.
    async fn open(&self, asked: &CodePullRequest, branch: &str) -> Result<(String, bool), Failure> {
        let no_address =
            || Failure::new(FailureCode::RepositoryFailed, "GitHub didn't say where the pull request is");
        let (host, owner, name) = self
            .on_github()
            .ok_or_else(|| Failure::new(FailureCode::RepositoryFailed, "the repository isn't on GitHub"))?;
        let address = |pull: &Value| {
            let url = pull["html_url"].as_str()?;
            url.starts_with(&format!("https://{host}/")).then(|| url.to_owned())
        };
        let pulls = format!("repos/{owner}/{name}/pulls");
        let (from, to) = (format!("head={owner}:{branch}"), format!("base={}", self.target));
        let find = ["--method", "GET", &pulls, "-f", &from, "-f", &to, "-f", "state=open"];
        let found = self.git.github(&host, &find, b"").await?;
        if let Some(pull) = found.get(0) {
            return address(pull).map(|url| (url, true)).ok_or_else(no_address);
        }
        let new =
            json!({"title": asked.title.trim(), "body": asked.text, "head": branch, "base": self.target});
        let create = ["--method", "POST", &pulls, "--input", "-"];
        let made = self.git.github(&host, &create, new.to_string().as_bytes()).await?;
        address(&made).map(|url| (url, false)).ok_or_else(no_address)
    }
}

/// The version of a session that was reviewed last and can be sent.
fn reviewed(session: &str) -> String {
    format!("refs/heimdall/reviewed/{session}")
}

/// The commit last sent to a session's branch.
fn sent(session: &str) -> String {
    format!("refs/heimdall/sent/{session}")
}

/// Why a change with this file in it can't be sent. `mode` is the file's new one.
fn problem(file: &ChangedFile, mode: &str) -> Option<String> {
    let path = file.path.escape_default();
    match mode {
        "120000" => return Some(format!("{path} is a symbolic link.")),
        "160000" => return Some(format!("{path} is a submodule.")),
        _ => {}
    }
    if file.path.to_lowercase().ends_with(".gitmodules") {
        return Some(format!("{path} sets up submodules."));
    }
    // What a name looks like must be what it is, and every name in the source is plain.
    let plain = file.path.chars().all(|c| c == ' ' || c.is_ascii_graphic());
    (!plain).then(|| format!("{path} has a name with unusual characters."))
}

/// The parts of a whole patch, one for each file. Every line of a file's content starts with a space, a
/// sign or a backslash, so only Git itself can write this start of a line.
fn by_file(patch: &[u8]) -> Vec<&[u8]> {
    const START: &[u8] = b"diff --git ";
    let mut starts = Vec::new();
    let mut at = 0;
    for line in patch.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(START) {
            starts.push(at);
        }
        at += line.len();
    }
    let ends = starts.iter().skip(1).copied().chain([patch.len()]);
    starts.iter().zip(ends).map(|(start, end)| &patch[*start..end]).collect()
}

/// The hunks of one file's part; `None` when Git doesn't take the file for text.
fn hunks(part: &[u8]) -> Option<&[u8]> {
    let mut at = 0;
    for line in part.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"@@ ") {
            return Some(&part[at..]);
        }
        if line.starts_with(b"Binary files ") {
            return None;
        }
        at += line.len();
    }
    Some(&[])
}

/// The lines of `git push` that say why, in place of its last one, which only says that it didn't work.
fn why_not_pushed(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let says = |line: &&str| ["remote:", "fatal:", "ERROR:", "!"].iter().any(|start| line.starts_with(start));
    let lines: Vec<&str> = text.lines().map(str::trim).filter(says).collect();
    if lines.is_empty() { last_words(stderr) } else { lines.join(" ").chars().take(600).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789012345678901234567890123456789";

    #[test]
    fn what_the_container_printed_is_read_or_refused() {
        let files = STANDARD.encode(" M a b.rs\0?? new/\0");
        let messages = STANDARD.encode("First\n\nwhy\n\0Second\n\0");
        let printed = format!("{COMMIT}\n{COMMIT}\n{files}\n{messages}\ndiff\n\n");
        let taken = TakenOut::read(printed.as_bytes()).unwrap();
        assert_eq!(taken.uncommitted, ["a b.rs", "new/"]);
        assert_eq!(taken.messages, ["First\n\nwhy", "Second"]);
        assert_eq!(taken.patch, b"diff\n\n");
        let nothing = format!("{COMMIT}\n{COMMIT}\n\n\n");
        assert_eq!(TakenOut::read(nothing.as_bytes()).unwrap().patch, b"");
        for wrong in [
            "",
            COMMIT,
            "main\nmain\n\n\n",
            &format!("--all\n{COMMIT}\n\n\n"),
            &format!("{COMMIT}\n{COMMIT}\n!\n\n"),
        ] {
            assert_eq!(TakenOut::read(wrong.as_bytes()), None, "{wrong}");
        }
    }

    #[test]
    fn a_line_in_a_file_never_starts_another_file() {
        let patch = b"diff --git a/a b/a\nindex 1..2\n@@ -1 +1,2 @@\n one\n+diff --git a/x b/x\n\
            diff --git a/b b/b\nBinary files a/b and b/b differ\n\
            diff --git a/c b/c\nold mode 100644\nnew mode 100755\n";
        let parts = by_file(patch);
        assert_eq!(parts.len(), 3);
        assert_eq!(hunks(parts[0]).unwrap(), b"@@ -1 +1,2 @@\n one\n+diff --git a/x b/x\n");
        assert_eq!(hunks(parts[1]), None);
        assert_eq!(hunks(parts[2]).unwrap(), b"");
        assert!(by_file(b"").is_empty());
    }

    #[test]
    fn a_refused_push_says_why() {
        let said =
            b"remote: Permission to a/b denied to c.\nfatal: unable to access 'https://github.com/a/b/'\n";
        assert!(why_not_pushed(said).starts_with("remote: Permission to a/b denied to c. fatal:"));
        assert_eq!(why_not_pushed(b"something else\n"), "something else");
    }
}
