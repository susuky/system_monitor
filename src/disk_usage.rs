//! On-demand, mount-local directory usage for the terminal disk explorer.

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
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = abs.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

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

    pub fn scan(&mut self, cancelled: &dyn Fn() -> bool) -> Vec<DiskEntry> {
        let root = self.root.clone();
        let rows = match self.children(&root, cancelled, false) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            if cancelled() {
                break;
            }
            let res = if row.directory {
                self.subtree(row, cancelled)
            } else {
                Some(row)
            };
            if let Some(item) = res {
                out.push(item);
            }
        }
        self.linked.clear();
        out.sort_by(|a, b| b.size.unwrap_or(0).cmp(&a.size.unwrap_or(0)));
        out
    }

    pub fn cached_children(&mut self, path: &Path, cancelled: &dyn Fn() -> bool) -> Vec<DiskEntry> {
        let rows = match self.children(path, cancelled, true) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        let mut out: Vec<DiskEntry> = rows
            .into_iter()
            .map(|row| {
                if row.directory {
                    self.directories.get(&row.path).cloned().unwrap_or(DiskEntry {
                        path: row.path,
                        size: None,
                        directory: true,
                        errors: 0,
                    })
                } else {
                    row
                }
            })
            .collect();
        out.sort_by(|a, b| b.size.unwrap_or(0).cmp(&a.size.unwrap_or(0)));
        out
    }
}
