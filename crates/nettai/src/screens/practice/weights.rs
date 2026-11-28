//! Downloadable weights for the Hybrid NN practice dummy (`github.com/nettaisen/nettai-ai`).
//!
//! Asked for when Fights is first picked ([`Weights::wanted`]), cached in `<data>/ai/<line>/nettai-ai.safetensors`,
//! SHA-256 verified against the published `index.json` (found via `catalog.json`), or overridden locally via
//! `NETTAI_AI_WEIGHTS=<file>` for testing. While arriving, Practice mode waits (the dummy stands still).

use nettai_threads::off_thread;
use nettai_training::hybrid::ai::HybridArriving;
use nettai_training::hybrid::net::HybridNet;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

const MAX_BYTES: u64 = 64 << 20;
const MAX_INDEX: u64 = 1 << 20;
pub(crate) const OVERRIDE: &str = "NETTAI_AI_WEIGHTS";

#[derive(Default)]
pub(crate) struct Weights(Option<(HybridArriving, Option<slint::JoinHandle<()>>)>);

impl Weights {
    pub(crate) fn wanted(&mut self) -> HybridArriving {
        self.0.get_or_insert_with(fetch).0.clone()
    }
}

impl Drop for Weights {
    fn drop(&mut self) {
        if let Some(bringing) = self.0.as_mut().and_then(|(_, bringing)| bringing.take()).filter(|b| !b.is_finished()) {
            bringing.abort();
        }
    }
}

fn line_of(version: &str) -> String {
    version.split('.').take(2).collect::<Vec<_>>().join(".")
}

fn line() -> String {
    line_of(env!("CARGO_PKG_VERSION"))
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
struct Entry {
    url: String,
    sha256: String,
}

fn entry(body: &[u8], line: &str) -> Result<Entry, String> {
    let mut index: HashMap<String, Entry> = serde_json::from_slice(body).map_err(|e| format!("the AI's index: {e}"))?;
    index.remove(line).ok_or_else(|| format!("the AI's index has no weights for nettai {line} yet"))
}

fn index_address(body: &[u8]) -> Result<String, String> {
    let catalog: nettai_content::bundle::Catalog = serde_json::from_slice(body).map_err(|e| format!("the catalog: {e}"))?;
    catalog.ai.ok_or_else(|| "the catalog lists no AI".to_string())
}

async fn listed() -> Result<Entry, String> {
    let catalog = crate::http::get(&nettai_content::bundle::catalog_url(), MAX_INDEX).await?;
    let index = crate::http::get(&index_address(&catalog)?, MAX_INDEX).await?;
    entry(&index, &line())
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn read(bytes: &[u8]) -> Result<Arc<HybridNet>, String> {
    HybridNet::from_safetensors(bytes).map(Arc::new).map_err(|why| format!("the AI's weights: {why}"))
}

fn checked(bytes: &[u8], entry: &Entry) -> Result<Arc<HybridNet>, String> {
    if sha256(bytes) != entry.sha256 {
        return Err(format!("the AI's weights ({}) aren't the index's: another SHA-256", entry.url));
    }
    read(bytes)
}

fn kept() -> PathBuf {
    crate::paths::data().join("ai").join(line()).join("nettai-ai.safetensors")
}

fn fetch() -> (HybridArriving, Option<slint::JoinHandle<()>>) {
    let arriving = HybridArriving::default();
    let done = arriving.clone();
    match slint::spawn_local(async move { done.arrive(network().await) }) {
        Ok(bringing) => (arriving, Some(bringing)),
        Err(why) => {
            arriving.arrive(Err(format!("asking for the AI's weights: {why}")));
            (arriving, None)
        }
    }
}

async fn network() -> Result<Arc<HybridNet>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = std::env::var_os(OVERRIDE).map(PathBuf::from) {
        ::log::info!(target: "nettai", "the dummy's AI plays {} ({OVERRIDE})", path.display());
        return off_thread("ai-weights", move || read(&std::fs::read(&path).map_err(|e| format!("{OVERRIDE}, {}: {e}", path.display()))?)).await?;
    }
    let kept = kept();
    let entry = match listed().await {
        Ok(entry) => entry,
        Err(why) => {
            return off_thread("ai-weights", move || match nettai_files::read(&kept) {
                Ok(bytes) => {
                    ::log::warn!(target: "nettai", "{why}: the dummy's AI plays the weights kept ({})", kept.display());
                    read(&bytes)
                }
                Err(_) => Err(why),
            })
            .await?;
        }
    };
    let (k, sha) = (kept.clone(), entry.sha256.clone());
    if let Some(net) = off_thread("ai-weights", move || nettai_files::read(&k).ok().filter(|bytes| sha256(bytes) == sha).map(|bytes| read(&bytes))).await? {
        return net;
    }
    let bytes = crate::http::get(&entry.url, MAX_BYTES).await?;
    off_thread("ai-weights", move || {
        let net = checked(&bytes, &entry)?;
        let written = kept.parent().map_or(Ok(()), nettai_files::create_dir_all).and_then(|_| nettai_files::write(&kept, &bytes));
        if let Err(why) = written {
            crate::errors::log("keeping the AI's weights", &format!("{}: {why}", kept.display()));
        }
        Ok(net)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_versions_line_is_its_major_and_minor() {
        assert_eq!(line_of("0.30.3"), "0.30");
        assert_eq!(line_of("1.2.13"), "1.2");
        assert_eq!(line(), line_of(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn the_index_gives_a_lines_weights() {
        let body = br#"{"0.30": {"sha256": "ab", "url": "https://example.org/w/ab.safetensors"}}"#;
        assert_eq!(entry(body, "0.30"), Ok(Entry { url: "https://example.org/w/ab.safetensors".into(), sha256: "ab".into() }));
        assert!(entry(body, "0.31").unwrap_err().contains("no weights for nettai 0.31"));
        assert!(entry(b"<html>", "0.30").is_err());
        let catalog = br#"{"games": {}, "ai": "https://example.org/ai/index.json"}"#;
        assert_eq!(index_address(catalog).as_deref(), Ok("https://example.org/ai/index.json"));
        assert!(index_address(br#"{"games": {}}"#).unwrap_err().contains("no AI"));
    }
}
