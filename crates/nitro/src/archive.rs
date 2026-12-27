//! The files: a DS ROM's file system, and a sound archive's records.

use crate::bank::{self, Bank, Wave};
use crate::seq::{self, Sequence};
use std::fmt;

/// Data that isn't what it should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub &'static str);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Error {}

pub(crate) type Result<T> = std::result::Result<T, Error>;

const SHORT: Error = Error("the data ends too soon");

pub(crate) fn bytes(d: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len).and_then(|end| d.get(at..end)).ok_or(SHORT)
}

pub(crate) fn u8(d: &[u8], at: usize) -> Result<u8> {
    d.get(at).copied().ok_or(SHORT)
}

pub(crate) fn u16(d: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(bytes(d, at, 2)?.try_into().expect("two bytes")))
}

pub(crate) fn u32(d: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(bytes(d, at, 4)?.try_into().expect("four bytes")) as usize)
}

pub(crate) fn magic(d: &[u8], what: &[u8; 4], error: &'static str) -> Result<()> {
    if d.get(..4) == Some(what) { Ok(()) } else { Err(Error(error)) }
}

/// The file at `path` (`data/sound.sdat`) of a DS ROM.
pub fn ds_file<'a>(rom: &'a [u8], path: &str) -> Result<&'a [u8]> {
    let (names, table) = (u32(rom, 0x40)?, u32(rom, 0x48)?);
    let mut dir = 0usize;
    let mut parts = path.split('/').peekable();
    'parts: while let Some(part) = parts.next() {
        let entry = names + dir * 8;
        let (mut at, mut file) = (names + u32(rom, entry)?, u16(rom, entry + 4)? as usize);
        loop {
            let head = u8(rom, at)?;
            let (len, is_dir) = ((head & 0x7F) as usize, head & 0x80 != 0);
            if len == 0 {
                return Err(Error("the ROM has no such file"));
            }
            let name = bytes(rom, at + 1, len)?;
            at += 1 + len;
            if name == part.as_bytes() && is_dir == parts.peek().is_some() {
                if is_dir {
                    dir = u16(rom, at)? as usize & 0xFFF;
                    continue 'parts;
                }
                let (start, end) = (u32(rom, table + 8 * file)?, u32(rom, table + 8 * file + 4)?);
                return bytes(rom, start, end.checked_sub(start).ok_or(SHORT)?);
            }
            if is_dir {
                at += 2;
            } else {
                file += 1;
            }
        }
    }
    Err(Error("the ROM has no such file"))
}

/// A sequence's record: the bank it plays on and its volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeqInfo {
    file: u16,
    pub bank: u16,
    pub volume: u8,
}

/// A sound archive.
#[derive(Clone, Copy)]
pub struct Archive<'a> {
    data: &'a [u8],
    info: usize,
    files: usize,
}

/// The kinds of record the archive's info block lists.
const SEQUENCES: usize = 0;
const BANKS: usize = 2;
const WAVE_ARCHIVES: usize = 3;

impl<'a> Archive<'a> {
    pub fn new(data: &'a [u8]) -> Result<Archive<'a>> {
        magic(data, b"SDAT", "not a DS sound archive")?;
        Ok(Archive { data, info: u32(data, 0x18)?, files: u32(data, 0x20)? })
    }

    fn records(&self, kind: usize) -> Result<usize> {
        Ok(self.info + u32(self.data, self.info + 8 + 4 * kind)?)
    }

    fn record(&self, kind: usize, index: u16) -> Result<usize> {
        let list = self.records(kind)?;
        if index as usize >= u32(self.data, list)? {
            return Err(Error("the archive has no such record"));
        }
        match u32(self.data, list + 4 + 4 * index as usize)? {
            0 => Err(Error("the archive has no such record")),
            at => Ok(self.info + at),
        }
    }

    fn file(&self, id: u16) -> Result<&'a [u8]> {
        let at = self.files + 12 + 16 * id as usize;
        bytes(self.data, u32(self.data, at)?, u32(self.data, at + 4)?)
    }

    /// How many sequences it lists.
    pub fn sequences(&self) -> Result<u16> {
        Ok(u32(self.data, self.records(SEQUENCES)?)? as u16)
    }

    pub fn seq_info(&self, index: u16) -> Result<SeqInfo> {
        let at = self.record(SEQUENCES, index)?;
        Ok(SeqInfo { file: u16(self.data, at)?, bank: u16(self.data, at + 4)?, volume: u8(self.data, at + 6)? })
    }

    pub fn sequence(&self, index: u16) -> Result<Sequence> {
        let info = self.seq_info(index)?;
        seq::read(self.file(info.file)?, info.volume)
    }

    /// Bank `index` with every wave its instruments play.
    pub fn bank(&self, index: u16) -> Result<Bank> {
        let at = self.record(BANKS, index)?;
        let mut waves: Vec<Vec<Wave>> = Vec::new();
        for slot in 0..4 {
            waves.push(match u16(self.data, at + 4 + 2 * slot)? {
                0xFFFF => Vec::new(),
                w => bank::waves(self.file(u16(self.data, self.record(WAVE_ARCHIVES, w)?)?)?)?,
            });
        }
        bank::read(self.file(u16(self.data, at)?)?, waves)
    }
}
