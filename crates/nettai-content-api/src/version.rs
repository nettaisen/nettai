//! A game's content's version, which its manifest states
//! (docs/design/content-deployment.md §3): whoever changes the content says
//! whether the change breaks it. Two players play together, and a replay
//! plays, on content of one [`ContentSeries`] (the major and minor numbers);
//! a patch version is one its developer calls compatible with the others of
//! its series.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A content's version: `major.minor.patch`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

/// What of a content's version must be the same to play together: its major
/// and minor numbers (`1.2` of `1.2.3`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentSeries {
    pub major: u16,
    pub minor: u16,
}

impl ContentVersion {
    pub const fn new(major: u16, minor: u16, patch: u16) -> ContentVersion {
        ContentVersion { major, minor, patch }
    }

    pub const fn series(self) -> ContentSeries {
        ContentSeries { major: self.major, minor: self.minor }
    }
}

impl fmt::Display for ContentVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl fmt::Display for ContentSeries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl FromStr for ContentVersion {
    type Err = String;

    /// Three numbers, written as they are shown (no sign, no leading zero,
    /// nothing after the patch).
    fn from_str(s: &str) -> Result<ContentVersion, String> {
        let bad = || format!("a content version is major.minor.patch (1.0.0), not {s:?}");
        let mut parts = s.split('.').map(|n| n.parse::<u16>().map_err(|_| bad()));
        let mut next = || parts.next().ok_or_else(bad)?;
        let version = ContentVersion::new(next()?, next()?, next()?);
        if version.to_string() != s {
            return Err(bad());
        }
        Ok(version)
    }
}

impl Serialize for ContentVersion {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ContentVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<ContentVersion, D::Error> {
        String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_reads_as_it_is_shown() {
        let v: ContentVersion = "1.2.13".parse().unwrap();
        assert_eq!((v, v.to_string(), v.series().to_string()), (ContentVersion::new(1, 2, 13), "1.2.13".into(), "1.2".into()));
        for bad in ["", "1", "1.2", "1.2.3.4", "1.2.x", "01.2.3", "+1.2.3", "1.2.3-rc.1", "1.2.70000"] {
            assert!(bad.parse::<ContentVersion>().is_err(), "{bad}");
        }
    }

    #[test]
    fn versions_are_in_the_order_of_their_numbers() {
        let v = |s: &str| s.parse::<ContentVersion>().unwrap();
        assert!(v("1.9.0") < v("1.10.0") && v("1.10.2") < v("1.10.10") && v("1.99.99") < v("2.0.0"));
        assert_eq!(v("1.2.0").series(), v("1.2.9").series());
        assert_ne!(v("1.2.0").series(), v("1.3.0").series());
    }
}
