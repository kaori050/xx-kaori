//! Media cache: decoded frames in memory (small LRU) + raw bytes on disk
//! (`~/.cache/xx-kaori/media`, 0600 files, pruned to 200 MB). Lives on the UI side;
//! downloads/decodes run in background tasks and report back with `MediaReady`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::Decoded;

pub const MAX_DISK: u64 = 200 * 1024 * 1024;
const MEMORY_ITEMS: usize = 64;

#[derive(Default)]
pub struct MediaCache {
    pub dir: Option<PathBuf>,
    decoded: HashMap<String, Arc<Decoded>>,
    order: VecDeque<String>,
    errors: HashMap<String, String>,
    inflight: HashSet<String>,
}

pub fn key(url: &str) -> String {
    let digest = Sha256::digest(url.as_bytes());
    digest.iter().take(20).map(|b| format!("{b:02x}")).collect()
}

pub fn disk_path(dir: &Path, url: &str) -> PathBuf {
    dir.join(key(url))
}

impl MediaCache {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { dir, ..Default::default() }
    }
    pub fn get(&self, url: &str) -> Option<Arc<Decoded>> {
        self.decoded.get(url).cloned()
    }
    pub fn error(&self, url: &str) -> Option<&str> {
        self.errors.get(url).map(String::as_str)
    }
    /// True if the caller should start a download now.
    pub fn begin(&mut self, url: &str) -> bool {
        !self.decoded.contains_key(url) && !self.errors.contains_key(url) && self.inflight.insert(url.to_string())
    }
    pub fn finish(&mut self, url: &str, result: Result<Arc<Decoded>, String>) {
        self.inflight.remove(url);
        match result {
            Ok(d) => {
                self.decoded.insert(url.to_string(), d);
                self.order.push_back(url.to_string());
                while self.order.len() > MEMORY_ITEMS {
                    if let Some(old) = self.order.pop_front() {
                        self.decoded.remove(&old);
                    }
                }
            }
            Err(e) => {
                self.errors.insert(url.to_string(), e);
            }
        }
    }
    pub fn clear_errors(&mut self) {
        self.errors.clear();
    }
    pub fn local_file(&self, url: &str) -> Option<PathBuf> {
        if let Some(p) = url.strip_prefix("file://") {
            return Some(PathBuf::from(p));
        }
        let p = disk_path(self.dir.as_ref()?, url);
        p.is_file().then_some(p)
    }
}

/// Disk side (runs in a blocking task).
pub fn read_disk(dir: Option<&Path>, url: &str) -> Option<Vec<u8>> {
    let p = disk_path(dir?, url);
    std::fs::read(p).ok()
}

pub fn write_disk(dir: Option<&Path>, url: &str, data: &[u8]) {
    let Some(dir) = dir else { return };
    if crate::accounts::write_private(&disk_path(dir, url), data).is_ok() {
        prune(dir, MAX_DISK);
    }
}

pub fn prune(dir: &Path, max: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, len, path) in files {
        if total <= max {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{decode, demo_image};

    #[test]
    fn lifecycle_and_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = MediaCache::new(Some(dir.path().to_path_buf()));
        assert!(c.begin("https://cdn/x.png"));
        assert!(!c.begin("https://cdn/x.png"), "in flight: no second download");
        let bytes = demo_image(1, 10, 10, 1);
        write_disk(c.dir.as_deref(), "https://cdn/x.png", &bytes);
        assert_eq!(read_disk(c.dir.as_deref(), "https://cdn/x.png").unwrap(), bytes);
        c.finish("https://cdn/x.png", Ok(Arc::new(decode(&bytes).unwrap())));
        assert!(c.get("https://cdn/x.png").is_some() && !c.begin("https://cdn/x.png"));
        assert!(c.local_file("https://cdn/x.png").is_some());
        c.finish("https://cdn/bad", Err("boom".into()));
        assert_eq!(c.error("https://cdn/bad"), Some("boom"));
        std::fs::write(dir.path().join("big"), vec![0u8; 3000]).unwrap();
        prune(dir.path(), 1000);
        assert!(std::fs::read_dir(dir.path()).unwrap().count() <= 1);
    }
}
