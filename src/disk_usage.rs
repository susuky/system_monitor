//! On-demand, mount-local directory usage for the terminal disk explorer.
//! 1:1 port of Python `sysmon/disk_usage.py`:
//! - Pure string path normalization (zero `canonicalize` syscalls during walk)
//! - Immediate shallow preview + streaming per-top-level-directory results
//! - Retains `directories` map for instant drill-down via `cached_children_readonly`

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

#[derive(Debug, Clone)]
pub struct DiskEntry {
    pub path: PathBuf,
    pub size: Option<u64>,
    pub directory: bool,
    pub errors: usize,
}

fn path_key(path: &Path) -> String {
    let s = path.to_string_lossy();
    let trimmed = if s.len() > 1 {
        s.trim_end_matches(&['/', '\\'][..])
    } else {
        s.as_ref()
    };
    let normalized = if trimmed.is_empty() { "/" } else { trimmed };
    #[cfg(windows)]
    {
        normalized.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized.to_string()
    }
}

#[derive(Debug)]
pub struct DiskTree {
    pub root: PathBuf,
    #[cfg(unix)]
    device: u64,
    excluded: HashSet<String>,
    pub directories: HashMap<PathBuf, DiskEntry>,
    pub duplicates: HashSet<PathBuf>,
    linked: HashSet<(u64, u64)>,
}

impl DiskTree {
    pub fn new(path: &Path, mountpoints: &[String]) -> Result<Self, String> {
        let root = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| e.to_string())?
                .join(path)
        };
        let meta = fs::symlink_metadata(&root).map_err(|e| e.to_string())?;
        let root_key = path_key(&root);
        let mut excluded: HashSet<String> = mountpoints
            .iter()
            .map(|m| path_key(Path::new(m)))
            .collect();
        excluded.remove(&root_key);
        Ok(Self {
            root,
            #[cfg(unix)]
            device: meta.dev(),
            excluded,
            directories: HashMap::new(),
            duplicates: HashSet::new(),
            linked: HashSet::new(),
        })
    }

    fn inspect(&mut self, path: &Path, cached: bool) -> Option<DiskEntry> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(_) => {
                return Some(DiskEntry {
                    path: path.to_path_buf(),
                    size: None,
                    directory: false,
                    errors: 1,
                });
            }
        };
        if meta.file_type().is_symlink() {
            return None;
        }
        let directory = meta.is_dir();
        #[cfg(unix)]
        {
            if meta.dev() != self.device {
                return None;
            }
        }
        if directory && !self.excluded.is_empty() && self.excluded.contains(&path_key(path)) {
            return None;
        }
        #[cfg(unix)]
        {
            if !directory && meta.nlink() > 1 && meta.ino() != 0 {
                if cached {
                    if self.duplicates.contains(path) {
                        return Some(DiskEntry {
                            path: path.to_path_buf(),
                            size: Some(0),
                            directory: false,
                            errors: 0,
                        });
                    }
                } else {
                    let key = (meta.dev(), meta.ino());
                    if !self.linked.insert(key) {
                        self.duplicates.insert(path.to_path_buf());
                        return Some(DiskEntry {
                            path: path.to_path_buf(),
                            size: Some(0),
                            directory: false,
                            errors: 0,
                        });
                    }
                }
            }
            let amount = meta.blocks().saturating_mul(512);
            Some(DiskEntry {
                path: path.to_path_buf(),
                size: Some(amount),
                directory,
                errors: 0,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = cached;
            let amount = if directory { 0 } else { meta.len() };
            Some(DiskEntry {
                path: path.to_path_buf(),
                size: Some(amount),
                directory,
                errors: 0,
            })
        }
    }

    fn inspect_readonly(&self, path: &Path) -> Option<DiskEntry> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(_) => {
                return Some(DiskEntry {
                    path: path.to_path_buf(),
                    size: None,
                    directory: false,
                    errors: 1,
                });
            }
        };
        if meta.file_type().is_symlink() {
            return None;
        }
        let directory = meta.is_dir();
        #[cfg(unix)]
        {
            if meta.dev() != self.device {
                return None;
            }
        }
        if directory && !self.excluded.is_empty() && self.excluded.contains(&path_key(path)) {
            return None;
        }
        #[cfg(unix)]
        {
            if !directory && meta.nlink() > 1 && meta.ino() != 0 && self.duplicates.contains(path) {
                return Some(DiskEntry {
                    path: path.to_path_buf(),
                    size: Some(0),
                    directory: false,
                    errors: 0,
                });
            }
            let amount = meta.blocks().saturating_mul(512);
            Some(DiskEntry {
                path: path.to_path_buf(),
                size: Some(amount),
                directory,
                errors: 0,
            })
        }
        #[cfg(not(unix))]
        {
            let amount = if directory { 0 } else { meta.len() };
            Some(DiskEntry {
                path: path.to_path_buf(),
                size: Some(amount),
                directory,
                errors: 0,
            })
        }
    }

    fn children(&mut self, path: &Path, cancelled: &dyn Fn() -> bool, cached: bool) -> Result<Vec<DiskEntry>, String> {
        let rd = fs::read_dir(path).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for entry in rd.flatten() {
            if cancelled() {
                break;
            }
            if let Some(row) = self.inspect(&entry.path(), cached) {
                out.push(row);
            }
        }
        Ok(out)
    }

    fn subtree(&mut self, root: DiskEntry, cancelled: &dyn Fn() -> bool) -> Option<DiskEntry> {
        let root_path = root.path.clone();
        let mut stack: Vec<(DiskEntry, Option<Vec<DiskEntry>>)> = vec![(root, None)];
        while let Some((row, children)) = stack.pop() {
            if cancelled() {
                break;
            }
            if let Some(ch) = children {
                let mut total = row.size.unwrap_or(0);
                let mut errors = row.errors;
                for c in ch {
                    if let Some(res) = self.directories.get(&c.path) {
                        total = total.saturating_add(res.size.unwrap_or(0));
                        errors += res.errors;
                    }
                }
                self.directories.insert(
                    row.path.clone(),
                    DiskEntry {
                        path: row.path,
                        size: Some(total),
                        directory: true,
                        errors,
                    },
                );
                continue;
            }
            let mut total = row.size.unwrap_or(0);
            let mut errors = row.errors;
            let mut folders = Vec::new();
            match self.children(&row.path, cancelled, false) {
                Ok(kids) => {
                    for child in kids {
                        if child.directory {
                            folders.push(child);
                        } else {
                            total = total.saturating_add(child.size.unwrap_or(0));
                            errors += child.errors;
                        }
                    }
                }
                Err(_) => errors += 1,
            }
            stack.push((
                DiskEntry {
                    path: row.path,
                    size: Some(total),
                    directory: true,
                    errors,
                },
                Some(folders.clone()),
            ));
            for folder in folders.into_iter().rev() {
                stack.push((folder, None));
            }
        }
        self.directories.get(&root_path).cloned()
    }

    /// Publish a shallow preview immediately, then stream completed direct-child totals.
    /// Exact 1:1 equivalent of Python `DiskTree.scan(cancelled, preview=True)`.
    pub fn scan_streaming<F>(
        &mut self,
        cancelled: &dyn Fn() -> bool,
        mut on_batch: F,
    ) -> Result<(), String>
    where
        F: FnMut(Vec<DiskEntry>),
    {
        let root = self.root.clone();
        let rows = self.children(&root, cancelled, false)?;
        if cancelled() {
            return Ok(());
        }
        let preview: Vec<DiskEntry> = rows
            .iter()
            .map(|row| {
                if row.directory {
                    DiskEntry {
                        path: row.path.clone(),
                        size: None,
                        directory: true,
                        errors: 0,
                    }
                } else {
                    row.clone()
                }
            })
            .collect();
        on_batch(preview);

        for row in rows {
            if cancelled() {
                return Ok(());
            }
            if row.directory {
                if let Some(result) = self.subtree(row, cancelled) {
                    if cancelled() {
                        return Ok(());
                    }
                    on_batch(vec![result]);
                }
            }
        }
        self.linked.clear();
        Ok(())
    }

    pub fn scan(&mut self, cancelled: &dyn Fn() -> bool) -> Vec<DiskEntry> {
        let mut by_path: HashMap<PathBuf, DiskEntry> = HashMap::new();
        let _ = self.scan_streaming(cancelled, |batch| {
            for item in batch {
                by_path.insert(item.path.clone(), item);
            }
        });
        let mut out: Vec<DiskEntry> = by_path.into_values().collect();
        sort_disk_entries(&mut out);
        out
    }

    pub fn cached_children_readonly(&self, path: &Path, cancelled: &dyn Fn() -> bool) -> Vec<DiskEntry> {
        let rd = match fs::read_dir(path) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        let mut out = Vec::new();
        for entry in rd.flatten() {
            if cancelled() {
                break;
            }
            if let Some(row) = self.inspect_readonly(&entry.path()) {
                let item = if row.directory {
                    self.directories.get(&row.path).cloned().unwrap_or(DiskEntry {
                        path: row.path,
                        size: None,
                        directory: true,
                        errors: 0,
                    })
                } else {
                    row
                };
                out.push(item);
            }
        }
        sort_disk_entries(&mut out);
        out
    }
}

pub fn sort_disk_entries(entries: &mut [DiskEntry]) {
    entries.sort_by(|a, b| {
        let sa = a.size.map(|v| v as i128).unwrap_or(-1);
        let sb = b.size.map(|v| v as i128).unwrap_or(-1);
        sb.cmp(&sa).then_with(|| {
            a.path
                .to_string_lossy()
                .to_lowercase()
                .cmp(&b.path.to_string_lossy().to_lowercase())
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    #[test]
    fn test_scan_streaming_preview_and_cache() {
        let tmp = std::env::temp_dir().join(format!("vital_du_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("sub/nested")).unwrap();
        let mut f1 = File::create(tmp.join("root.bin")).unwrap();
        f1.write_all(&vec![0u8; 4096]).unwrap();
        let mut f2 = File::create(tmp.join("sub/nested/deep.bin")).unwrap();
        f2.write_all(&vec![0u8; 8192]).unwrap();

        let mut tree = DiskTree::new(&tmp, &[]).unwrap();
        let mut batches = 0usize;
        let mut first_batch_had_none_dir = false;
        tree.scan_streaming(&|| false, |batch| {
            if batches == 0 {
                first_batch_had_none_dir = batch.iter().any(|e| e.directory && e.size.is_none());
            }
            batches += 1;
        })
        .unwrap();
        assert!(batches >= 2, "expected preview batch + dir batch");
        assert!(first_batch_had_none_dir, "preview batch must mark dirs as None");
        assert!(tree.directories.contains_key(&tmp.join("sub")));
        let cached = tree.cached_children_readonly(&tmp.join("sub"), &|| false);
        assert_eq!(cached.len(), 1);
        assert!(cached[0].directory && cached[0].size.is_some());
        let _ = fs::remove_dir_all(&tmp);
    }
}
