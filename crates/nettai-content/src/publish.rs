//! `nettai-content publish <game>` (docs/design/content-deployment.md §4): publish a game's content for this
//! engine's line as a release of the game's repository (`nettaisen/<game>`), whose Pages workflow then builds the
//! game's site from its releases.
//!
//! Run in the engine checkout of the line, it does six things in order:
//!
//! 1. It refuses unless the game's submodule and its support packs' are clean, at the commits the engine's HEAD pins,
//!    and on their repositories' main branches (fetched first), and the game's lock (`depends.lock`) names the
//!    support packs' commits.
//! 2. It type-checks those packs (`nettai-content-check --pack ...`, run with cargo: that crate's Luau can't be
//!    linked beside this one's).
//! 3. It refuses a version (the game's manifest's) that isn't past the line's newest release's, and builds the bundle
//!    from the submodules' folders (the support packs at the locked commits).
//! 4. It unpacks the bundle and loads its game, for the hash of its code and of what it is numbered by (the content
//!    alone: no asset is read).
//! 5. It says what changed since the line's newest release where the version calls the two compatible (the same major
//!    and minor numbers). It refuses nothing for that: whether a change breaks play is the developer's to say.
//! 6. It creates the release: tag `<line>-<version>` on the game pack's commit, with the bundle (`<id>.tar.gz`)
//!    and its index entry (`bundle.json`, a [`Published`]).
//!
//! It shows the `gh release create` it runs; `--dry-run` does all but run it, and leaves the release's files in
//! `target/publish/<game>/<tag>/`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use nettai_battle::ContentHash;
use nettai_content::bundle::{self, BundleId, Manifest, Published};
use nettai_content::report::Level;
use nettai_content_api::{ContentVersion, PackKind, packs};

/// The content crate's manifest relative to the workspace root, whose version sets the content bundle line.
const CONTENT_MANIFEST: &str = "crates/nettai-content/Cargo.toml";

/// Whom the content repositories belong to.
const OWNER: &str = "nettaisen";

/// The branch a published commit must be on.
const MAIN: &str = "origin/main";

/// The release's index entry's name among its files.
const ENTRY: &str = "bundle.json";

pub const USAGE: &str = "  nettai-content publish <game> [--dry-run]
                                                   publish the game's content for this engine's line: a
                                                   release of nettaisen/<game> with its bundle, from the
                                                   submodules (run in the engine checkout)";

struct Options {
    game: String,
    dry_run: bool,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let usage = || format!("usage:\n{USAGE}");
    let mut o = Options { game: String::new(), dry_run: false };
    for arg in args {
        match arg.as_str() {
            "--dry-run" => o.dry_run = true,
            a if a.starts_with("--") => return Err(format!("unknown option {a}\n{}", usage())),
            _ if !o.game.is_empty() => return Err(format!("one game at a time\n{}", usage())),
            _ => o.game = arg,
        }
    }
    if o.game.is_empty() {
        return Err(usage());
    }
    Ok(o)
}

/// Publish (see the module's documentation).
pub fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
    let o = parse(args)?;
    let root = engine_root()?;
    let line = line_of(nettai_content::VERSION);
    let checkout = std::fs::read_to_string(root.join(CONTENT_MANIFEST)).map_err(|e| format!("{}: {e}", root.join(CONTENT_MANIFEST).display()))?;
    let checkout = line_of(&package_version(&checkout)?);
    if checkout != line {
        return Err(format!("this program is nettai-content {line}'s, and {} is {checkout}'s: run the checkout's own", root.display()));
    }
    let content = root.join("content");
    let all: BTreeMap<String, packs::PackManifest> = packs::packs(&content)?.into_iter().map(|p| (p.id.clone(), p)).collect();
    let version = match all.get(&o.game) {
        None => return Err(format!("{} has no pack {}", content.display(), o.game)),
        Some(p) if p.kind == PackKind::Support => return Err(format!("{} is a support pack: it's published with the games that depend on it", o.game)),
        Some(p) => p.version.ok_or_else(|| format!("{}'s manifest states no version", o.game))?,
    };
    let members: Vec<String> = packs::with_depends(&all, &o.game)?.iter().map(|p| p.id.clone()).collect();
    let repo = format!("{OWNER}/{}", o.game);

    say(&format!("1. the packs' repositories ({})", members.join(", ")));
    let mut heads = BTreeMap::new();
    for id in &members {
        let commit = pack_commit(&root, id)?;
        eprintln!("   {id} at {commit}");
        heads.insert(id.clone(), commit);
    }
    // The support packs go in at the commits the game's lock names, which must be the submodules'.
    let supports = packs::locked(&all, &o.game)?;
    let lock = packs::read_lock(&content, &o.game)?;
    let problems = packs::lock_problems(&o.game, &supports, &lock, &heads);
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    let mut commits: BTreeMap<String, String> = supports.iter().map(|id| (id.clone(), lock[id].clone())).collect();
    commits.insert(o.game.clone(), heads[&o.game].clone());
    eprintln!("   {} locks {}", o.game, supports.iter().map(|id| format!("{id} at {}", lock[id])).collect::<Vec<_>>().join(", "));

    say("2. the type check");
    type_check(&root, &members)?;

    say(&format!("3. the bundle (the releases of {repo})"));
    let tags = release_tags(&repo)?;
    let newest = newest_version(&line, &tags);
    if let Some(why) = refusal(&o.game, newest, version) {
        return Err(why);
    }
    let newest = newest.map(|v| published_of(&repo, &tag(&line, v))).transpose()?;
    let manifest = Manifest { game: o.game.clone(), line: line.clone(), version, packs: commits.clone() };
    let folders: Vec<(&str, PathBuf)> = members.iter().map(|id| (id.as_str(), content.join(id))).collect();
    let folders: Vec<(&str, &Path)> = folders.iter().map(|(id, dir)| (*id, dir.as_path())).collect();
    let built = bundle::build(manifest, &folders)?;
    let gz = bundle::gzip(&built.tar);
    eprintln!("   {version}: {} ({} bytes)", built.id, gz.len());

    say("4. the content's hashes");
    let work = root.join("target").join("publish").join(&o.game);
    if work.exists() {
        std::fs::remove_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    }
    let unpacked = work.join(built.id.to_string());
    let hashes = hashes(&gz, built.id, &unpacked, &o.game);
    let _ = std::fs::remove_dir_all(&unpacked);
    let (hash, numbering) = hashes?;
    let published = Published { id: built.id, version, content_hash: hash, numbering: Some(numbering.to_string()), packs: commits, date: today(), size: gz.len() as u64, url: None };
    eprintln!("   code {hash}, numbering {numbering}");

    say("5. the line's newest");
    match &newest {
        Some(n) => {
            eprintln!("   {}: {}, from {}", n.version, n.id, commits_of(&n.packs));
            if let Some(notice) = notice(n, &published) {
                eprintln!("   {notice}");
            }
        }
        None => eprintln!("   none: the line's first"),
    }

    let tag = tag(&line, version);
    let title = title(&o.game, &line, version);
    let release = work.join(&tag);
    std::fs::create_dir_all(&release).map_err(|e| format!("{}: {e}", release.display()))?;
    let file = |name: &str, data: &[u8]| -> Result<PathBuf, String> {
        let path = release.join(name);
        std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    };
    let gz_file = file(&format!("{}.tar.gz", built.id), &gz)?;
    let entry = file(ENTRY, entry_json(&published).as_bytes())?;
    let notes = file("notes.md", notes(&o.game, &line, &published).as_bytes())?;
    let target = &published.packs[&o.game];
    let args: Vec<&OsStr> = [
        OsStr::new("release"),
        OsStr::new("create"),
        OsStr::new(&tag),
        OsStr::new("--repo"),
        OsStr::new(&repo),
        OsStr::new("--target"),
        OsStr::new(target),
        OsStr::new("--title"),
        OsStr::new(&title),
        OsStr::new("--notes-file"),
        notes.as_os_str(),
        gz_file.as_os_str(),
        entry.as_os_str(),
    ]
    .into();
    let command = std::iter::once(OsStr::new("gh")).chain(args.iter().copied()).map(quoted).collect::<Vec<_>>().join(" ");
    eprint!("{}", entry_json(&published));
    if o.dry_run {
        say(&format!("6. (dry run) the release {title}, by\n{command}"));
        return Ok(());
    }

    say(&format!("6. the release {title}, by\n{command}"));
    let url = run_tool("gh", None, &args)?;
    eprintln!("   {url}");
    eprintln!("   the game's Pages workflow puts it on its site, and lists it with its address in the site's index.json");
    Ok(())
}

/// `arg` as a POSIX shell reads it back: bare when it is only safe characters, else single-quoted.
fn quoted(arg: &OsStr) -> String {
    let s = arg.to_string_lossy();
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@+,".contains(c)) {
        s.into_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

pub const LOCK_USAGE: &str = "  nettai-content lock [game ...]                   rewrite the games' depends.lock (default: every
                                                   game's) to their support packs' submodules' commits,
                                                   once the games are checked against them";

/// `nettai-content lock [game ...]`: rewrite each game's lock (`depends.lock`, content-deployment.md §3) to the
/// commits its support packs' submodules are at, for after the games are checked against a new support pack. It
/// only writes the files: each is committed in its game's repository.
pub fn lock(args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut games: Vec<String> = Vec::new();
    for arg in args {
        if arg.starts_with("--") {
            return Err(format!("unknown option {arg}\nusage:\n{LOCK_USAGE}"));
        }
        games.push(arg);
    }
    let root = engine_root()?;
    let content = root.join("content");
    let all: BTreeMap<String, packs::PackManifest> = packs::packs(&content)?.into_iter().map(|p| (p.id.clone(), p)).collect();
    if games.is_empty() {
        games = all.values().filter(|p| p.kind == PackKind::Game).map(|p| p.id.clone()).collect();
    }
    for game in &games {
        match all.get(game) {
            Some(p) if p.kind == PackKind::Game => {}
            Some(_) => return Err(format!("{game} is a support pack: only games are locked")),
            None => return Err(format!("{} has no pack {game}", content.display())),
        }
        let mut lock = BTreeMap::new();
        for pack in packs::locked(&all, game)? {
            let commit = git(&content.join(&pack), &["rev-parse", "HEAD"])?;
            lock.insert(pack, commit);
        }
        let path = content.join(game).join(packs::LOCK);
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        let text = packs::lock_text(&lock);
        std::fs::write(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
        let what = lock.iter().map(|(p, c)| format!("{p} at {c}")).collect::<Vec<_>>().join(", ");
        eprintln!("{game}/{}: {}{what}", packs::LOCK, if before == text { "unchanged, " } else { "" });
    }
    Ok(())
}

fn say(what: &str) {
    eprintln!("{what}");
}

/// The engine checkout the program runs in: the working directory's repository, which holds the workspace.
fn engine_root() -> Result<PathBuf, String> {
    let root = PathBuf::from(run_tool("git", None, &[OsStr::new("rev-parse"), OsStr::new("--show-toplevel")])?);
    let workspace = std::fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    if !workspace.contains("[workspace]") || !root.join("content").is_dir() {
        return Err(format!("{} is no engine checkout: run publish in one (not in a content submodule)", root.display()));
    }
    Ok(root)
}

/// A crate's version (`[package] version`) in its manifest's text.
fn package_version(manifest: &str) -> Result<String, String> {
    let doc: toml::Table = toml::from_str(manifest).map_err(|e| format!("Cargo.toml: {e}"))?;
    doc.get("package")
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .ok_or_else(|| "Cargo.toml states no [package] version".to_string())
}

/// A version's line: its major and minor version (`0.11` for `0.11.2`).
fn line_of(version: &str) -> String {
    version.split('.').take(2).collect::<Vec<_>>().join(".")
}

/// Run `program` (in `dir`, if given) with `args`: its output, trimmed, or what went wrong.
fn run_tool(program: &str, dir: Option<&Path>, args: &[&OsStr]) -> Result<String, String> {
    let mut cmd = Command::new(program);
    if let Some(dir) = dir {
        cmd.arg("-C").arg(dir);
    }
    let shown = || {
        let mut s = program.to_string();
        if let Some(dir) = dir {
            s += &format!(" -C {}", dir.display());
        }
        args.iter().for_each(|a| s += &format!(" {}", a.to_string_lossy()));
        s
    };
    let out = cmd.args(args).output().map_err(|e| format!("{}: {e}", shown()))?;
    if !out.status.success() {
        return Err(format!("{}: {}", shown(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    run_tool("git", Some(dir), &args.iter().map(OsStr::new).collect::<Vec<_>>())
}

/// Pack `id`'s commit, once its submodule is clean, at what the engine's HEAD pins, and on its repository's main.
fn pack_commit(root: &Path, id: &str) -> Result<String, String> {
    let path = format!("content/{id}");
    let dir = root.join(&path);
    git(&dir, &["fetch", "--quiet", "origin"])?;
    let status = git(&dir, &["status", "--porcelain", "--ignored", "--untracked-files=all"])?;
    let dirty = unclean(&status);
    if !dirty.is_empty() {
        let shown: Vec<&str> = dirty.iter().take(10).copied().collect();
        return Err(format!(
            "{path} isn't clean: a bundle holds what its commit holds, nothing else\n  {}{}",
            shown.join("\n  "),
            if dirty.len() > shown.len() { format!("\n  and {} more", dirty.len() - shown.len()) } else { String::new() }
        ));
    }
    let head = git(&dir, &["rev-parse", "HEAD"])?;
    let pinned = git(root, &["rev-parse", &format!("HEAD:{path}")])?;
    if head != pinned {
        return Err(format!("{path} is at {head}, and the engine's HEAD pins {pinned}: commit the submodule's move first"));
    }
    let on_main = Command::new("git")
        .arg("-C")
        .arg(&dir)
        .args(["merge-base", "--is-ancestor", "HEAD", MAIN])
        .status()
        .map_err(|e| format!("git: {e}"))?;
    if !on_main.success() {
        return Err(format!("{path}'s commit {head} isn't on its repository's main ({MAIN}): push it there first"));
    }
    Ok(head)
}

/// The lines of `git status --porcelain --ignored` that stop a publish: all but litter a bundle leaves out anyway
/// (`.DS_Store`).
fn unclean(status: &str) -> Vec<&str> {
    status
        .lines()
        .filter(|l| !l.is_empty())
        .filter(|l| l.get(3..).and_then(|p| p.trim_end_matches('/').rsplit('/').next()) != Some(".DS_Store"))
        .collect()
}

/// Type-check packs `members` of the checkout's content: `nettai-content-check`, run with cargo, as this program
/// was built (its profile).
fn type_check(root: &Path, members: &[String]) -> Result<(), String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(root).args(["run", "--quiet", "-p", "nettai-content-check"]);
    if !cfg!(debug_assertions) {
        cmd.arg("--release");
    }
    cmd.arg("--").arg(root.join("content"));
    for id in members {
        cmd.args(["--pack", id]);
    }
    let status = cmd.status().map_err(|e| format!("cargo run -p nettai-content-check: {e}"))?;
    if !status.success() {
        return Err("the content doesn't type-check (above)".to_string());
    }
    Ok(())
}

fn gh(args: &[&str]) -> Result<String, String> {
    run_tool("gh", None, &args.iter().map(OsStr::new).collect::<Vec<_>>())
}

/// The tags of `repo`'s published releases (drafts aside).
fn release_tags(repo: &str) -> Result<Vec<String>, String> {
    let tags = gh(&["api", "--paginate", &format!("repos/{repo}/releases"), "--jq", ".[] | select(.draft | not) | .tag_name"])?;
    Ok(tags.lines().filter(|l| !l.is_empty()).map(String::from).collect())
}

/// Version `version`'s release's tag in line `line` (`0.31-1.0.0`).
fn tag(line: &str, version: ContentVersion) -> String {
    format!("{line}-{version}")
}

/// The newest version line `line` has released, given the releases' tags (every line's).
fn newest_version(line: &str, tags: &[String]) -> Option<ContentVersion> {
    tags.iter().filter_map(|t| t.strip_prefix(line)?.strip_prefix('-')?.parse().ok()).max()
}

/// The index entry of release `tag_name` of `repo` (its `bundle.json`).
fn published_of(repo: &str, tag_name: &str) -> Result<Published, String> {
    let text = gh(&["release", "download", tag_name, "--repo", repo, "--pattern", ENTRY, "--output", "-"])?;
    serde_json::from_str(&text).map_err(|e| format!("{repo}'s release {tag_name}'s {ENTRY}: {e}"))
}

/// Why version `version` of `game` can't be released where the line's newest is `newest`: it is out already, or older.
fn refusal(game: &str, newest: Option<ContentVersion>, version: ContentVersion) -> Option<String> {
    let newest = newest.filter(|n| version <= *n)?;
    Some(format!(
        "{game} {newest} is the line's newest, and content/{game}/{} says {version}: raise it (the patch number for a change that \
         keeps netplay and replays, the minor or major number for one that breaks them)",
        packs::MANIFEST
    ))
}

/// What the developer should know of publishing `new` after `newest`, where its version calls the two compatible: that
/// what the content is numbered by changed, which breaks netplay and replays between them, or that its code did, which
/// may.
fn notice(newest: &Published, new: &Published) -> Option<String> {
    if new.version.series() != newest.version.series() {
        return None;
    }
    let (from, to) = (newest.version, new.version);
    if newest.numbering != new.numbering {
        return Some(format!(
            "WARNING: definitions, assets or state fields were added, removed or renamed since {from}, and {to} calls itself \
             compatible with it. They are numbered otherwise now, so matches between the two can desync and replays of one may \
             not play on the other: this should be a new minor version."
        ));
    }
    (newest.content_hash != new.content_hash)
        .then(|| format!("NOTE: the code changed since {from}, and {to} calls itself compatible with it. If any match could play differently, make it a new minor version."))
}

/// The hashes of gzipped bundle `gz` (id `id`), unpacked into `dest` as an app's store unpacks it, with game `game`
/// loaded from it (the content alone: no asset is read): its content's (`Content::hash`) and what it is numbered by
/// (`Content::numbering`).
fn hashes(gz: &[u8], id: BundleId, dest: &Path, game: &str) -> Result<(ContentHash, ContentHash), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    bundle::unpack(gz, id, dest)?;
    match nettai_content::load::load_battle(dest, game) {
        Ok((c, loaded)) => {
            for i in loaded.issues.iter().filter(|i| i.level != Level::Note) {
                eprintln!("   {i}");
            }
            Ok((c.hash(), c.numbering()))
        }
        Err(r) => Err(format!("the bundle doesn't load:\n{r}")),
    }
}

/// Packs' commits, as `exe6 at 3163f547, exelib at a73907b5`.
fn commits_of(packs: &BTreeMap<String, String>) -> String {
    packs.iter().map(|(id, c)| format!("{id} at {}", &c[..c.len().min(8)])).collect::<Vec<_>>().join(", ")
}

/// A release's `bundle.json`: its index entry, pretty, in the entry's field order.
fn entry_json(p: &Published) -> String {
    serde_json::to_string_pretty(p).expect("an entry is JSON") + "\n"
}

/// A release's title (`exe6 1.0.0 for 0.31`).
fn title(game: &str, line: &str, version: ContentVersion) -> String {
    format!("{game} {version} for {line}")
}

/// A release's notes: what it is, and what names it.
fn notes(game: &str, line: &str, p: &Published) -> String {
    let packs: Vec<String> = p.packs.iter().map(|(id, commit)| format!("{id} at `{commit}`")).collect();
    format!(
        "{game}'s content {}, for content line {line}. It plays online with, and plays the replays of, {game} {}.x.\n\n\
         - Bundle: `{}` ({} bytes)\n\
         - Packs: {}\n",
        p.version,
        p.version.series(),
        p.id,
        p.size,
        packs.join(", ")
    )
}

/// Today's date in UTC (YYYY-MM-DD).
fn today() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, m, d) = civil((secs / 86_400) as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The date `days` days after 1970-01-01 (proleptic Gregorian; Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(version: &str, id: u8, hash: u64, numbering: &str) -> Published {
        Published {
            id: BundleId([id; 32]),
            version: version.parse().unwrap(),
            content_hash: ContentHash(hash),
            numbering: Some(numbering.into()),
            packs: [("exe6".to_string(), "aaaa".to_string()), ("exelib".to_string(), "bbbb".to_string())].into(),
            date: "2026-10-26".into(),
            size: 1234,
            url: None,
        }
    }

    fn tags(t: &[&str]) -> Vec<String> {
        t.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn the_line_is_the_content_crates_major_and_minor() {
        assert_eq!(line_of("0.11.2"), "0.11");
        assert_eq!(line_of("1.0.0-beta.1"), "1.0");
        assert_eq!(package_version("[package]\nversion = \"0.12.3\"\n").unwrap(), "0.12.3");
        assert!(package_version("[workspace.package]\nversion = \"0.1.0\"\n").is_err());
        let line = line_of(nettai_content::VERSION);
        assert_eq!(line.split('.').count(), 2, "{line}");
    }

    #[test]
    fn a_version_must_be_past_the_lines_newest() {
        let v = |s: &str| s.parse::<ContentVersion>().unwrap();
        assert_eq!(newest_version("0.31", &[]), None);
        // Other lines' releases, the revisions before versions, and tags that are no release don't count.
        let t = tags(&["0.30-r2", "0.31-r4", "0.31-1.0.9", "0.31-1.0.10", "0.32-3.0.0", "0.310-4.0.0", "v0.31", "0.31-1.1"]);
        assert_eq!(newest_version("0.31", &t), Some(v("1.0.10")));
        assert_eq!(refusal("exe6", None, v("1.0.0")), None, "a line's first");
        assert_eq!(refusal("exe6", Some(v("1.0.10")), v("1.0.11")), None);
        for old in ["1.0.10", "1.0.9"] {
            let why = refusal("exe6", Some(v("1.0.10")), v(old)).unwrap();
            assert!(why.contains("exe6 1.0.10 is the line's newest") && why.contains("content/exe6/manifest.toml") && why.contains(old), "{why}");
        }
    }

    #[test]
    fn a_change_called_compatible_is_said_and_not_refused() {
        let newest = entry("1.0.0", 1, 0xA, "n");
        assert_eq!(notice(&newest, &entry("1.0.1", 2, 0xA, "n")), None, "only presentation changed");
        assert!(notice(&newest, &entry("1.0.1", 2, 0xB, "n")).unwrap().starts_with("NOTE: the code changed since 1.0.0"));
        assert!(notice(&newest, &entry("1.0.1", 2, 0xB, "m")).unwrap().starts_with("WARNING: definitions"));
        assert_eq!(notice(&newest, &entry("1.1.0", 2, 0xB, "m")), None, "the version says it breaks");
    }

    #[test]
    fn an_entry_is_written_in_its_field_order_and_reads_back() {
        let e = entry("1.0.0", 0xab, 0x0123_4567_89ab_cdef, "n");
        let json = entry_json(&e);
        let keys: Vec<usize> = ["\"id\"", "\"version\"", "\"content_hash\"", "\"numbering\"", "\"packs\"", "\"exe6\"", "\"exelib\"", "\"date\"", "\"size\""]
            .iter()
            .map(|k| json.find(k).unwrap_or_else(|| panic!("{k} in {json}")))
            .collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]), "{json}");
        assert!(json.contains("\"content_hash\": \"0123456789abcdef\"") && json.ends_with("}\n"), "{json}");
        assert_eq!(entry_json(&e), json, "the same entry, the same text");
        assert_eq!(serde_json::from_str::<Published>(&json).unwrap(), e);
    }

    #[test]
    fn a_release_is_named_and_noted() {
        let e = entry("1.2.3", 0xab, 0xA, "n");
        assert_eq!(tag("0.31", e.version), "0.31-1.2.3");
        assert_eq!(title("exe6", "0.31", e.version), "exe6 1.2.3 for 0.31");
        let n = notes("exe6", "0.31", &e);
        assert!(n.starts_with("exe6's content 1.2.3, for content line 0.31. It plays online with, and plays the replays of, exe6 1.2.x.\n\n"), "{n}");
        assert!(n.contains(&format!("`{}`", e.id)) && n.contains("exe6 at `aaaa`, exelib at `bbbb`"), "{n}");
    }

    #[test]
    fn a_command_is_shown_as_a_shell_reads_it() {
        assert_eq!(quoted(OsStr::new("0.31-1.0.0")), "0.31-1.0.0");
        assert_eq!(quoted(OsStr::new("/x/target/publish/exe6/0.31-1.0.0/bundle.json")), "/x/target/publish/exe6/0.31-1.0.0/bundle.json");
        assert_eq!(quoted(OsStr::new("exe6 1.0.0 for 0.31")), "'exe6 1.0.0 for 0.31'");
        assert_eq!(quoted(OsStr::new("it's")), r"'it'\''s'");
        assert_eq!(quoted(OsStr::new("")), "''");
    }

    #[test]
    fn only_litter_is_clean() {
        assert!(unclean("").is_empty());
        assert!(unclean("?? .DS_Store\n!! chips/.DS_Store\n").is_empty());
        assert_eq!(unclean(" M init.luau\n?? .DS_Store\n?? chips/new.luau\n!! build/\n"), [" M init.luau", "?? chips/new.luau", "!! build/"]);
    }

    #[test]
    fn dates_are_utcs() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(civil(20_752), (2026, 10, 26));
        assert_eq!(civil(-1), (1969, 12, 31));
        assert_eq!(today().len(), 10);
    }

    #[test]
    fn options() {
        let o = parse(tags(&["exe6", "--dry-run"]).into_iter()).unwrap();
        assert_eq!((o.game.as_str(), o.dry_run), ("exe6", true));
        assert!(parse(tags(&["exe6", "exe5"]).into_iter()).is_err());
        assert!(parse(tags(&["--dry-run"]).into_iter()).is_err());
        assert!(parse(tags(&["exe6", "--packs"]).into_iter()).is_err());
    }

    /// A bundle plays what the checkout's content plays: its content hash is the one a build run from the
    /// repository computes for the same game. (Each game's content loaded twice: a few seconds.)
    #[test]
    #[ignore]
    fn a_bundle_plays_what_the_checkout_plays() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let content = root.join("content");
        let all: BTreeMap<String, packs::PackManifest> = packs::packs(&content).unwrap().into_iter().map(|p| (p.id.clone(), p)).collect();
        for game in ["exe4", "exe5", "exe6"] {
            let members: Vec<String> = packs::with_depends(&all, game).unwrap().iter().map(|p| p.id.clone()).collect();
            let manifest = Manifest {
                game: game.into(),
                line: "0.31".into(),
                version: all[game].version.unwrap(),
                packs: members.iter().map(|id| (id.clone(), "0".repeat(40))).collect(),
            };
            let folders: Vec<(&str, PathBuf)> = members.iter().map(|id| (id.as_str(), content.join(id))).collect();
            let folders: Vec<(&str, &Path)> = folders.iter().map(|(id, dir)| (*id, dir.as_path())).collect();
            let built = bundle::build(manifest, &folders).unwrap();
            let dest = std::env::temp_dir().join(format!("nettai-plays-{game}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dest);
            let hash = hashes(&bundle::gzip(&built.tar), built.id, &dest, game);
            let _ = std::fs::remove_dir_all(&dest);
            let (checkout, _) = nettai_content::load::load_battle(&content, game).unwrap_or_else(|r| panic!("{game}: {r}"));
            assert_eq!(hash.unwrap(), (checkout.hash(), checkout.numbering()), "{game}");
        }
    }

    /// Each game's published site: its index reads, and each bundle of the line downloads, has its id, unpacks and
    /// loads to the content hash the index gives. Games with nothing published for the line yet are passed over, but
    /// one must have it. (Needs the network.)
    #[test]
    #[ignore]
    fn the_sites_serve_what_was_published() {
        let line = line_of(nettai_content::VERSION);
        let fetch = |url: &str| -> Vec<u8> {
            let out = Command::new("curl").args(["-fsSL", url]).output().unwrap();
            assert!(out.status.success(), "{url}: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        let mut checked = 0;
        let catalog: bundle::Catalog = serde_json::from_slice(&fetch(&bundle::catalog_url())).unwrap();
        for (game, index) in &catalog.games {
            let game = game.as_str();
            let index: bundle::Index = serde_json::from_slice(&fetch(index)).unwrap();
            assert_eq!(index.game, game);
            let Some(published) = index.lines.get(&line) else {
                eprintln!("{game}: nothing for {line} yet");
                continue;
            };
            assert!(published.windows(2).all(|w| w[0].version < w[1].version), "{game}: in version order, none twice");
            for p in published {
                let gz = fetch(p.url().unwrap());
                assert_eq!(gz.len() as u64, p.size, "{game} {}", p.version);
                let dest = std::env::temp_dir().join(format!("nettai-site-{game}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dest);
                let hash = hashes(&gz, p.id, &dest, game);
                let _ = std::fs::remove_dir_all(&dest);
                assert_eq!(hash.unwrap().0, p.content_hash, "{game} {}", p.version);
                eprintln!("{game} {}: {}, content hash {}", p.version, p.id, p.content_hash);
                checked += 1;
            }
        }
        assert!(checked > 0, "no game has published for {line}");
    }
}
