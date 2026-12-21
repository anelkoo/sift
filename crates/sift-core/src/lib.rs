//! File index shared by the CLI, TUI and (later) GUI.
//!
//! On Windows, NTFS volumes are read through the USN/MFT enumeration API,
//! which needs admin rights. Everything else (and Windows without admin)
//! falls back to a parallel directory walk.

use rayon::prelude::*;
use std::path::{Path, PathBuf};

#[cfg(windows)]
mod mft;

/// Parent value for entries that sit directly in a root.
const ROOT: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Node {
    parent: u32,
    name_start: u32,
    name_len: u32,
    root: u16,
    is_dir: bool,
    /// 0 when unknown (the MFT scan does not read sizes yet).
    size: u64,
}

/// How a root was indexed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Mft,
    Walk,
}

#[derive(Default)]
pub struct Index {
    nodes: Vec<Node>,
    names: String,
    /// ASCII-lowercased copy of `names`, same byte offsets.
    lower: String,
    roots: Vec<(PathBuf, Method)>,
}

pub struct Hit<'a> {
    pub name: &'a str,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
}

impl Index {
    /// Index every root in `roots`.
    pub fn build(roots: &[PathBuf]) -> Index {
        let mut ix = Index::default();
        for root in roots {
            let id = ix.roots.len() as u16;
            #[cfg(windows)]
            if mft::is_volume_root(root)
                && let Ok(entries) = mft::scan(root)
            {
                ix.add_mft(id, entries);
                ix.roots.push((root.clone(), Method::Mft));
                continue;
            }
            ix.add_walk(id, root);
            ix.roots.push((root.clone(), Method::Walk));
        }
        ix.lower = ix.names.to_ascii_lowercase();
        ix
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn roots(&self) -> &[(PathBuf, Method)] {
        &self.roots
    }

    fn push(&mut self, root: u16, parent: u32, name: &str, is_dir: bool, size: u64) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(Node {
            parent,
            name_start: self.names.len() as u32,
            name_len: name.len() as u32,
            root,
            is_dir,
            size,
        });
        self.names.push_str(name);
        id
    }

    fn add_walk(&mut self, root_id: u16, root: &Path) {
        self.add_items(root_id, ROOT, scan_dir(root));
    }

    fn add_items(&mut self, root_id: u16, parent: u32, items: Vec<Item>) {
        for it in items {
            let id = self.push(root_id, parent, &it.name, it.is_dir, it.size);
            self.add_items(root_id, id, it.children);
        }
    }

    #[cfg(windows)]
    fn add_mft(&mut self, root_id: u16, entries: Vec<mft::Entry>) {
        use std::collections::HashMap;
        let base = self.nodes.len() as u32;
        let by_frn: HashMap<u64, u32> =
            entries.iter().enumerate().map(|(i, e)| (e.frn, base + i as u32)).collect();
        for e in &entries {
            let parent = by_frn.get(&e.parent).copied().unwrap_or(ROOT);
            self.push(root_id, parent, &e.name, e.is_dir, 0);
        }
    }

    fn name(&self, n: &Node) -> &str {
        &self.names[n.name_start as usize..(n.name_start + n.name_len) as usize]
    }

    pub fn path(&self, id: u32) -> PathBuf {
        let mut parts = Vec::new();
        let mut cur = id;
        // Guard against parent cycles from a corrupt or racing MFT read.
        while cur != ROOT && parts.len() < 4096 {
            let n = &self.nodes[cur as usize];
            parts.push(self.name(n));
            cur = n.parent;
        }
        let mut p = self.roots[self.nodes[id as usize].root as usize].0.clone();
        p.extend(parts.iter().rev());
        p
    }

    pub fn hit(&self, id: u32) -> Hit<'_> {
        let n = &self.nodes[id as usize];
        Hit { name: self.name(n), path: self.path(id), is_dir: n.is_dir, size: n.size }
    }

    /// Ids of entries whose name matches every whitespace-separated term.
    /// A term with `*` or `?` is a glob over the whole name; any other term
    /// is a case-insensitive substring. Returns at most `limit` ids.
    pub fn search(&self, query: &str, limit: usize) -> Vec<u32> {
        let terms: Vec<String> = query.split_whitespace().map(|t| t.to_ascii_lowercase()).collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<u32> = self
            .nodes
            .par_iter()
            .enumerate()
            .filter(|(_, n)| {
                let name = &self.lower[n.name_start as usize..(n.name_start + n.name_len) as usize];
                terms.iter().all(|t| {
                    if t.contains(['*', '?']) { glob(t.as_bytes(), name.as_bytes()) } else { name.contains(t.as_str()) }
                })
            })
            .map(|(i, _)| i as u32)
            .collect();
        // Shorter names first: closest matches float to the top.
        hits.par_sort_by_key(|&i| self.nodes[i as usize].name_len);
        hits.truncate(limit);
        hits
    }
}

/// Default roots: every drive on Windows, `/` elsewhere.
pub fn default_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        (b'A'..=b'Z')
            .map(|c| PathBuf::from(format!("{}:\\", c as char)))
            .filter(|p| p.exists())
            .collect()
    } else {
        vec![PathBuf::from("/")]
    }
}

/// `1536` → `1.5 KB`.
pub fn human_size(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < U.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", U[u]) }
}

/// Open the file manager with the file selected.
pub fn reveal(p: &Path) {
    let _ = if cfg!(windows) {
        std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg("-R").arg(p).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(p.parent().unwrap_or(p)).spawn()
    };
}

struct Item {
    name: String,
    is_dir: bool,
    size: u64,
    children: Vec<Item>,
}

/// Parallel walk. Sizes come from the directory listing itself (free on
/// Windows), so there is no extra `stat` per file. Symlinks and junctions
/// are not followed: their file type is not `is_dir`.
fn scan_dir(dir: &Path) -> Vec<Item> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut items: Vec<Item> = rd
        .flatten()
        .filter_map(|e| {
            let is_dir = e.file_type().ok()?.is_dir();
            let size = if is_dir { 0 } else { e.metadata().map_or(0, |m| m.len()) };
            Some(Item { name: e.file_name().to_string_lossy().into_owned(), is_dir, size, children: Vec::new() })
        })
        .collect();
    items.par_iter_mut().filter(|i| i.is_dir).for_each(|i| {
        let p = dir.join(&i.name);
        if !is_pseudo_fs(&p) {
            i.children = scan_dir(&p);
        }
    });
    items
}

/// Virtual filesystems that would only add noise or hang the walk.
fn is_pseudo_fs(p: &Path) -> bool {
    cfg!(unix)
        && ["/proc", "/sys", "/dev", "/run", "/System/Volumes"]
            .iter()
            .any(|s| p == Path::new(s))
}

/// `*` matches any run, `?` one byte.
fn glob(pat: &[u8], s: &[u8]) -> bool {
    let (mut p, mut i, mut star, mut mark) = (0, 0, None, 0);
    while i < s.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p] == s[i]) {
            p += 1;
            i += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star = Some(p);
            mark = i;
            p += 1;
        } else if let Some(sp) = star {
            p = sp + 1;
            mark += 1;
            i = mark;
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|&c| c == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches() {
        assert!(glob(b"*.rs", b"lib.rs"));
        assert!(glob(b"l?b.*", b"lib.rs"));
        assert!(!glob(b"*.rs", b"lib.rst"));
        assert!(glob(b"*", b""));
    }

    #[test]
    fn walk_and_search() {
        let dir = std::env::temp_dir().join(format!("sift-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Sub")).unwrap();
        std::fs::write(dir.join("Sub").join("Hello.TXT"), b"12345").unwrap();
        let ix = Index::build(std::slice::from_ref(&dir));
        let hits = ix.search("hello", 10);
        assert_eq!(hits.len(), 1);
        let h = ix.hit(hits[0]);
        assert_eq!(h.path, dir.join("Sub").join("Hello.TXT"));
        assert_eq!(h.size, 5);
        assert_eq!(ix.search("*.txt sub", 10).len(), 0);
        assert_eq!(ix.search("*.txt", 10).len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
