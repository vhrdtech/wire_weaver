//! Assembles the WireWeaver book from the pages of the repositories it takes by git. `book_sources.toml` at the
//! repository root names each one either by a package `Cargo.lock` pins, its pages relative to that package's
//! directory, or by its git URL and branch, its pages relative to the repository's root in a checkout of that branch
//! (no revision is pinned: the branch's latest commit, as for a git dependency); and the directory under `docs/` they
//! go to. [assemble] copies them there with the repository's feature tracker as `features.md`, and writes a
//! `.gitignore` naming the copies, so they never enter this repository. Files a page includes as snippets go to
//! [SNIPPETS_DIR].

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use ww_snapshots::cargo::CargoSources;

/// The file at the repository root that lists the sources.
pub const SOURCES_FILE: &str = "book_sources.toml";

/// Most pages one source may bring.
const PAGES_MAX: usize = 256;

/// Environment variable naming the directory the checkouts of git sources are kept in.
pub const CHECKOUTS_ENV: &str = "WW_BOOK_CHECKOUTS";

/// One repository whose pages are part of the book.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// A package of that repository, as `Cargo.lock` names it; or [Source::git]
    pub package: Option<String>,
    /// The repository's git URL, taken at [Source::branch]; or [Source::package]
    pub git: Option<String>,
    /// The branch of [Source::git]
    pub branch: Option<String>,
    /// The repository's name as the book shows it; [Source::package], or the URL's last path segment, when left out
    pub name: Option<String>,
    /// Directory of its pages, relative to the package's directory (the repository root for a git source)
    pub pages: PathBuf,
    /// Directory under `docs/` the pages go to
    pub into: PathBuf,
    /// Its feature tracker, relative to the package's directory (the repository root for a git source)
    pub features: Option<PathBuf>,
    /// File name of the tracker's page under [Source::into]; [TRACKER_PAGE] when left out
    pub features_page: Option<String>,
    /// URL of the repository's own book, which builds its pages apart from this one: they are not copied, and the
    /// tracker's links to them point into that book
    pub book: Option<String>,
}

/// File name of a tracker's page when its source names none.
pub const TRACKER_PAGE: &str = "features.md";

impl Source {
    /// File name of the tracker's page under [Source::into].
    pub fn tracker_page(&self) -> &str {
        self.features_page.as_deref().unwrap_or(TRACKER_PAGE)
    }

    /// The repository's name as the book shows it.
    pub fn name(&self) -> &str {
        if let Some(name) = self.name.as_deref().or(self.package.as_deref()) {
            return name;
        }
        let url = self
            .git
            .as_deref()
            .unwrap_or_default()
            .trim_end_matches('/');
        let last = url.rsplit(['/', ':']).next().unwrap_or(url);
        last.strip_suffix(".git").unwrap_or(last)
    }
}

/// Whether [locate] brings an existing checkout of a git source up to its branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Update {
    /// Fetch the branch; keep the checkout as it is when the fetch fails (offline)
    Fetch,
    /// Use the checkout as it is; clone only one that is missing
    Keep,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourcesFile {
    #[serde(default)]
    source: Vec<Source>,
}

/// A [Source] with the directory of its package in the checkout `Cargo.lock` pins, or of its git checkout.
#[derive(Debug, Clone)]
pub struct Located {
    /// What `book_sources.toml` says
    pub source: Source,
    /// The package's directory, or the git checkout's root
    pub dir: PathBuf,
    /// The commit of a git source's checkout, and why it is not the branch's latest one when the fetch failed
    pub commit: Option<(String, Option<String>)>,
    /// Where its repository's files are on the web, when it comes by git
    pub repository: Option<Repository>,
}

/// A source's repository at the commit the book takes, for the tracker's links to files that are not pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    /// The repository's address, `.git` and a trailing `/` dropped: `https://github.com/owner/repo`
    pub url: String,
    /// The full hash of the commit
    pub commit: String,
    /// URL of the repository's files at the commit, a path to follow: `https://github.com/owner/repo/blob/<commit>`
    pub files: String,
    /// The repository's root on disk
    pub root: PathBuf,
}

impl Repository {
    /// The repository of git URL `url` (`.git` and a trailing `/` dropped) at `commit`, checked out at `root`.
    fn at(url: &str, commit: &str, root: PathBuf) -> Self {
        let url = url.trim_end_matches('/');
        let url = url.strip_suffix(".git").unwrap_or(url);
        Self {
            url: url.to_owned(),
            commit: commit.to_owned(),
            files: format!("{url}/blob/{commit}"),
            root,
        }
    }

    /// The repository of a package Cargo took by git: its URL and commit from the lock's `source`
    /// (`git+URL?query#commit`), its root the nearest directory above `dir` holding `.cargo-ok` (Cargo's checkout)
    /// or `.git` (a `[patch]` checkout). `None` for a package from a registry or the workspace's own tree.
    fn of_package(source: &str, dir: &Path) -> Option<Self> {
        let (url, commit) = source.strip_prefix("git+")?.split_once('#')?;
        let url = url.split_once('?').map_or(url, |(url, _)| url);
        let root = dir
            .ancestors()
            .find(|d| d.join(".cargo-ok").exists() || d.join(".git").exists())?;
        Some(Self::at(url, commit, root.to_path_buf()))
    }
}

/// The `source` of each package `root/Cargo.lock` lists, by name.
fn locked_sources(root: &Path) -> Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct Lock {
        #[serde(default)]
        package: Vec<LockedPackage>,
    }
    #[derive(Deserialize)]
    struct LockedPackage {
        name: String,
        source: Option<String>,
    }
    let path = root.join("Cargo.lock");
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let lock: Lock =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(lock
        .package
        .into_iter()
        .filter_map(|p| Some((p.name, p.source?)))
        .collect())
}

impl Located {
    /// The directory of its pages.
    pub fn pages_dir(&self) -> PathBuf {
        self.dir.join(&self.source.pages)
    }

    /// Its feature tracker's text, if it has one.
    pub fn tracker(&self) -> Result<Option<String>> {
        let Some(features) = &self.source.features else {
            return Ok(None);
        };
        let path = self.dir.join(features);
        fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))
            .map(Some)
    }
}

/// The sources `root/book_sources.toml` lists: packages located through `root`'s `Cargo.lock`, git sources in their
/// checkouts (see [checkouts_dir]), cloned when missing and fetched as `update` says.
pub fn locate(root: &Path, update: Update) -> Result<Vec<Located>> {
    let path = root.join(SOURCES_FILE);
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let file: SourcesFile =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    let mut package_dirs = None;
    let mut sources = None;
    file.source
        .into_iter()
        .map(|source| {
            ensure!(
                source.into.is_relative() && !source.into.as_os_str().is_empty(),
                "{SOURCES_FILE}: `into` of {} must be a directory under docs/",
                source.name()
            );
            match (&source.package, &source.git, &source.branch) {
                (Some(package), None, None) => {
                    if package_dirs.is_none() {
                        let mut cargo = CargoSources::default();
                        cargo.entry_dir = Some(root.to_path_buf());
                        package_dirs = Some(cargo.locked_package_dirs().with_context(|| {
                            format!(
                                "finding the packages of {}",
                                root.join("Cargo.lock").display()
                            )
                        })?);
                    }
                    let dirs = package_dirs.as_ref().context("package dirs set above")?;
                    let Some((_, _, dir)) = dirs.iter().find(|(name, _, _)| name == package) else {
                        bail!(
                            "{SOURCES_FILE}: {package} is not in Cargo.lock, or Cargo has not fetched it yet (cargo fetch)"
                        );
                    };
                    if sources.is_none() {
                        sources = Some(locked_sources(root)?);
                    }
                    let repository = sources
                        .iter()
                        .flatten()
                        .find(|(name, _)| name == package)
                        .and_then(|(_, locked)| Repository::of_package(locked, dir));
                    Ok(Located {
                        dir: dir.clone(),
                        source,
                        commit: None,
                        repository,
                    })
                }
                (None, Some(url), Some(branch)) => {
                    let dir = checkouts_dir()?.join(source.name());
                    let commit = checkout(url, branch, &dir, update)?;
                    let repository = Some(Repository::at(url, &commit.0, dir.clone()));
                    Ok(Located {
                        source,
                        dir,
                        commit: Some(commit),
                        repository,
                    })
                }
                _ => bail!(
                    "{SOURCES_FILE}: {} needs either `package`, or `git` with `branch`",
                    source.name()
                ),
            }
        })
        .collect()
}

/// Where the checkouts of git sources are kept: [CHECKOUTS_ENV], else `ww_book/` in the user's cache directory
/// (`$XDG_CACHE_HOME`, else `~/.cache`), shared by every checkout of this repository.
pub fn checkouts_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(CHECKOUTS_ENV) {
        return Ok(PathBuf::from(dir));
    }
    let cache = match std::env::var_os("XDG_CACHE_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => std::env::home_dir()
            .context("no home directory for the checkouts of git sources")?
            .join(".cache"),
    };
    Ok(cache.join("ww_book"))
}

/// Runs `git` with `args` in `dir`, returns its trimmed output.
fn git(dir: Option<&Path>, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    if let Some(dir) = dir {
        command.arg("-C").arg(dir);
    }
    let output = command
        .args(args)
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Clones `url` at `branch` into `dir`: into a directory of its own beside it first, then renamed, so an
/// interrupted clone never leaves a half-made checkout. The caller holds the checkout's [lock].
fn clone(url: &str, branch: &str, dir: &Path) -> Result<()> {
    let parent = dir
        .parent()
        .with_context(|| format!("{} has no parent directory", dir.display()))?;
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let staging = parent.join(format!(".{name}.clone"));
    if staging.exists() {
        fs::remove_dir_all(&staging).with_context(|| format!("removing {}", staging.display()))?;
    }
    let target = staging.to_string_lossy();
    git(
        None,
        &[
            "clone",
            "-q",
            "--single-branch",
            "--branch",
            branch,
            url,
            &target,
        ],
    )
    .with_context(|| format!("cloning {url} for the book"))?;
    fs::rename(&staging, dir)
        .with_context(|| format!("moving the clone of {url} to {}", dir.display()))
}

/// Locks the checkout at `dir` until the returned file is dropped: the checkouts are shared by every worktree on
/// the machine, and two git commands in one of them collide on its index. The lock file lies beside `dir`.
fn lock(dir: &Path) -> Result<fs::File> {
    let parent = dir
        .parent()
        .with_context(|| format!("{} has no parent directory", dir.display()))?;
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let path = parent.join(format!(".{name}.lock"));
    let file = fs::File::create(&path).with_context(|| format!("creating {}", path.display()))?;
    file.lock()
        .with_context(|| format!("locking {}", path.display()))?;
    Ok(file)
}

/// Brings the checkout of `url` at `dir` to `branch`: a clone when it is missing, else a fetch when `update` asks
/// for one, which leaves the checkout as it is when it fails. Returns the checkout's commit and, when a fetch failed,
/// why. Waits for another process working on the same checkout.
fn checkout(
    url: &str,
    branch: &str,
    dir: &Path,
    update: Update,
) -> Result<(String, Option<String>)> {
    let tracking = format!("refs/remotes/origin/{branch}");
    let _lock = lock(dir)?;
    if !dir.join(".git").exists() {
        clone(url, branch, dir)?;
        return Ok((git(Some(dir), &["rev-parse", "HEAD"])?, None));
    }
    let origin = git(Some(dir), &["remote", "get-url", "origin"])?;
    ensure!(
        origin == url,
        "{} is a checkout of {origin}, not {url}: remove it to take the new URL",
        dir.display()
    );
    let mut stale = None;
    if update == Update::Fetch {
        let refspec = format!("+refs/heads/{branch}:{tracking}");
        match git(Some(dir), &["fetch", "-q", "origin", &refspec]) {
            Ok(_) => {
                git(Some(dir), &["checkout", "-q", "--detach", &tracking])?;
            }
            Err(e) => stale = Some(format!("{e:#}")),
        }
    }
    Ok((git(Some(dir), &["rev-parse", "HEAD"])?, stale))
}

/// Directory beside a source's pages that holds the figures they show, copied along as [ASSETS_DIR]`/<file>`.
pub const ASSETS_DIR: &str = "assets";

/// File types of the figures [ASSETS_DIR] may hold.
const ASSET_EXTENSIONS: [&str; 2] = ["svg", "png"];

/// The pages (`*.md`) of a source's pages directory by file name, then its figures as [ASSETS_DIR]`/<file>`, each
/// sorted.
fn pages(located: &Located) -> Result<Vec<String>> {
    let dir = located.pages_dir();
    let mut names = files(&dir, |name| name.ends_with(".md"))?;
    let assets = dir.join(ASSETS_DIR);
    if assets.is_dir() {
        let figures = files(&assets, |name| {
            ASSET_EXTENSIONS
                .iter()
                .any(|ext| name.rsplit_once('.').is_some_and(|(_, e)| e == *ext))
        })?;
        names.extend(figures.into_iter().map(|f| format!("{ASSETS_DIR}/{f}")));
    }
    ensure!(
        names.len() <= PAGES_MAX,
        "{} has more than {PAGES_MAX} pages and figures",
        dir.display()
    );
    Ok(names)
}

/// The names of the files in `dir` that `keep` accepts, sorted.
fn files(dir: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<String>> {
    let mut names = vec![];
    for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry.with_context(|| format!("listing {}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if keep(&name) && entry.file_type()?.is_file() {
            names.push(name);
        }
        ensure!(
            names.len() <= PAGES_MAX,
            "{} has more than {PAGES_MAX} files",
            dir.display()
        );
    }
    names.sort();
    Ok(names)
}

/// Where [write_sources_file] writes, relative to the repository root: what the code link extension's `sources`
/// setting in `zensical.toml` names.
pub const CODE_SOURCES_FILE: &str = "target/vz/sources.toml";

/// Writes `root/`[CODE_SOURCES_FILE]: the repositories the book copied pages from, for the book kit's code links
/// (a link on a copied page resolves against its repository). Lists the sources that have a repository and pages
/// (the tracker's page counts), each page as a path under `docs/`; a package's source is `pinned`, as `Cargo.lock`
/// pins its commit, so the book's frame check holds its pages' waived fence counts.
pub fn write_sources_file(root: &Path, sources: &[Located]) -> Result<PathBuf> {
    let mut text = String::from(
        "# Written by ww-book assemble: the repositories the book copies pages from (vhrd_zensical sources file)\nformat = 1\n",
    );
    for located in sources {
        let Some(repository) = &located.repository else {
            continue;
        };
        let mut pages = if located.source.book.is_some() {
            vec![]
        } else {
            // the figures are no pages: the code links are on the pages only
            self::pages(located)?
                .into_iter()
                .filter(|name| name.ends_with(".md"))
                .collect()
        };
        if located.source.features.is_some() {
            pages.push(located.source.tracker_page().to_owned());
        }
        if pages.is_empty() {
            continue;
        }
        let into = located.source.into.to_string_lossy().replace('\\', "/");
        let root_dir = fs::canonicalize(&repository.root)
            .with_context(|| format!("resolving {}", repository.root.display()))?;
        text.push_str("\n[[source]]\n");
        text.push_str(&format!("name = {}\n", toml_string(located.source.name())));
        text.push_str(&format!(
            "root = {}\n",
            toml_string(&root_dir.to_string_lossy())
        ));
        text.push_str(&format!("repository = {}\n", toml_string(&repository.url)));
        text.push_str(&format!("commit = {}\n", toml_string(&repository.commit)));
        let pages: Vec<String> = pages
            .iter()
            .map(|page| toml_string(&format!("{into}/{page}")))
            .collect();
        text.push_str(&format!("pages = [{}]\n", pages.join(", ")));
        // a package's commit is the one Cargo.lock pins; a git source's is its branch's latest
        if located.source.git.is_none() {
            text.push_str("pinned = true\n");
        }
    }
    let path = root.join(CODE_SOURCES_FILE);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Name of the `.gitignore` each target directory gets.
const GITIGNORE: &str = ".gitignore";

/// First line of a `.gitignore` [assemble] wrote: one it finds without it is this repository's own.
const GITIGNORE_HEAD: &str =
    "# Written by ww-book assemble: pages copied from other repositories (book_sources.toml)";

/// Copies every source's pages into `root/docs/<into>/`, its tracker as `features.md` there, and writes the
/// directory's `.gitignore`. Refuses a page this repository has itself, so a page lives in one place. Returns the
/// files written, relative to `root`.
pub fn assemble(root: &Path, sources: &[Located]) -> Result<Vec<PathBuf>> {
    let mut written = vec![];
    // per target directory: what an earlier run copied there, what this one does
    let mut by_dir: Vec<(PathBuf, Vec<String>, Vec<String>)> = vec![];
    let snippets = root.join(SNIPPETS_DIR);
    if snippets.exists() {
        fs::remove_dir_all(&snippets)
            .with_context(|| format!("removing {}", snippets.display()))?;
    }
    for located in sources {
        let into = root.join("docs").join(&located.source.into);
        fs::create_dir_all(&into).with_context(|| format!("creating {}", into.display()))?;
        let previous = copied_before(&into)?;
        let mut names = if located.source.book.is_some() {
            vec![]
        } else {
            pages(located)?
        };
        if located.source.features.is_some() {
            let page = located.source.tracker_page();
            ensure!(
                page.ends_with(".md")
                    && !page.contains(['/', '\\'])
                    && !names.iter().any(|n| n == page),
                "{SOURCES_FILE}: `features_page` of {} must be a file name ending in .md that is none of its pages",
                located.source.name()
            );
            names.push(page.to_owned());
        }
        for name in &names {
            let target = into.join(name);
            ensure!(
                !target.exists() || previous.contains(name),
                "{} is in this repository and in {}'s pages: a page lives in one place",
                target.display(),
                located.source.name()
            );
            if name.starts_with(&format!("{ASSETS_DIR}/")) {
                let from = located.pages_dir().join(name);
                fs::create_dir_all(into.join(ASSETS_DIR))
                    .with_context(|| format!("creating {}", into.join(ASSETS_DIR).display()))?;
                fs::copy(&from, &target).with_context(|| {
                    format!("copying {} to {}", from.display(), target.display())
                })?;
                written.push(target.strip_prefix(root).unwrap_or(&target).to_path_buf());
                continue;
            }
            let text = if located.source.features.is_some() && name == located.source.tracker_page()
            {
                tracker_page(located)?
            } else {
                let from = located.pages_dir().join(name);
                let text = fs::read_to_string(&from)
                    .with_context(|| format!("reading {}", from.display()))?;
                with_snippets(root, located, &text, &mut written)
                    .with_context(|| format!("in {}", from.display()))?
            };
            fs::write(&target, text).with_context(|| format!("writing {}", target.display()))?;
            written.push(target.strip_prefix(root).unwrap_or(&target).to_path_buf());
        }
        match by_dir.iter_mut().find(|(dir, _, _)| *dir == into) {
            Some((_, _, all)) => all.extend(names),
            None => by_dir.push((into, previous, names)),
        }
    }
    for (dir, previous, names) in by_dir {
        // a page its repository no longer has goes from the book too
        for gone in previous
            .iter()
            .filter(|p| *p != GITIGNORE && !names.contains(p))
        {
            let path = dir.join(gone);
            if path.is_file() {
                fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
            }
        }
        let mut text = format!("{GITIGNORE_HEAD}\n/{GITIGNORE}\n");
        for name in names {
            text.push_str(&format!("/{name}\n"));
        }
        let path = dir.join(GITIGNORE);
        fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(written)
}

/// Directory, relative to the repository root, the files a source's pages include go to: under `target/`, so they
/// never enter this repository and never become pages of the book.
pub const SNIPPETS_DIR: &str = "target/ww_book/snippets";

/// Marker of a snippet include line (pymdownx.snippets): `--8<-- "path"`, the path relative to the source's
/// repository root, optionally followed by `:lines` or `:section`.
const SNIPPET_MARKER: &str = "--8<--";

/// Prefix of an include that names a file of the book's own repository: a copied page shows its types in an API, a
/// command or a script that only the book's repository holds (`--8<-- "@book/tests/x/src/lib.rs:section"`).
pub const BOOK_PREFIX: &str = "@book/";

/// `text` with each one-line snippet include taken from the source: the included file is copied from the source's
/// repository root (the parent of its pages directory) to [SNIPPETS_DIR]`/<name>/`, and the line points there.
/// A path with the [BOOK_PREFIX] names a file of the book's repository `root`: the prefix goes, and nothing is
/// copied. The block form and escaped (`;--8<--`) lines are left as they are.
fn with_snippets(
    root: &Path,
    located: &Located,
    text: &str,
    written: &mut Vec<PathBuf>,
) -> Result<String> {
    let pages_dir = located.pages_dir();
    let source_root = pages_dir
        .parent()
        .context("a pages directory has a parent")?;
    let into = Path::new(SNIPPETS_DIR).join(located.source.name());
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let Some((indent, path, rest)) = snippet_include(line) else {
            out.push_str(line);
            continue;
        };
        let (path, own) = match path.strip_prefix(BOOK_PREFIX) {
            Some(own) => (own, true),
            None => (path, false),
        };
        let file = path.split(':').next().unwrap_or(path);
        let relative = Path::new(file);
        ensure!(
            relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
            "snippet `{path}` must be a path inside its repository"
        );
        if own {
            ensure!(
                root.join(relative).is_file(),
                "snippet `{BOOK_PREFIX}{path}`: the book's repository has no file `{file}`"
            );
            out.push_str(&format!("{indent}{SNIPPET_MARKER} \"{path}\"{rest}"));
            continue;
        }
        let from = source_root.join(relative);
        let to = into.join(relative);
        let target = root.join(&to);
        if !target.exists() {
            fs::create_dir_all(target.parent().context("a snippet path has a parent")?)?;
            fs::copy(&from, &target).with_context(|| {
                format!("copying snippet {} to {}", from.display(), target.display())
            })?;
            written.push(to.clone());
        }
        let suffix = &path[file.len()..];
        out.push_str(&format!(
            "{indent}{SNIPPET_MARKER} \"{}{suffix}\"{rest}",
            to.display()
        ));
    }
    Ok(out)
}

/// A one-line snippet include: its indent, the quoted path and what follows the closing quote.
fn snippet_include(line: &str) -> Option<(&str, &str, &str)> {
    let start = line.len() - line.trim_start().len();
    let after = line[start..].strip_prefix(SNIPPET_MARKER)?.trim_start();
    let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let path_and_rest = &after[1..];
    let end = path_and_rest.find(quote)?;
    let path = &path_and_rest[..end];
    (!path.is_empty()).then_some((&line[..start], path, &path_and_rest[end + 1..]))
}

/// The names a `.gitignore` of an earlier [assemble] lists in `dir`; none when there is no such file.
fn copied_before(dir: &Path) -> Result<Vec<String>> {
    let path = dir.join(GITIGNORE);
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(vec![]);
    };
    ensure!(
        text.starts_with(GITIGNORE_HEAD),
        "{} is this repository's own, not one ww-book wrote",
        path.display()
    );
    Ok(text
        .lines()
        .filter_map(|line| line.strip_prefix('/'))
        .map(str::to_owned)
        .collect())
}

/// A source's feature tracker as a page of the book. Its links into its own pages directory (`](docs/ww_si.md)` in a
/// tracker next to `docs/`) point beside it, where the book has those pages; its links to other files of its
/// repository (`](ww_tape_example/README.md)`) point to them in the repository on the web.
fn tracker_page(located: &Located) -> Result<String> {
    let tracker = located
        .tracker()?
        .context("tracker_page is only called for a source with a tracker")?;
    let prefix = pages_from_tracker(&located.source);
    let tracker = match (&located.repository, &located.source.features) {
        (Some(repository), Some(features)) => {
            let tracker_dir = located.dir.join(features);
            let tracker_dir = tracker_dir.parent().unwrap_or(&located.dir);
            links_into_repository(&tracker, prefix.as_deref(), tracker_dir, repository)
        }
        _ => tracker,
    };
    let tracker = match (prefix, &located.source.book) {
        (Some(prefix), Some(book)) => links_into_book(&tracker, &prefix, book),
        (Some(prefix), None) => tracker.replace(&format!("]({prefix}/"), "]("),
        (None, _) => tracker,
    };
    Ok(format!(
        "---\nicon: lucide/list-checks\nlevel: advanced\n---\n\n{tracker}"
    ))
}

/// `tracker` with each link to a page under `prefix` (`[x](docs/wire.md#bits)`) pointing to that page in `book`, as
/// the book's site serves it: `wire.md#bits` at `<book>/wire/#bits`, `index.md` at `<book>/`.
fn links_into_book(tracker: &str, prefix: &str, book: &str) -> String {
    let marker = format!("]({prefix}/");
    let book = book.trim_end_matches('/');
    let mut out = String::with_capacity(tracker.len());
    let mut rest = tracker;
    while let Some(at) = rest.find(&marker) {
        let after = &rest[at + marker.len()..];
        let Some(end) = after.find(')') else {
            break;
        };
        let (page, anchor) = after[..end]
            .split_once('#')
            .map_or((&after[..end], None), |(page, anchor)| (page, Some(anchor)));
        let page = page.strip_suffix(".md").unwrap_or(page);
        let dir = match page.strip_suffix("index") {
            Some(parent) if parent.is_empty() || parent.ends_with('/') => parent.to_owned(),
            _ => format!("{page}/"),
        };
        out.push_str(&rest[..at]);
        out.push_str(&format!("]({book}/{dir}"));
        if let Some(anchor) = anchor {
            out.push_str(&format!("#{anchor}"));
        }
        out.push(')');
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `tracker` with each relative link (`[x](ww_tape_example/README.md#run)`) that is not to a page under `prefix`
/// pointing to that file in `repository`; `tracker_dir` is the tracker's directory on disk. A link that leaves the
/// repository's root stays as it is.
fn links_into_repository(
    tracker: &str,
    prefix: Option<&str>,
    tracker_dir: &Path,
    repository: &Repository,
) -> String {
    let root = lexical(&repository.root);
    let tracker_dir = lexical(tracker_dir);
    let mut out = String::with_capacity(tracker.len());
    let mut rest = tracker;
    while let Some(at) = rest.find("](") {
        let after = &rest[at + 2..];
        let Some(end) = after.find(')') else {
            break;
        };
        let target = &after[..end];
        let (path, anchor) = target
            .split_once('#')
            .map_or((target, None), |(path, anchor)| (path, Some(anchor)));
        let is_page = prefix.is_some_and(|prefix| path.starts_with(&format!("{prefix}/")));
        let is_relative = !path.is_empty()
            && !path.contains("://")
            && !path.starts_with('/')
            && !path.starts_with("mailto:")
            && !path.contains(char::is_whitespace);
        let file = lexical(&tracker_dir.join(path));
        out.push_str(&rest[..at + 2]);
        match file.strip_prefix(&root) {
            Ok(file) if is_relative && !is_page => {
                out.push_str(&format!("{}/{}", repository.files, file.to_string_lossy()));
                if let Some(anchor) = anchor {
                    out.push_str(&format!("#{anchor}"));
                }
            }
            _ => out.push_str(target),
        }
        out.push(')');
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `path` with its `.` and `..` components resolved without the file system.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The pages directory as the tracker's links write it, relative to the tracker's directory (`docs`), when it is
/// below that directory.
fn pages_from_tracker(source: &Source) -> Option<String> {
    let tracker_dir = source.features.as_ref()?.parent()?;
    let rest = source.pages.strip_prefix(tracker_dir).ok()?;
    let prefix = rest.to_str()?.trim_end_matches('/');
    (!prefix.is_empty()).then(|| prefix.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where `page` (a path under `docs/`, as the book links it) is: in `root/docs/`, or in a source's pages. `None`
    /// when neither has it.
    fn find_page(root: &Path, sources: &[Located], page: &Path) -> Option<PathBuf> {
        let own = root.join("docs").join(page);
        if own.is_file() {
            return Some(own);
        }
        sources.iter().find_map(|located| {
            if located.source.book.is_some() {
                return None;
            }
            let rest = page.strip_prefix(&located.source.into).ok()?;
            let path = located.pages_dir().join(rest);
            path.is_file().then_some(path)
        })
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ww_book_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn located(dir: &Path) -> Located {
        Located {
            source: Source {
                package: Some("fmt".to_owned()),
                git: None,
                branch: None,
                name: None,
                pages: "../docs".into(),
                into: "serdes".into(),
                features: Some("../FEATURES.md".into()),
                features_page: None,
                book: None,
            },
            dir: dir.join("fmt"),
            commit: None,
            repository: None,
        }
    }

    #[test]
    fn copies_pages_and_tracker_and_ignores_them() {
        let dir = scratch("copies");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::write(dir.join("other/docs/wire.md"), "# Wire\n").unwrap();
        fs::write(dir.join("other/docs/notes.txt"), "not a page").unwrap();
        fs::write(dir.join("other/FEATURES.md"), "# fmt features\n").unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs/serdes")).unwrap();
        fs::write(root.join("docs/serdes/own.md"), "# Own\n").unwrap();
        let sources = [located(&dir.join("other"))];

        let written = assemble(&root, &sources).unwrap();
        assert_eq!(
            written,
            [
                PathBuf::from("docs/serdes/wire.md"),
                PathBuf::from("docs/serdes/features.md")
            ]
        );
        assert_eq!(
            fs::read_to_string(root.join("docs/serdes/wire.md")).unwrap(),
            "# Wire\n"
        );
        assert!(
            fs::read_to_string(root.join("docs/serdes/features.md"))
                .unwrap()
                .ends_with("level: advanced\n---\n\n# fmt features\n")
        );
        let ignore = fs::read_to_string(root.join("docs/serdes/.gitignore")).unwrap();
        assert!(
            ignore.ends_with("/.gitignore\n/wire.md\n/features.md\n"),
            "{ignore}"
        );
        // a second run replaces its own copies, and drops a page the source no longer has
        fs::remove_file(dir.join("other/docs/wire.md")).unwrap();
        assemble(&root, &sources).unwrap();
        assert!(!root.join("docs/serdes/wire.md").exists());
        assert_eq!(
            find_page(&root, &sources, Path::new("serdes/own.md")),
            Some(root.join("docs/serdes/own.md"))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn figures_beside_the_pages_come_along() {
        let dir = scratch("figures");
        fs::create_dir_all(dir.join("other/docs/assets")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::write(dir.join("other/docs/wire.md"), "![bits](assets/bits.svg)\n").unwrap();
        fs::write(dir.join("other/docs/assets/bits.svg"), "<svg/>").unwrap();
        fs::write(dir.join("other/docs/assets/bits.drawio"), "<mxfile/>").unwrap();
        fs::write(dir.join("other/FEATURES.md"), "# fmt features\n").unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs/serdes")).unwrap();
        let sources = [located(&dir.join("other"))];

        let written = assemble(&root, &sources).unwrap();
        assert!(written.contains(&PathBuf::from("docs/serdes/assets/bits.svg")));
        assert_eq!(
            fs::read_to_string(root.join("docs/serdes/assets/bits.svg")).unwrap(),
            "<svg/>"
        );
        assert!(!root.join("docs/serdes/assets/bits.drawio").exists());
        let ignore = fs::read_to_string(root.join("docs/serdes/.gitignore")).unwrap();
        assert!(ignore.contains("/assets/bits.svg\n"), "{ignore}");
        // a figure the source no longer has goes too
        fs::remove_file(dir.join("other/docs/assets/bits.svg")).unwrap();
        assemble(&root, &sources).unwrap();
        assert!(!root.join("docs/serdes/assets/bits.svg").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn snippets_a_page_includes_come_along() {
        let dir = scratch("snippets");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::create_dir_all(dir.join("other/tests/t")).unwrap();
        fs::write(dir.join("other/tests/t/run.md"), "transcript\n").unwrap();
        fs::write(
            dir.join("other/docs/wire.md"),
            "# Wire\n  --8<-- \"tests/t/run.md:2:3\"\n;--8<-- \"x.md\"\n",
        )
        .unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs")).unwrap();
        let mut source = located(&dir.join("other"));
        source.source.features = None;
        let written = assemble(&root, std::slice::from_ref(&source)).unwrap();
        let page = fs::read_to_string(root.join("docs/serdes/wire.md")).unwrap();
        let copied = root.join(SNIPPETS_DIR).join("fmt/tests/t/run.md");
        let copied_text = fs::read_to_string(&copied).unwrap();
        // a path leaving the source's repository is refused
        fs::write(dir.join("other/docs/wire.md"), "--8<-- \"../out.md\"\n").unwrap();
        let outside = assemble(&root, &[source]);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            page,
            format!(
                "# Wire\n  --8<-- \"{SNIPPETS_DIR}/fmt/tests/t/run.md:2:3\"\n;--8<-- \"x.md\"\n"
            )
        );
        assert_eq!(copied_text, "transcript\n");
        assert_eq!(
            written,
            [
                Path::new(SNIPPETS_DIR).join("fmt/tests/t/run.md"),
                PathBuf::from("docs/serdes/wire.md")
            ]
        );
        assert!(format!("{:#}", outside.unwrap_err()).contains("inside its repository"),);
    }

    #[test]
    fn a_page_includes_a_file_of_the_books_repository() {
        let dir = scratch("book_snippets");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::create_dir_all(root.join("tests/t")).unwrap();
        fs::write(root.join("tests/t/api.rs"), "trait T {}\n").unwrap();
        fs::write(
            dir.join("other/docs/wire.md"),
            "  --8<-- \"@book/tests/t/api.rs:api\"\n",
        )
        .unwrap();
        let mut source = located(&dir.join("other"));
        source.source.features = None;
        let written = assemble(&root, std::slice::from_ref(&source)).unwrap();
        let page = fs::read_to_string(root.join("docs/serdes/wire.md")).unwrap();
        fs::write(
            dir.join("other/docs/wire.md"),
            "--8<-- \"@book/tests/t/gone.rs\"\n",
        )
        .unwrap();
        let missing = assemble(&root, &[source]);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(page, "  --8<-- \"tests/t/api.rs:api\"\n");
        assert_eq!(written, [PathBuf::from("docs/serdes/wire.md")]);
        assert!(format!("{:#}", missing.unwrap_err()).contains("has no file `tests/t/gone.rs`"));
    }

    #[test]
    fn tracker_links_into_its_pages_point_beside_it() {
        let dir = scratch("tracker_links");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::write(dir.join("other/docs/wire.md"), "# Wire\n").unwrap();
        fs::write(
            dir.join("other/FEATURES.md"),
            "[wire](docs/wire.md#bits), [site](https://x.org/docs/a)\n",
        )
        .unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs")).unwrap();
        assemble(&root, &[located(&dir.join("other"))]).unwrap();
        let page = fs::read_to_string(root.join("docs/serdes/features.md")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            page.ends_with("[wire](wire.md#bits), [site](https://x.org/docs/a)\n"),
            "{page}"
        );
    }

    #[test]
    fn a_source_with_a_book_of_its_own_brings_only_its_tracker() {
        let dir = scratch("own_book");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::write(dir.join("other/docs/wire.md"), "# Wire\n").unwrap();
        fs::write(
            dir.join("other/FEATURES.md"),
            "[wire](docs/wire.md#bits), [home](docs/index.md), [it](docs/wire.md)\n",
        )
        .unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs")).unwrap();
        let mut source = located(&dir.join("other"));
        source.source.book = Some("https://fmt.example/book/".to_owned());
        let sources = [source];
        let written = assemble(&root, &sources).unwrap();
        let page = fs::read_to_string(root.join("docs/serdes/features.md")).unwrap();
        let found = find_page(&root, &sources, Path::new("serdes/wire.md"));
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(written, [PathBuf::from("docs/serdes/features.md")]);
        assert!(
            page.ends_with(
                "[wire](https://fmt.example/book/wire/#bits), [home](https://fmt.example/book/), \
                 [it](https://fmt.example/book/wire/)\n"
            ),
            "{page}"
        );
        assert_eq!(found, None);
    }

    #[test]
    fn tracker_links_to_other_files_point_into_the_repository() {
        let dir = scratch("repository_links");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::write(dir.join("other/.cargo-ok"), "").unwrap();
        fs::write(dir.join("other/docs/wire.md"), "# Wire\n").unwrap();
        fs::write(
            dir.join("other/FEATURES.md"),
            "[wire](docs/wire.md), [ex](example/README.md#run), [out](../x.md), [site](https://x.org/a)\n",
        )
        .unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs")).unwrap();
        let mut source = located(&dir.join("other"));
        source.repository = Repository::of_package(
            "git+https://github.com/o/fmt?branch=main#abc123",
            &source.dir,
        );
        assemble(&root, &[source]).unwrap();
        let page = fs::read_to_string(root.join("docs/serdes/features.md")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            page.ends_with(
                "[wire](wire.md), [ex](https://github.com/o/fmt/blob/abc123/example/README.md#run), \
                 [out](../x.md), [site](https://x.org/a)\n"
            ),
            "{page}"
        );
    }

    #[test]
    fn a_source_is_shown_by_its_name_or_package() {
        let mut source = located(Path::new("/nowhere")).source;
        assert_eq!(source.name(), "fmt");
        source.name = Some("fmt_repo".to_owned());
        assert_eq!(source.name(), "fmt_repo");
        source.name = None;
        source.package = None;
        source.git = Some("https://github.com/vhrdtech/ww_stdlib.git".to_owned());
        assert_eq!(source.name(), "ww_stdlib");
    }

    /// A git source is cloned at its branch, kept as it is without an update, fetched with one, and kept at its
    /// commit when the fetch fails (offline).
    #[test]
    fn a_git_source_follows_its_branch() {
        let dir = scratch("git_source");
        let upstream = dir.join("upstream");
        fs::create_dir_all(upstream.join("docs")).unwrap();
        fs::write(upstream.join("docs/page.md"), "# One\n").unwrap();
        let commit_all = |message: &str| {
            git(Some(&upstream), &["add", "-A"]).unwrap();
            git(
                Some(&upstream),
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    message,
                ],
            )
            .unwrap();
            git(Some(&upstream), &["rev-parse", "HEAD"]).unwrap()
        };
        git(Some(&upstream), &["init", "-q", "-b", "main"]).unwrap();
        let first = commit_all("one");
        let url = upstream.to_string_lossy().into_owned();
        let checkout_dir = dir.join("checkouts/upstream");

        let cloned = checkout(&url, "main", &checkout_dir, Update::Keep).unwrap();
        assert_eq!(cloned, (first.clone(), None));
        fs::write(upstream.join("docs/page.md"), "# Two\n").unwrap();
        let second = commit_all("two");
        let kept = checkout(&url, "main", &checkout_dir, Update::Keep).unwrap();
        assert_eq!(kept, (first.clone(), None));
        let fetched = checkout(&url, "main", &checkout_dir, Update::Fetch).unwrap();
        assert_eq!(fetched, (second.clone(), None));
        assert_eq!(
            fs::read_to_string(checkout_dir.join("docs/page.md")).unwrap(),
            "# Two\n"
        );

        fs::remove_dir_all(&upstream).unwrap();
        let offline = checkout(&url, "main", &checkout_dir, Update::Fetch).unwrap();
        assert_eq!(offline.0, second);
        assert!(offline.1.is_some(), "{offline:?}");
        let other = checkout(
            "https://example.org/other",
            "main",
            &checkout_dir,
            Update::Keep,
        );
        fs::remove_dir_all(&dir).unwrap();
        assert!(format!("{:#}", other.unwrap_err()).contains("remove it"));
    }

    #[test]
    fn checkouts_at_the_same_time_wait_for_each_other() {
        let dir = scratch("shared_checkout");
        let upstream = dir.join("upstream");
        fs::create_dir_all(&upstream).unwrap();
        fs::write(upstream.join("page.md"), "# One\n").unwrap();
        git(Some(&upstream), &["init", "-q", "-b", "main"]).unwrap();
        git(Some(&upstream), &["add", "-A"]).unwrap();
        git(
            Some(&upstream),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "one",
            ],
        )
        .unwrap();
        let commit = git(Some(&upstream), &["rev-parse", "HEAD"]).unwrap();
        let url = upstream.to_string_lossy().into_owned();
        let checkout_dir = dir.join("checkouts/upstream");

        let results: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        (0..4)
                            .map(|_| checkout(&url, "main", &checkout_dir, Update::Fetch))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            threads
                .into_iter()
                .flat_map(|thread| thread.join().unwrap())
                .collect()
        });
        fs::remove_dir_all(&dir).unwrap();
        for result in results {
            assert_eq!(result.unwrap(), (commit.clone(), None));
        }
    }

    #[test]
    fn a_page_lives_in_one_place() {
        let dir = scratch("one_place");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::write(dir.join("other/docs/wire.md"), "# Wire\n").unwrap();
        fs::write(dir.join("other/FEATURES.md"), "# fmt features\n").unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs/serdes")).unwrap();
        fs::write(root.join("docs/serdes/wire.md"), "# Ours\n").unwrap();
        let err = assemble(&root, &[located(&dir.join("other"))]).unwrap_err();
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            err.to_string().contains("a page lives in one place"),
            "{err}"
        );
    }

    #[test]
    fn finds_a_page_in_a_source_before_it_is_copied() {
        let dir = scratch("find");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::write(dir.join("other/docs/wire.md"), "# Wire\n").unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs")).unwrap();
        let sources = [located(&dir.join("other"))];
        let found = find_page(&root, &sources, Path::new("serdes/wire.md"));
        let missing = find_page(&root, &sources, Path::new("serdes/none.md"));
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Some(dir.join("other/fmt/../docs/wire.md")));
        assert_eq!(missing, None);
    }

    #[test]
    fn sources_file_lists_repositories_with_their_pages() {
        let dir = scratch("code_sources");
        fs::create_dir_all(dir.join("other/docs")).unwrap();
        fs::create_dir_all(dir.join("other/fmt")).unwrap();
        fs::write(dir.join("other/.cargo-ok"), "").unwrap();
        fs::write(dir.join("other/docs/wire.md"), "# Wire\n").unwrap();
        fs::write(dir.join("other/FEATURES.md"), "tracker\n").unwrap();
        let root = dir.join("book");
        fs::create_dir_all(root.join("docs")).unwrap();
        let mut source = located(&dir.join("other"));
        let commit = "0123456789abcdef0123456789abcdef01234567";
        source.repository = Repository::of_package(
            &format!("git+https://github.com/o/fmt.git?branch=main#{commit}"),
            &source.dir,
        );
        let mut own = located(&dir.join("other"));
        own.repository = None;
        own.source.name = Some("own".to_owned());
        let path = write_sources_file(&root, &[source, own]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let checkout = fs::canonicalize(dir.join("other")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(path.ends_with(CODE_SOURCES_FILE));
        assert_eq!(
            text.lines()
                .filter(|l| !l.starts_with('#'))
                .collect::<Vec<_>>(),
            [
                "format = 1",
                "",
                "[[source]]",
                "name = \"fmt\"",
                &format!("root = \"{}\"", checkout.display()),
                "repository = \"https://github.com/o/fmt\"",
                &format!("commit = \"{commit}\""),
                "pages = [\"serdes/wire.md\", \"serdes/features.md\"]",
                "pinned = true",
            ]
        );
    }
}
