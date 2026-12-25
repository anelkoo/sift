//! File index shared by the CLI, TUI and (later) GUI.
//!
//! On Windows, NTFS volumes are read through the USN/MFT enumeration API,
//! which needs admin rights. Everything else (and Windows without admin)
//! falls back to a parallel directory walk.

use rayon::prelude::*;
use std::path::{Path, PathBuf};

#[cfg(windows)]
mod mft;
pub mod programs;
pub mod trash;
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::{is_admin, mark_running, properties, relaunch_as_admin};
#[cfg(windows)]
pub(crate) use win::{hidden, shell_execute};

/// Parent value for entries that sit directly in a root.
const ROOT: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Node {
    parent: u32,
    name_start: u32,
    name_len: u32,
    root: u16,
    is_dir: bool,
    /// Deleted since the scan. The slot stays, so ids keep their meaning.
    gone: bool,
    /// 0 when unknown (the MFT scan does not read sizes yet).
    size: u64,
    /// Modified time in seconds since 1970; 0 when unknown (same MFT limit).
    modified: u32,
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
    /// How each root's scan went, for diagnostics.
    notes: Vec<String>,
    /// Per node: its own size for a file, the sum of everything below for a folder.
    totals: Vec<u64>,
    /// Children of node `i` are `kids[kids_start[i]..kids_start[i + 1]]`.
    kids_start: Vec<u32>,
    kids: Vec<u32>,
    /// Nodes that sit directly in a root.
    tops: Vec<u32>,
}

/// What the disk view shows for one entry.
pub struct Info<'a> {
    pub name: &'a str,
    pub is_dir: bool,
    pub total: u64,
    pub modified: u32,
}

pub struct Hit<'a> {
    pub name: &'a str,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since 1970, 0 when unknown.
    pub modified: u32,
}

/// What to order results by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Path,
    Size,
    Modified,
}

impl Index {
    /// Index every root in `roots`.
    pub fn build(roots: &[PathBuf]) -> Index {
        let mut ix = Index::default();
        for root in roots {
            let id = ix.roots.len() as u16;
            #[cfg(windows)]
            if mft::is_volume_root(root)
                && let Ok((entries, note)) = mft::scan(root)
            {
                ix.notes.push(format!("{}: {note}", root.display()));
                ix.add_mft(id, entries);
                ix.roots.push((root.clone(), Method::Mft));
                continue;
            }
            ix.add_walk(id, root, roots);
            ix.roots.push((root.clone(), Method::Walk));
        }
        ix.lower = ix.names.to_ascii_lowercase();
        ix.link();
        ix
    }

    /// Folder sizes and child lists, computed once after the scan.
    fn link(&mut self) {
        let n = self.nodes.len();
        let is_top = |i: usize, p: u32| p == ROOT || p as usize == i;
        let mut totals: Vec<u64> = self.nodes.iter().map(|n| if n.is_dir { 0 } else { n.size }).collect();
        let mut counts = vec![0u32; n + 1];
        for (i, node) in self.nodes.iter().enumerate() {
            if !is_top(i, node.parent) {
                counts[node.parent as usize + 1] += 1;
            }
            let size = if node.is_dir { 0 } else { node.size };
            if size == 0 {
                continue;
            }
            // Add to every folder above. The depth cap and the self-parent check stop corrupt cycles.
            let (mut cur, mut depth) = (node.parent, 0);
            while cur != ROOT && cur as usize != i && depth < 4096 {
                totals[cur as usize] += size;
                let next = self.nodes[cur as usize].parent;
                if next == cur {
                    break;
                }
                cur = next;
                depth += 1;
            }
        }
        for i in 0..n {
            counts[i + 1] += counts[i];
        }
        let mut fill = counts.clone();
        let mut kids = vec![0u32; counts[n] as usize];
        let mut tops = Vec::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if is_top(i, node.parent) {
                tops.push(i as u32);
            } else {
                let slot = &mut fill[node.parent as usize];
                kids[*slot as usize] = i as u32;
                *slot += 1;
            }
        }
        self.totals = totals;
        self.kids_start = counts;
        self.kids = kids;
        self.tops = tops;
    }

    pub fn info(&self, id: u32) -> Info<'_> {
        let n = &self.nodes[id as usize];
        Info { name: self.name(n), is_dir: n.is_dir, total: self.totals[id as usize], modified: n.modified }
    }

    pub fn has_children(&self, id: u32) -> bool {
        self.children(id).iter().any(|&k| !self.nodes[k as usize].gone)
    }

    fn children(&self, id: u32) -> &[u32] {
        &self.kids[self.kids_start[id as usize] as usize..self.kids_start[id as usize + 1] as usize]
    }

    /// Take an entry and everything below it out of the index, after it was deleted.
    pub fn remove(&mut self, id: u32) {
        let total = self.totals[id as usize];
        let (mut cur, mut depth) = (self.nodes[id as usize].parent, 0);
        while cur != ROOT && cur != id && depth < 4096 {
            let sum = &mut self.totals[cur as usize];
            *sum = sum.saturating_sub(total);
            let next = self.nodes[cur as usize].parent;
            if next == cur {
                break;
            }
            cur = next;
            depth += 1;
        }
        let mut stack = vec![id];
        while let Some(i) = stack.pop() {
            let n = &mut self.nodes[i as usize];
            if n.gone {
                continue;
            }
            (n.gone, n.size) = (true, 0);
            self.totals[i as usize] = 0;
            stack.extend(self.children(i));
        }
    }

    pub fn is_gone(&self, id: u32) -> bool {
        self.nodes[id as usize].gone
    }

    /// Children of `id`, biggest first.
    pub fn children_by_size(&self, id: u32) -> Vec<u32> {
        self.sorted_by_total(self.children(id))
    }

    /// Entries directly in root number `root`, biggest first.
    pub fn top_by_size(&self, root: u16) -> Vec<u32> {
        let own: Vec<u32> = self.tops.iter().copied().filter(|&i| self.nodes[i as usize].root == root).collect();
        self.sorted_by_total(&own)
    }

    /// Total size of everything in root number `root`.
    pub fn root_total(&self, root: u16) -> u64 {
        self.tops.iter().filter(|&&i| self.nodes[i as usize].root == root).map(|&i| self.totals[i as usize]).sum()
    }

    /// The `n` biggest files as `(id, size)`, biggest first.
    pub fn largest_files(&self, n: usize) -> Vec<(u32, u64)> {
        let items = (0..self.nodes.len())
            .filter(|&i| !self.nodes[i].is_dir && self.nodes[i].size > 0)
            .map(|i| (i as u32, self.nodes[i].size))
            .collect();
        top_n(items, n)
    }

    /// The `n` folders whose own files add up to the most, as `(id, bytes)`.
    /// Subfolders do not count, so a parent does not just repeat its biggest child.
    pub fn largest_folders(&self, n: usize) -> Vec<(u32, u64)> {
        let mut own = vec![0u64; self.nodes.len()];
        for (i, node) in self.nodes.iter().enumerate() {
            if !node.is_dir && node.parent != ROOT && node.parent as usize != i {
                own[node.parent as usize] += node.size;
            }
        }
        let items = own.iter().enumerate().filter(|&(_, &b)| b > 0).map(|(i, &b)| (i as u32, b)).collect();
        top_n(items, n)
    }

    /// Size and count per file extension (lowercase, `""` for none), biggest first.
    pub fn by_extension(&self, n: usize) -> Vec<(String, u64, u64)> {
        let mut map: std::collections::HashMap<&str, (u64, u64)> = std::collections::HashMap::new();
        for node in self.nodes.iter().filter(|n| !n.is_dir && !n.gone) {
            let name = &self.lower[node.name_start as usize..(node.name_start + node.name_len) as usize];
            let ext = match name.rsplit_once('.') {
                Some((stem, ext)) if !stem.is_empty() => ext,
                _ => "",
            };
            let e = map.entry(ext).or_default();
            e.0 += node.size;
            e.1 += 1;
        }
        let mut v: Vec<_> = map.into_iter().map(|(k, (b, c))| (k.to_string(), b, c)).collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1));
        v.truncate(n);
        v
    }

    fn sorted_by_total(&self, ids: &[u32]) -> Vec<u32> {
        let mut v: Vec<u32> = ids.iter().copied().filter(|&i| !self.nodes[i as usize].gone).collect();
        v.par_sort_by_key(|&i| std::cmp::Reverse(self.totals[i as usize]));
        v
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Entries with a known size (files only; the MFT path needs admin rights for them).
    pub fn sized(&self) -> usize {
        self.nodes.iter().filter(|n| n.size > 0).count()
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    pub fn roots(&self) -> &[(PathBuf, Method)] {
        &self.roots
    }

    fn push(&mut self, root: u16, parent: u32, name: &str, is_dir: bool, size: u64, modified: u32) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(Node {
            parent,
            name_start: self.names.len() as u32,
            name_len: name.len() as u32,
            root,
            is_dir,
            gone: false,
            size,
            modified,
        });
        self.names.push_str(name);
        id
    }

    fn add_walk(&mut self, root_id: u16, root: &Path, all_roots: &[PathBuf]) {
        // Other roots nested below this one (e.g. /home inside /) are walked on their own.
        #[allow(unused_mut)]
        let mut skip: Vec<&Path> = all_roots.iter().map(|r| r.as_path()).filter(|r| *r != root).collect();
        #[cfg(target_os = "linux")]
        let foreign = foreign_mounts(&parse_mounts(&std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default()));
        #[cfg(target_os = "linux")]
        skip.extend(foreign.iter().map(|p| p.as_path()));
        self.add_items(root_id, ROOT, scan_dir(root, &skip));
    }

    fn add_items(&mut self, root_id: u16, parent: u32, items: Vec<Item>) {
        for it in items {
            let id = self.push(root_id, parent, &it.name, it.is_dir, it.size, it.modified);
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
            self.push(root_id, parent, &e.name, e.is_dir, e.size, e.modified);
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
        Hit { name: self.name(n), path: self.path(id), is_dir: n.is_dir, size: n.size, modified: n.modified }
    }

    /// Order `hits` by `key`. The sort is stable, so equal keys keep the
    /// relevance order from `search`.
    pub fn sort(&self, hits: &mut [u32], key: SortKey, descending: bool) {
        let node = |i: u32| &self.nodes[i as usize];
        match key {
            SortKey::Name => hits.par_sort_by(|&a, &b| {
                let lname = |n: &Node| &self.lower[n.name_start as usize..(n.name_start + n.name_len) as usize];
                lname(node(a)).cmp(lname(node(b)))
            }),
            SortKey::Path => hits.par_sort_by_cached_key(|&i| self.path(i)),
            SortKey::Size => hits.par_sort_by_key(|&i| node(i).size),
            SortKey::Modified => hits.par_sort_by_key(|&i| node(i).modified),
        }
        if descending {
            hits.reverse();
        }
    }

    /// Ids of entries that match every whitespace-separated term, at most `limit`.
    /// Case never matters. A term with `*` (any run) or `?` (one character) is a
    /// glob over the whole name; any other term may sit anywhere in the name. `_`
    /// is also one character. `"my file"` is exactly that name, with or without its
    /// extension, and nothing in quotes is special: `*"my file"*` finds it anywhere.
    /// Filters: `ext:pdf,docx`, `size:>100mb`, `size:<1kb`, `file:` and `folder:`.
    /// A leading `!` excludes what the term matches.
    pub fn search(&self, query: &str, limit: usize) -> Vec<u32> {
        let query = query.to_ascii_lowercase();
        let mut quoted = false;
        let words = query.split(|c: char| {
            quoted ^= c == '"';
            c.is_whitespace() && !quoted
        });
        // `(excluded, term)`. A lone `!` or `""` is a term still being typed.
        let terms: Vec<(bool, Term)> = words
            .map(|w| w.strip_prefix('!').map_or((false, w), |rest| (true, rest)))
            .filter(|(_, w)| w.chars().any(|c| c != '"'))
            .map(|(not, w)| (not, Term::parse(w)))
            .collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<u32> = self
            .nodes
            .par_iter()
            .enumerate()
            .filter(|(_, n)| {
                let name = &self.lower[n.name_start as usize..(n.name_start + n.name_len) as usize];
                !n.gone && terms.iter().all(|(not, t)| t.matches(name, n) != *not)
            })
            .map(|(i, _)| i as u32)
            .collect();
        // Shorter names first: closest matches float to the top.
        hits.par_sort_by_key(|&i| self.nodes[i as usize].name_len);
        hits.truncate(limit);
        hits
    }
}

/// One part of a query, already lowercase.
enum Term<'a> {
    Text(String),
    /// The whole name, with or without its extension.
    Exact(&'a str),
    /// Pattern for `glob`.
    Glob(Vec<u8>),
    Ext(Vec<&'a str>),
    Bigger(u64),
    Smaller(u64),
    Folder(bool),
}

impl<'a> Term<'a> {
    fn parse(t: &'a str) -> Term<'a> {
        if let Some(list) = t.strip_prefix("ext:") {
            return Term::Ext(list.split(',').map(|e| e.trim_start_matches('.')).collect());
        }
        if let Some(n) = t.strip_prefix("size:>").and_then(parse_size) {
            return Term::Bigger(n);
        }
        if let Some(n) = t.strip_prefix("size:<").and_then(parse_size) {
            return Term::Smaller(n);
        }
        match t {
            "folder:" => return Term::Folder(true),
            "file:" => return Term::Folder(false),
            _ => {}
        }
        if let Some(q) = t.strip_prefix('"').map(|q| q.strip_suffix('"').unwrap_or(q))
            && !q.contains('"')
        {
            return Term::Exact(q);
        }
        // Every second piece was inside quotes.
        let (mut pat, mut whole) = (Vec::new(), false);
        for (i, piece) in t.split('"').enumerate() {
            whole |= i % 2 == 0 && piece.contains(['*', '?']);
            pat.extend(piece.bytes().map(|b| match b {
                b'*' if i % 2 == 0 => ANY,
                b'?' | b'_' if i % 2 == 0 => ONE,
                _ => b,
            }));
        }
        if !whole && !pat.contains(&ONE) {
            return Term::Text(t.replace('"', ""));
        }
        if !whole {
            // `_` alone must not tie the term to the whole name: `my_file` still finds `my_file.txt`.
            pat.insert(0, ANY);
            pat.push(ANY);
        }
        Term::Glob(pat)
    }

    fn matches(&self, name: &str, n: &Node) -> bool {
        match self {
            Term::Text(t) => name.contains(t.as_str()),
            Term::Exact(t) => name == *t || name.rsplit_once('.').is_some_and(|(stem, _)| stem == *t),
            Term::Glob(t) => glob(t, name.as_bytes()),
            Term::Ext(list) => !n.is_dir && name.rsplit_once('.').is_some_and(|(_, e)| list.contains(&e)),
            Term::Bigger(b) => !n.is_dir && n.size > *b,
            Term::Smaller(b) => !n.is_dir && n.size < *b,
            Term::Folder(want) => n.is_dir == *want,
        }
    }
}

/// `1.5gb` → bytes. Expects lowercase.
fn parse_size(s: &str) -> Option<u64> {
    let digits = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let shift = match &s[digits.len()..] {
        "" | "b" => 0,
        "k" | "kb" => 10,
        "m" | "mb" => 20,
        "g" | "gb" => 30,
        "t" | "tb" => 40,
        _ => return None,
    };
    let n: f64 = digits.parse().ok()?;
    (n >= 0.0).then_some((n * (1u64 << shift) as f64) as u64)
}

/// Keep the `n` entries with the biggest value, biggest first.
fn top_n(mut items: Vec<(u32, u64)>, n: usize) -> Vec<(u32, u64)> {
    if n == 0 {
        return Vec::new();
    }
    if items.len() > n {
        items.select_nth_unstable_by_key(n - 1, |e| std::cmp::Reverse(e.1));
        items.truncate(n);
    }
    items.sort_by_key(|e| std::cmp::Reverse(e.1));
    items
}

/// Default roots: every drive on Windows, every real mounted filesystem on
/// Linux, `/` elsewhere.
pub fn default_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        (b'A'..=b'Z')
            .map(|c| PathBuf::from(format!("{}:\\", c as char)))
            .filter(|p| p.exists())
            .collect()
    } else {
        #[cfg(target_os = "linux")]
        if let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") {
            let roots = disk_roots(&parse_mounts(&text));
            if !roots.is_empty() {
                return roots;
            }
        }
        vec![PathBuf::from("/")]
    }
}

/// One line of `/proc/self/mountinfo`.
#[cfg(any(target_os = "linux", test))]
struct Mount {
    dev: String,
    /// The folder of the filesystem that is mounted, `/` unless it is a bind mount or subvolume.
    root: String,
    point: String,
    /// A disk filesystem, not a pseudo or network one.
    disk: bool,
}

#[cfg(any(target_os = "linux", test))]
fn parse_mounts(text: &str) -> Vec<Mount> {
    const DISK_FS: [&str; 15] = [
        "ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs", "vfat", "exfat", "ntfs", "ntfs3", "fuseblk", "zfs",
        "jfs", "reiserfs", "bcachefs",
    ];
    text.lines()
        .filter_map(|line| {
            let (head, tail) = line.split_once(" - ")?;
            let fields: Vec<&str> = head.split(' ').collect();
            Some(Mount {
                dev: fields.get(2)?.to_string(),
                root: unescape_mount(fields.get(3)?),
                point: unescape_mount(fields.get(4)?),
                disk: DISK_FS.contains(&tail.split(' ').next()?),
            })
        })
        .collect()
}

/// Mount points of disk filesystems. Mounts of the same device (bind mounts,
/// btrfs subvolumes) count once, at the shortest path: the others are reached
/// by walking into it.
#[cfg(any(target_os = "linux", test))]
fn disk_roots(mounts: &[Mount]) -> Vec<PathBuf> {
    let mut by_dev: Vec<(&str, &str)> = Vec::new();
    for m in mounts.iter().filter(|m| m.disk) {
        match by_dev.iter_mut().find(|(d, _)| *d == m.dev) {
            Some(e) if m.point.len() < e.1.len() => e.1 = &m.point,
            Some(_) => {}
            None => by_dev.push((&m.dev, &m.point)),
        }
    }
    let mut roots: Vec<PathBuf> = by_dev.into_iter().map(|(_, m)| PathBuf::from(m)).collect();
    roots.sort();
    roots
}

/// Mount points a walk must not enter on its way: network and pseudo filesystems
/// (NFS, the Windows drives in WSL, snaps), and bind mounts that show files a second time.
#[cfg(any(target_os = "linux", test))]
fn foreign_mounts(mounts: &[Mount]) -> Vec<PathBuf> {
    let shown_elsewhere = |m: &Mount| {
        let main = mounts.iter().filter(|o| o.dev == m.dev).min_by_key(|o| o.point.len()).unwrap_or(m);
        // A folder mounted onto itself (Docker does this) hides the original, so it is no copy.
        Path::new(&m.root)
            .strip_prefix(&main.root)
            .is_ok_and(|rest| Path::new(&main.point).join(rest) != Path::new(&m.point))
    };
    mounts.iter().filter(|m| !m.disk || shown_elsewhere(m)).map(|m| PathBuf::from(&m.point)).collect()
}

/// `/mnt/my\040disk` → `/mnt/my disk` (mountinfo writes space, tab, newline and backslash as octal).
#[cfg(any(target_os = "linux", test))]
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 4], 8)
        {
            out.push(v);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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

/// Open a file or folder the way a double-click does.
pub fn open(p: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer opens it as the normal user, even when Sift runs as administrator.
        let _ = std::process::Command::new("explorer").raw_arg(format!("\"{}\"", p.display())).spawn();
    }
    #[cfg(not(windows))]
    let _ = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }).arg(p).spawn();
}

/// `/a b,c` → `file:///a%20b%2Cc`. The comma matters too: `dbus-send` splits lists at it.
#[cfg(target_os = "linux")]
fn file_uri(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let enc = |&b: &u8| match b {
        b'/' | b'-' | b'_' | b'.' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    };
    "file://".to_string() + &p.as_os_str().as_bytes().iter().map(enc).collect::<String>()
}

/// Open the file manager with the file selected.
pub fn reveal(p: &Path) {
    #[cfg(target_os = "linux")]
    {
        // The FileManager1 D-Bus interface selects the file in Nautilus, Dolphin, Nemo, Thunar...
        let ok = std::process::Command::new("dbus-send")
            .args(["--session", "--print-reply", "--reply-timeout=2000", "--dest=org.freedesktop.FileManager1"])
            .args(["/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems"])
            .arg(format!("array:string:{}", file_uri(p)))
            .arg("string:")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Only the path may be quoted. `arg` quotes the whole argument, and Explorer then opens Documents.
        let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", p.display())).spawn();
    }
    #[cfg(not(windows))]
    let _ = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg("-R").arg(p).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(p.parent().unwrap_or(p)).spawn()
    };
}

struct Item {
    name: String,
    is_dir: bool,
    size: u64,
    modified: u32,
    children: Vec<Item>,
}

/// Parallel walk. Sizes come from the directory listing itself (free on
/// Windows), so there is no extra `stat` per file. Symlinks and junctions
/// are not followed: their file type is not `is_dir`.
fn scan_dir(dir: &Path, skip: &[&Path]) -> Vec<Item> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut items: Vec<Item> = rd
        .flatten()
        .filter_map(|e| {
            let is_dir = e.file_type().ok()?.is_dir();
            let md = e.metadata().ok();
            let size = if is_dir { 0 } else { md.as_ref().map_or(0, |m| m.len()) };
            let modified = md
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
            Some(Item {
                name: e.file_name().to_string_lossy().into_owned(),
                is_dir,
                size,
                modified,
                children: Vec::new(),
            })
        })
        .collect();
    items.par_iter_mut().filter(|i| i.is_dir).for_each(|i| {
        let p = dir.join(&i.name);
        if !is_pseudo_fs(&p) && !skip.contains(&p.as_path()) {
            i.children = scan_dir(&p, skip);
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

/// Wildcards in a `glob` pattern. These bytes never occur in UTF-8, so a quoted `*` stays a plain `*`.
const ANY: u8 = 0xFF;
const ONE: u8 = 0xFE;

/// `ANY` matches any run, `ONE` one character. `s` must be UTF-8.
fn glob(pat: &[u8], s: &[u8]) -> bool {
    let (mut p, mut i, mut star, mut mark) = (0, 0, None, 0);
    let inside_char = |i: usize| s.get(i).is_some_and(|b| b & 0xC0 == 0x80);
    while i < s.len() {
        if p < pat.len() && pat[p] == ONE && !inside_char(i) {
            p += 1;
            i += 1;
            while inside_char(i) {
                i += 1;
            }
        } else if p < pat.len() && pat[p] == s[i] {
            p += 1;
            i += 1;
        } else if p < pat.len() && pat[p] == ANY {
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
    pat[p..].iter().all(|&c| c == ANY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches() {
        let glob = |t: &str, name: &str| matches!(Term::parse(t), Term::Glob(p) if glob(&p, name.as_bytes()));
        assert!(glob("*.rs", "lib.rs"));
        assert!(glob("l?b.*", "lib.rs"));
        assert!(!glob("*.rs", "lib.rst"));
        assert!(glob("*", ""));
        assert!(glob("a*x.zip", "abcx.zip") && !glob("a*x.zip", "bax.zip") && !glob("a*x.zip", "ax.zip.bak"));
        // One character, however many bytes it has.
        assert!(glob("f?r", "für") && glob("*f_r", "für") && !glob("a*__x", "aüx"));
    }

    #[test]
    fn search_wildcards_quotes_and_exclude() {
        let dir = std::env::temp_dir().join(format!("sift-syntax-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["my_file.txt", "my-file.txt", "my file.txt", "my file 2.zip", "Ab.zip"] {
            std::fs::write(dir.join(f), b"1").unwrap();
        }
        let ix = Index::build(std::slice::from_ref(&dir));
        let find = |q: &str| {
            let mut v: Vec<_> = ix.search(q, 99).into_iter().map(|i| ix.info(i).name.to_string()).collect();
            v.sort();
            v.join("|")
        };
        assert_eq!(find("my_file"), "my file 2.zip|my file.txt|my-file.txt|my_file.txt");
        assert_eq!(find("a_.zip"), "Ab.zip");
        assert_eq!(find(r#""my_file""#), "my_file.txt");
        assert_eq!(find(r#""My File""#), "my file.txt");
        assert_eq!(find(r#""my file.txt""#), "my file.txt");
        assert_eq!(find(r#""my file"#), "my file.txt");
        assert_eq!(find(r#""my*""#), "");
        assert_eq!(find(r#"*"my file"*"#), "my file 2.zip|my file.txt");
        assert_eq!(find(r#"my"_"file"#), "my_file.txt");
        assert_eq!(find(r#"my !*.zip !"my file""#), "my-file.txt|my_file.txt");
        assert_eq!(find("!ext:txt !2"), "Ab.zip");
        assert_eq!(find(r#"ab ! "" !""#), "Ab.zip");
        assert_eq!(find(r#"ext:zip "my file"#), "");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mountinfo_roots() {
        let t = "\
22 1 8:2 / / rw - ext4 /dev/sda2 rw
23 22 0:5 / /proc rw - proc proc rw
24 22 8:3 / /home rw - btrfs /dev/sda3 rw
25 22 8:3 /sub /home/sub rw - btrfs /dev/sda3 rw
26 22 8:17 / /mnt/my\\040disk rw - exfat /dev/sdb1 rw
27 22 0:30 / /mnt/nas rw - nfs4 srv:/x rw
28 22 0:31 / /tmp rw - tmpfs tmpfs rw
";
        let roots = disk_roots(&parse_mounts(t));
        let want: Vec<PathBuf> = ["/", "/home", "/mnt/my disk"].iter().map(PathBuf::from).collect();
        assert_eq!(roots, want);
    }

    #[test]
    fn walk_skips_foreign_mounts_and_copies() {
        let t = "\
1 0 8:48 / / rw - ext4 /dev/sdd rw
2 1 8:48 / /mnt/copy rw - ext4 /dev/sdd rw
3 1 8:48 /var/lib/docker /var/lib/docker rw - ext4 /dev/sdd rw
4 1 0:40 / /mnt/c rw - 9p C:\\134 rw
5 1 0:26 /@ /disk rw - btrfs /dev/sda2 rw
6 1 0:26 /@home /disk/home rw - btrfs /dev/sda2 rw
";
        let want: Vec<PathBuf> = ["/mnt/copy", "/mnt/c"].iter().map(PathBuf::from).collect();
        assert_eq!(foreign_mounts(&parse_mounts(t)), want);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn uri_is_escaped() {
        assert_eq!(file_uri(Path::new("/a b,ö%")), "file:///a%20b%2C%C3%B6%25");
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
        assert!(h.modified > 0);
        assert_eq!(ix.search("*.txt sub", 10).len(), 0);
        assert_eq!(ix.search("*.txt", 10).len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folder_totals() {
        let dir = std::env::temp_dir().join(format!("sift-total-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
        std::fs::write(dir.join("a").join("f1"), [0u8; 10]).unwrap();
        std::fs::write(dir.join("a").join("b").join("f2"), [0u8; 5]).unwrap();
        std::fs::write(dir.join("g"), [0u8; 100]).unwrap();
        let ix = Index::build(std::slice::from_ref(&dir));
        assert_eq!(ix.root_total(0), 115);
        let top: Vec<_> = ix.top_by_size(0).iter().map(|&i| (ix.info(i).name.to_string(), ix.info(i).total)).collect();
        assert_eq!(top, [("g".to_string(), 100), ("a".to_string(), 15)]);
        let a = ix.search("a", 10).into_iter().find(|&i| ix.info(i).name == "a").unwrap();
        let kids: Vec<_> = ix.children_by_size(a).iter().map(|&i| ix.info(i).total).collect();
        assert_eq!(kids, [10, 5]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn top_lists() {
        let dir = std::env::temp_dir().join(format!("sift-top-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
        std::fs::write(dir.join("a").join("f1.TXT"), [0u8; 10]).unwrap();
        std::fs::write(dir.join("a").join("b").join("f2.txt"), [0u8; 5]).unwrap();
        std::fs::write(dir.join("g.bin"), [0u8; 100]).unwrap();
        let ix = Index::build(std::slice::from_ref(&dir));
        let files: Vec<_> = ix.largest_files(2).iter().map(|e| e.1).collect();
        assert_eq!(files, [100, 10]);
        let folders: Vec<_> = ix.largest_folders(5).iter().map(|e| (ix.info(e.0).name.to_string(), e.1)).collect();
        assert_eq!(folders, [("a".to_string(), 10), ("b".to_string(), 5)]);
        let exts = ix.by_extension(5);
        assert_eq!(exts, [("bin".to_string(), 100, 1), ("txt".to_string(), 15, 2)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn remove_updates_totals_and_search() {
        let dir = std::env::temp_dir().join(format!("sift-remove-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
        std::fs::write(dir.join("a").join("f1.txt"), [0u8; 10]).unwrap();
        std::fs::write(dir.join("a").join("b").join("f2.txt"), [0u8; 5]).unwrap();
        std::fs::write(dir.join("g.txt"), [0u8; 100]).unwrap();
        let mut ix = Index::build(std::slice::from_ref(&dir));
        let id = |ix: &Index, n: &str| ix.search(n, 99).into_iter().find(|&i| ix.info(i).name == n).unwrap();
        let (a, b) = (id(&ix, "a"), id(&ix, "b"));
        ix.remove(b);
        assert_eq!((ix.info(a).total, ix.root_total(0)), (10, 110));
        assert_eq!(ix.children_by_size(a).len(), 1);
        assert_eq!(ix.search("txt", 9).len(), 2);
        ix.remove(b);
        ix.remove(a);
        assert_eq!((ix.root_total(0), ix.top_by_size(0).len()), (100, 1));
        assert_eq!(ix.by_extension(9), [("txt".to_string(), 100, 1)]);
        assert_eq!(ix.largest_files(9).len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn search_filters() {
        let dir = std::env::temp_dir().join(format!("sift-filter-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("doc.pdf.d")).unwrap();
        std::fs::write(dir.join("a.PDF"), [0u8; 2000]).unwrap();
        std::fs::write(dir.join("b.txt"), [0u8; 10]).unwrap();
        let ix = Index::build(std::slice::from_ref(&dir));
        let n = |q: &str| ix.search(q, 99).len();
        assert_eq!((n("ext:pdf"), n("ext:.pdf,txt"), n("ext:pdf b")), (1, 2, 0));
        assert_eq!((n("size:>1kb"), n("size:<1kb"), n("size:>x")), (1, 1, 0));
        assert_eq!((n("folder:"), n("file:"), n("folder: pdf")), (1, 2, 1));
        assert_eq!((parse_size("1.5k"), parse_size("2gb"), parse_size("-1")), (Some(1536), Some(2 << 30), None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sort_by_size_and_name() {
        let dir = std::env::temp_dir().join(format!("sift-sort-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.txt"), b"1").unwrap();
        std::fs::write(dir.join("A.txt"), b"123").unwrap();
        std::fs::write(dir.join("c.txt"), b"12").unwrap();
        let ix = Index::build(std::slice::from_ref(&dir));
        let mut hits = ix.search("txt", 10);
        let names = |h: &[u32]| h.iter().map(|&i| ix.hit(i).name.to_string()).collect::<Vec<_>>();
        ix.sort(&mut hits, SortKey::Name, false);
        assert_eq!(names(&hits), ["A.txt", "b.txt", "c.txt"]);
        ix.sort(&mut hits, SortKey::Size, true);
        assert_eq!(names(&hits), ["A.txt", "c.txt", "b.txt"]);
        ix.sort(&mut hits, SortKey::Path, false);
        assert_eq!(hits.len(), 3);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
