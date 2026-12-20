//! A recorded battle's file: a golden trace, lines of JSON, which is kept
//! compressed (`NAME.jsonl.zst`, zstd: about a sixtieth of the size) or as
//! it is (`NAME.jsonl`).
//!
//! A recording is named `NAME.jsonl` everywhere, however it is kept: what
//! lists recordings gives that name ([`list`]), what is beside one is named
//! from it (`NAME.snd`, `NAME.cov`), and only [`open`], [`read`],
//! [`exists`] and [`on_disk`] look for the file. Where both are there, the
//! one that isn't compressed is the recording.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Result};
use std::path::{Path, PathBuf};

/// What a compressed recording's file name ends with, after the recording's.
pub const COMPRESSED: &str = ".zst";

/// The recording's name: `path` without the [`COMPRESSED`] ending.
pub fn name(path: &Path) -> PathBuf {
    match path.file_name().and_then(OsStr::to_str).and_then(|n| n.strip_suffix(COMPRESSED)) {
        Some(n) if n.ends_with(".jsonl") => path.with_file_name(n),
        _ => path.to_path_buf(),
    }
}

/// The file the recording `path` is kept in: itself, else its compressed
/// one. None there: `path`, so that opening it says which is missing.
pub fn on_disk(path: &Path) -> PathBuf {
    if !path.exists() {
        let mut z = path.as_os_str().to_os_string();
        z.push(COMPRESSED);
        let z = PathBuf::from(z);
        if z.exists() {
            return z;
        }
    }
    path.to_path_buf()
}

/// Whether there is a recording `path`, compressed or not.
pub fn exists(path: &Path) -> bool {
    on_disk(path).is_file()
}

/// The size of the file the recording is kept in (0: there is none), to
/// order recordings by how long they are, about.
pub fn size_on_disk(path: &Path) -> u64 {
    std::fs::metadata(on_disk(path)).map_or(0, |m| m.len())
}

/// The recording's lines, to be read (`path`: its name, or its file's).
pub fn open(path: impl AsRef<Path>) -> Result<Box<dyn BufRead + Send>> {
    let file = on_disk(path.as_ref());
    let f = std::fs::File::open(&file)?;
    Ok(if file.as_os_str().to_string_lossy().ends_with(COMPRESSED) {
        Box::new(BufReader::with_capacity(1 << 17, zstd::stream::read::Decoder::new(f)?))
    } else {
        Box::new(BufReader::new(f))
    })
}

/// The recording's bytes, not compressed: what a stamp of it is of.
pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The recordings in `dir` (and, `deep`, in the directories under it), by
/// name, sorted: each once, however it is kept. A lab's index
/// (`index.jsonl`) is none. No directory: no recordings.
pub fn list(dir: &Path, deep: bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, deep: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for p in entries.flatten().map(|e| e.path()) {
            if p.is_dir() {
                if deep {
                    walk(&p, deep, out);
                }
                continue;
            }
            let p = name(&p);
            if p.extension().is_some_and(|x| x == "jsonl") && p.file_name().is_some_and(|n| n != "index.jsonl") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, deep, &mut out);
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "{\"setup\":{}}\n{\"frame\":1}\n{\"frame\":2}\n";

    /// A directory of this test's own, with a recording kept each way, one
    /// kept both ways, an index, and files that aren't recordings.
    fn dir(test: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nettai-recording-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("chips")).unwrap();
        let z = |t: &str| zstd::encode_all(t.as_bytes(), 3).unwrap();
        std::fs::write(d.join("plain.jsonl"), TEXT).unwrap();
        std::fs::write(d.join("chips/0x001.a.jsonl.zst"), z(TEXT)).unwrap();
        std::fs::write(d.join("both.jsonl"), TEXT).unwrap();
        std::fs::write(d.join("both.jsonl.zst"), z("the old one\n")).unwrap();
        for other in ["index.jsonl", "plain.snd", "chips/0x001.a.cov", "failed.jsonl.failed", "half.jsonl.tmp", "replay.zst"] {
            std::fs::write(d.join(other), "").unwrap();
        }
        d
    }

    #[test]
    fn reads_alike_however_it_is_kept() {
        let d = dir("reads");
        for n in ["plain.jsonl", "chips/0x001.a.jsonl", "chips/0x001.a.jsonl.zst", "both.jsonl"] {
            assert_eq!(read(d.join(n)).unwrap(), TEXT.as_bytes(), "{n}");
            assert_eq!(open(d.join(n)).unwrap().lines().count(), 3, "{n}");
            assert!(exists(&d.join(n)), "{n}");
        }
        assert!(!exists(&d.join("none.jsonl")));
        assert_eq!(open(d.join("none.jsonl")).err().unwrap().kind(), std::io::ErrorKind::NotFound);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn lists_each_once_by_name() {
        let d = dir("lists");
        let names = |deep| list(&d, deep).iter().map(|p| p.strip_prefix(&d).unwrap().to_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(true), ["both.jsonl", "chips/0x001.a.jsonl", "plain.jsonl"]);
        assert_eq!(names(false), ["both.jsonl", "plain.jsonl"]);
        assert!(list(&d.join("none"), true).is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }

    /// A compressed recording cut short is an error, not a shorter battle.
    #[test]
    fn a_cut_file_is_an_error() {
        let d = dir("cut");
        let long = TEXT.repeat(5000);
        let z = zstd::encode_all(long.as_bytes(), 3).unwrap();
        std::fs::write(d.join("cut.jsonl.zst"), &z[..z.len() / 2]).unwrap();
        assert!(read(d.join("cut.jsonl")).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }
}
