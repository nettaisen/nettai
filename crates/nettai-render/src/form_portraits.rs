//! The faces of the forms in the form list's window (EXE6's Crosses) at a high resolution, beside a game's graphics: the
//! Legacy Collection's, where its install is what the game was loaded from (`nettai_extract::gallery`). A form it has none
//! for keeps the game's own.

use crate::chip_pictures::Picture;
use crate::pictures::Image;
use std::sync::{Arc, OnceLock};

/// How a face is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Under the cursor.
    Chosen,
    /// Under the cursor, its form used already.
    Used,
    /// Off the cursor.
    Other,
}

/// A form's face in each look ([`Look`]'s order).
pub type Portrait = [Image; 3];

/// Reads a version's forms' faces, in the order the version lists them; none: it has none.
type Read = dyn Fn(&str) -> Option<Result<Vec<Portrait>, String>> + Send + Sync;

/// A game's forms' faces. A version's are read the first time one is asked for.
pub struct FormPortraits {
    read: Box<Read>,
    versions: Vec<(String, OnceLock<Vec<[Picture; 3]>>)>,
}

impl std::fmt::Debug for FormPortraits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FormPortraits")
    }
}

impl FormPortraits {
    /// The faces of the forms of `versions`.
    pub fn new(versions: impl IntoIterator<Item = String>, read: impl Fn(&str) -> Option<Result<Vec<Portrait>, String>> + Send + Sync + 'static) -> FormPortraits {
        FormPortraits { read: Box::new(read), versions: versions.into_iter().map(|v| (v, OnceLock::new())).collect() }
    }

    fn of(&self, version: &str) -> &[[Picture; 3]] {
        let Some((_, portraits)) = self.versions.iter().find(|(v, _)| v == version) else { return &[] };
        portraits.get_or_init(|| {
            let portraits = (self.read)(version).transpose().unwrap_or_else(|why| {
                log::warn!("the forms' faces of {version}: {why}");
                None
            });
            let mut n = 0;
            let mut picture = |image: Image| {
                n += 1;
                Picture { key: format!("form portrait {version} {n}").into(), image: Arc::new(image) }
            };
            portraits.unwrap_or_default().into_iter().map(|portrait| portrait.map(&mut picture)).collect()
        })
    }

    /// The face of form `number` of the version's.
    pub fn get(&self, version: &str, number: usize, look: Look) -> Option<Picture> {
        self.of(version).get(number).map(|portrait| portrait[look as usize].clone())
    }

    /// Read them all on a thread of their own, before they are shown.
    pub fn want(self: &Arc<Self>) {
        let portraits = self.clone();
        if let Err(why) = nettai_threads::spawn("form portraits", move || portraits.versions.iter().for_each(|(v, _)| _ = portraits.of(v))) {
            log::warn!("reading the forms' faces: {why}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A face is its version's, by its number and its look; a version with none, and one that can't be read, have none.
    #[test]
    fn a_face_is_found_by_its_look() {
        let image = |n: u8| Image { width: 1, height: 1, rgba: vec![n, 0, 0, 0xFF] };
        let portraits = FormPortraits::new(["one", "broken"].map(String::from), move |version| match version {
            "one" => Some(Ok((0..2).map(|k| [0, 1, 2].map(|look| image(10 * k + look))).collect())),
            _ => Some(Err("it is broken".into())),
        });
        let red = |version: &str, number, look| portraits.get(version, number, look).map(|p| p.image.rgba[0]);
        assert_eq!([Look::Chosen, Look::Used, Look::Other].map(|look| red("one", 1, look)), [Some(10), Some(11), Some(12)]);
        assert_eq!((red("one", 2, Look::Other), red("broken", 0, Look::Other), red("other", 0, Look::Other)), (None, None, None));
        assert_eq!(portraits.get("one", 0, Look::Used), portraits.get("one", 0, Look::Used), "the same allocation");
    }
}
