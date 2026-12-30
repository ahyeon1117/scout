use rayon::prelude::*;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, UNIX_EPOCH};

pub type NodeId = usize;
const NO_PARENT: u32 = u32::MAX;
const BFS_CHUNK_SIZE: usize = 4096;
const FLAG_DIR: u8 = 1 << 0;
const FLAG_DELETED: u8 = 1 << 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    pub size: u64,
    parent: u32,
    name_off: u32,
    first_child: u32,
    child_count: u32,
    pub file_count: u32,
    pub dir_count: u32,
    pub modified_secs: u32,
    name_len: u16,
    flags: u8,
}

impl Node {
    pub fn parent(&self) -> Option<NodeId> {
        if self.parent == NO_PARENT {
            None
        } else {
            Some(self.parent as NodeId)
        }
    }

    #[inline]
    pub fn is_dir(&self) -> bool {
        (self.flags & FLAG_DIR) != 0
    }

    #[inline]
    pub fn is_deleted(&self) -> bool {
        (self.flags & FLAG_DELETED) != 0
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanProgressSnapshot {
    pub scanned_files: u64,
    pub scanned_dirs: u64,
    pub scanned_bytes: u64,
    pub skipped_errors: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveInfo {
    pub path: PathBuf,
    pub label: String,
    pub fs_name: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

impl DriveInfo {
    pub fn used_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }

    pub fn used_ratio(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.used_bytes() as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }
}

pub struct ScanProgress {
    scanned_files: AtomicU64,
    scanned_dirs: AtomicU64,
    scanned_bytes: AtomicU64,
    skipped_errors: AtomicU64,
    cancel: AtomicBool,
    using_mft: AtomicBool,
    live_top: Mutex<Vec<(String, u64)>>,
}

impl ScanProgress {
    pub fn new() -> Self {
        Self {
            scanned_files: AtomicU64::new(0),
            scanned_dirs: AtomicU64::new(0),
            scanned_bytes: AtomicU64::new(0),
            skipped_errors: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            using_mft: AtomicBool::new(false),
            live_top: Mutex::new(Vec::new()),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn is_mft_mode(&self) -> bool {
        self.using_mft.load(Ordering::Relaxed)
    }

    pub(crate) fn set_mft_mode(&self, enabled: bool) {
        self.using_mft.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn add_counts(&self, files: u64, dirs: u64, bytes: u64) {
        self.scanned_files.fetch_add(files, Ordering::Relaxed);
        self.scanned_dirs.fetch_add(dirs, Ordering::Relaxed);
        self.scanned_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(crate) fn update_live_top(&self, items: Vec<(String, u64)>) {
        if let Ok(mut guard) = self.live_top.try_lock() {
            *guard = items;
        }
    }

    pub fn live_top_snapshot(&self) -> Vec<(String, u64)> {
        self.live_top
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn snapshot(&self) -> ScanProgressSnapshot {
        ScanProgressSnapshot {
            scanned_files: self.scanned_files.load(Ordering::Relaxed),
            scanned_dirs: self.scanned_dirs.load(Ordering::Relaxed),
            scanned_bytes: self.scanned_bytes.load(Ordering::Relaxed),
            skipped_errors: self.skipped_errors.load(Ordering::Relaxed),
        }
    }
}

impl Default for ScanProgress {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub root: NodeId,
    pub root_path: PathBuf,
    pub nodes: Vec<Node>,
    names: String,
    children: Vec<u32>,
    pub skipped_errors: u64,
    pub elapsed_ms: u128,
    pub used_mft: bool,
}

impl ScanResult {
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id]
    }

    pub fn name(&self, id: NodeId) -> &str {
        let n = &self.nodes[id];
        let start = n.name_off as usize;
        let end = start + n.name_len as usize;
        &self.names[start..end]
    }

    pub fn child_ids(&self, id: NodeId) -> &[u32] {
        let n = &self.nodes[id];
        let start = n.first_child as usize;
        let end = start + n.child_count as usize;
        &self.children[start..end]
    }

    pub fn children_of(&self, id: NodeId) -> Vec<(NodeId, &Node)> {
        self.child_ids(id)
            .iter()
            .map(|&cid| {
                let cid = cid as NodeId;
                (cid, &self.nodes[cid])
            })
            .collect()
    }

    pub fn active_children_of(&self, id: NodeId) -> Vec<(NodeId, &Node)> {
        self.child_ids(id)
            .iter()
            .filter_map(|&cid| {
                let cid = cid as NodeId;
                let node = &self.nodes[cid];
                (!node.is_deleted()).then_some((cid, node))
            })
            .collect()
    }

    /// Marks `id` and its descendants deleted, updating ancestor sizes/counts/timestamps immediately.
    pub fn mark_deleted(&mut self, id: NodeId) {
        if id >= self.nodes.len() || self.nodes[id].is_deleted() {
            return;
        }
        let (delta_size, delta_files, delta_dirs, parent_opt) = {
            let n = &self.nodes[id];
            (
                n.size,
                n.file_count,
                n.dir_count.saturating_add(u32::from(n.is_dir())),
                n.parent(),
            )
        };

        // Mark subtree deleted iteratively.
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            if self.nodes[cur].is_deleted() {
                continue;
            }
            self.nodes[cur].flags |= FLAG_DELETED;
            let start = self.nodes[cur].first_child as usize;
            let end = start + self.nodes[cur].child_count as usize;
            for i in start..end {
                let cid = self.children[i] as NodeId;
                if !self.nodes[cid].is_deleted() {
                    stack.push(cid);
                }
            }
        }

        // Propagate reductions and recompute recursive modified_secs + sort order up to root.
        let mut cur_parent = parent_opt;
        while let Some(pid) = cur_parent {
            let (first, count, next_parent) = {
                let p = &mut self.nodes[pid];
                p.size = p.size.saturating_sub(delta_size);
                p.file_count = p.file_count.saturating_sub(delta_files);
                p.dir_count = p.dir_count.saturating_sub(delta_dirs);
                (p.first_child as usize, p.child_count as usize, p.parent())
            };

            let mut max_mod = 0u32;
            for &cid in &self.children[first..first + count] {
                let cn = &self.nodes[cid as usize];
                if !cn.is_deleted() && cn.modified_secs > max_mod {
                    max_mod = cn.modified_secs;
                }
            }
            self.nodes[pid].modified_secs = max_mod;

            if count > 1 {
                let nodes = &self.nodes;
                let names = &self.names;
                self.children[first..first + count].sort_unstable_by(|&a, &b| {
                    let na = &nodes[a as usize];
                    let nb = &nodes[b as usize];
                    na.is_deleted()
                        .cmp(&nb.is_deleted())
                        .then_with(|| nb.size.cmp(&na.size))
                        .then_with(|| {
                            let sa = &names[na.name_off as usize..na.name_off as usize + na.name_len as usize];
                            let sb = &names[nb.name_off as usize..nb.name_off as usize + nb.name_len as usize];
                            sa.cmp(sb)
                        })
                });
            }

            cur_parent = next_parent;
        }
    }

    /// Re-scans only the subtree rooted at `dir_id` and propagates size/count/timestamp deltas to ancestors.
    pub fn rescan_subtree(&mut self, dir_id: NodeId) -> io::Result<()> {
        if dir_id >= self.nodes.len() || self.nodes[dir_id].is_deleted() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "node unavailable"));
        }
        if dir_id == self.root {
            let fresh = scan_path(&self.root_path)?;
            *self = fresh;
            return Ok(());
        }
        if !self.nodes[dir_id].is_dir() {
            return Ok(());
        }

        let target_path = self.path_of(dir_id);
        let fresh = scan_path(&target_path)?;

        let old_size = self.nodes[dir_id].size;
        let old_files = self.nodes[dir_id].file_count;
        let old_dirs = self.nodes[dir_id].dir_count;

        // Mark all previous descendants of `dir_id` as deleted (keep `dir_id` alive).
        let mut stack: Vec<NodeId> = self
            .child_ids(dir_id)
            .iter()
            .map(|&c| c as NodeId)
            .collect();
        while let Some(cur) = stack.pop() {
            if self.nodes[cur].is_deleted() {
                continue;
            }
            self.nodes[cur].flags |= FLAG_DELETED;
            let start = self.nodes[cur].first_child as usize;
            let end = start + self.nodes[cur].child_count as usize;
            for i in start..end {
                let cid = self.children[i] as NodeId;
                if !self.nodes[cid].is_deleted() {
                    stack.push(cid);
                }
            }
        }

        // Graft `fresh` children (nodes 1..fresh.nodes.len()) into `self` arena.
        let fresh_root = &fresh.nodes[fresh.root];
        let new_size = fresh_root.size;
        let new_files = fresh_root.file_count;
        let new_dirs = fresh_root.dir_count;
        let new_mod = fresh_root.modified_secs;

        let mut id_map = vec![0u32; fresh.nodes.len()];
        id_map[fresh.root] = dir_id as u32;

        // Append non-root nodes from `fresh` into `self.nodes` & `self.names`.
        for fid in 1..fresh.nodes.len() {
            let fn_node = &fresh.nodes[fid];
            let new_id = self.nodes.len() as u32;
            id_map[fid] = new_id;
            let (name_off, name_len) = push_name(&mut self.names, fresh.name(fid));
            let mapped_parent = fn_node
                .parent()
                .map(|p| id_map[p])
                .unwrap_or(dir_id as u32);
            self.nodes.push(Node {
                size: fn_node.size,
                parent: mapped_parent,
                name_off,
                first_child: 0,
                child_count: 0,
                file_count: fn_node.file_count,
                dir_count: fn_node.dir_count,
                modified_secs: fn_node.modified_secs,
                name_len,
                flags: fn_node.flags,
            });
        }

        // Remap children slices for `dir_id` and every grafted node.
        for fid in 0..fresh.nodes.len() {
            let fkids = fresh.child_ids(fid);
            if fkids.is_empty() {
                if fid == fresh.root {
                    self.nodes[dir_id].first_child = 0;
                    self.nodes[dir_id].child_count = 0;
                }
                continue;
            }
            let mapped_id = id_map[fid] as usize;
            let first_child = self.children.len() as u32;
            for &fc in fkids {
                self.children.push(id_map[fc as usize]);
            }
            self.nodes[mapped_id].first_child = first_child;
            self.nodes[mapped_id].child_count = fkids.len() as u32;
        }

        self.nodes[dir_id].size = new_size;
        self.nodes[dir_id].file_count = new_files;
        self.nodes[dir_id].dir_count = new_dirs;
        self.nodes[dir_id].modified_secs = new_mod;

        // Propagate deltas up to root and re-sort each ancestor's child slice.
        let mut cur_parent = self.nodes[dir_id].parent();
        while let Some(pid) = cur_parent {
            let (first, count, next_parent) = {
                let p = &mut self.nodes[pid];
                p.size = p.size.saturating_sub(old_size).saturating_add(new_size);
                p.file_count = p
                    .file_count
                    .saturating_sub(old_files)
                    .saturating_add(new_files);
                p.dir_count = p
                    .dir_count
                    .saturating_sub(old_dirs)
                    .saturating_add(new_dirs);
                (p.first_child as usize, p.child_count as usize, p.parent())
            };

            let mut max_mod = 0u32;
            for &cid in &self.children[first..first + count] {
                let cn = &self.nodes[cid as usize];
                if !cn.is_deleted() && cn.modified_secs > max_mod {
                    max_mod = cn.modified_secs;
                }
            }
            self.nodes[pid].modified_secs = max_mod;

            if count > 1 {
                let nodes = &self.nodes;
                let names = &self.names;
                self.children[first..first + count].sort_unstable_by(|&a, &b| {
                    let na = &nodes[a as usize];
                    let nb = &nodes[b as usize];
                    na.is_deleted()
                        .cmp(&nb.is_deleted())
                        .then_with(|| nb.size.cmp(&na.size))
                        .then_with(|| {
                            let sa = &names[na.name_off as usize
                                ..na.name_off as usize + na.name_len as usize];
                            let sb = &names[nb.name_off as usize
                                ..nb.name_off as usize + nb.name_len as usize];
                            sa.cmp(sb)
                        })
                });
            }

            cur_parent = next_parent;
        }

        Ok(())
    }

    /// Reconstructs the full filesystem path on demand by walking parent links.
    pub fn path_of(&self, id: NodeId) -> PathBuf {
        if id == self.root {
            return self.root_path.clone();
        }
        let mut chain = Vec::with_capacity(8);
        let mut cur = id;
        while cur != self.root {
            chain.push(cur);
            match self.nodes[cur].parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
        let mut path = self.root_path.clone();
        for &nid in chain.iter().rev() {
            path.push(self.name(nid));
        }
        path
    }

    /// Reconstructs the path relative to root_path on demand.
    pub fn rel_path_of(&self, id: NodeId) -> PathBuf {
        if id == self.root {
            return PathBuf::new();
        }
        let mut chain = Vec::with_capacity(8);
        let mut cur = id;
        while cur != self.root {
            chain.push(cur);
            match self.nodes[cur].parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
        let mut path = PathBuf::new();
        for &nid in chain.iter().rev() {
            path.push(self.name(nid));
        }
        path
    }

    /// Approximate heap memory held by the core index structures in bytes.
    pub fn approx_memory_bytes(&self) -> usize {
        self.nodes.capacity() * std::mem::size_of::<Node>()
            + self.names.capacity()
            + self.children.capacity() * std::mem::size_of::<u32>()
    }
}

struct ScannedEntry {
    name: OsString,
    is_dir: bool,
    size: u64,
    modified_secs: u32,
}

fn normalize_root_path(path: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let s = path.to_string_lossy();
        if s.contains('/') {
            return PathBuf::from(s.replace('/', "\\"));
        }
        path.to_path_buf()
    }
    #[cfg(not(target_os = "windows"))]
    {
        path.to_path_buf()
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn mtime_secs(meta: &fs::Metadata) -> u32 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs().min(u32::MAX as u64) as u32)
        .unwrap_or(0)
}

fn push_name(names: &mut String, name: &str) -> (u32, u16) {
    let off = names.len();
    let len = name.len().min(u16::MAX as usize);
    let clamped = if len < name.len() {
        let mut end = len;
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        &name[..end]
    } else {
        name
    };
    names.push_str(clamped);
    (off as u32, clamped.len() as u16)
}

fn build_dir_path(root_path: &Path, nodes: &[Node], names: &str, id: usize) -> PathBuf {
    if id == 0 {
        return root_path.to_path_buf();
    }
    let mut chain = Vec::with_capacity(8);
    let mut cur = id;
    while cur != 0 {
        chain.push(cur);
        cur = nodes[cur].parent as usize;
        if cur == NO_PARENT as usize {
            break;
        }
    }
    let mut path = root_path.to_path_buf();
    for &nid in chain.iter().rev() {
        let n = &nodes[nid];
        let start = n.name_off as usize;
        let end = start + n.name_len as usize;
        path.push(&names[start..end]);
    }
    path
}

fn read_dir_entries(path: &Path, progress: &ScanProgress) -> Vec<ScannedEntry> {
    if progress.is_cancelled() {
        return Vec::new();
    }
    let rd = match fs::read_dir(path) {
        Ok(rd) => rd,
        Err(_) => {
            progress.skipped_errors.fetch_add(1, Ordering::Relaxed);
            return Vec::new();
        }
    };

    let mut out = Vec::new();
    for entry_res in rd {
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => {
                progress.skipped_errors.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => {
                progress.skipped_errors.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        let meta = entry.metadata().ok();
        let modified_secs = meta.as_ref().map(mtime_secs).unwrap_or(0);

        // Never recurse into symlinks or Windows directory junctions.
        if ft.is_symlink() {
            let len = meta.map(|m| m.len()).unwrap_or(0);
            out.push(ScannedEntry {
                name: entry.file_name(),
                is_dir: false,
                size: len,
                modified_secs,
            });
        } else if ft.is_dir() {
            out.push(ScannedEntry {
                name: entry.file_name(),
                is_dir: true,
                size: 0,
                modified_secs,
            });
        } else {
            let len = meta.map(|m| m.len()).unwrap_or(0);
            out.push(ScannedEntry {
                name: entry.file_name(),
                is_dir: false,
                size: len,
                modified_secs,
            });
        }
    }
    out
}

pub fn scan_path(root: impl AsRef<Path>) -> io::Result<ScanResult> {
    let progress = ScanProgress::new();
    scan_path_with_progress(root, &progress)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::Interrupted, "scan cancelled"))
}

pub fn scan_path_with_progress(
    root: impl AsRef<Path>,
    progress: &ScanProgress,
) -> io::Result<Option<ScanResult>> {
    let started = Instant::now();
    if progress.is_cancelled() {
        return Ok(None);
    }
    let root_path = normalize_root_path(root.as_ref());

    // Ultra-fast NTFS MFT direct path for Windows drive roots when elevated.
    progress.set_mft_mode(true);
    match crate::mft::try_scan_ntfs_mft(&root_path, progress) {
        Ok(Some(res)) => return Ok(Some(res)),
        Ok(None) => return Ok(None),
        Err(_) => {
            progress.set_mft_mode(false);
        }
    }

    let meta = fs::symlink_metadata(&root_path)?;
    let root_is_dir = meta.is_dir() && !meta.file_type().is_symlink();
    let root_mod = mtime_secs(&meta);

    let mut nodes: Vec<Node> = Vec::with_capacity(1024);
    let mut names = String::with_capacity(16 * 1024);
    let mut children: Vec<u32> = Vec::with_capacity(1024);

    let root_name = display_name(&root_path);
    let (name_off, name_len) = push_name(&mut names, &root_name);
    nodes.push(Node {
        size: if root_is_dir { 0 } else { meta.len() },
        parent: NO_PARENT,
        name_off,
        first_child: 0,
        child_count: 0,
        file_count: u32::from(!root_is_dir),
        dir_count: 0,
        modified_secs: root_mod,
        name_len,
        flags: if root_is_dir { FLAG_DIR } else { 0 },
    });

    if root_is_dir {
        let mut frontier: Vec<u32> = vec![0];
        let mut next_frontier: Vec<u32> = Vec::new();
        let mut top_ancestor: Vec<u32> = vec![0];
        let mut top_live_sizes: HashMap<u32, u64> = HashMap::new();
        let mut last_live_push = Instant::now();

        while !frontier.is_empty() {
            for chunk in frontier.chunks(BFS_CHUNK_SIZE) {
                if progress.is_cancelled() {
                    return Ok(None);
                }
                let batch: Vec<(u32, Vec<ScannedEntry>)> = chunk
                    .par_iter()
                    .map(|&dir_id| {
                        let dir_path = build_dir_path(&root_path, &nodes, &names, dir_id as usize);
                        let entries = read_dir_entries(&dir_path, progress);
                        (dir_id, entries)
                    })
                    .collect();

                if progress.is_cancelled() {
                    return Ok(None);
                }

                let mut chunk_files = 0u64;
                let mut chunk_dirs = 0u64;
                let mut chunk_bytes = 0u64;

                for (dir_id, entries) in batch {
                    if entries.is_empty() {
                        continue;
                    }
                    let first_child = children.len() as u32;
                    let count = entries.len() as u32;
                    let parent_top = top_ancestor[dir_id as usize];

                    for entry in entries {
                        let child_id = nodes.len() as u32;
                        let name_cow = entry.name.to_string_lossy();
                        let (off, len) = push_name(&mut names, &name_cow);
                        nodes.push(Node {
                            size: entry.size,
                            parent: dir_id,
                            name_off: off,
                            first_child: 0,
                            child_count: 0,
                            file_count: u32::from(!entry.is_dir),
                            dir_count: 0,
                            modified_secs: entry.modified_secs,
                            name_len: len,
                            flags: if entry.is_dir { FLAG_DIR } else { 0 },
                        });
                        children.push(child_id);

                        let this_top = if dir_id == 0 { child_id } else { parent_top };
                        top_ancestor.push(this_top);

                        if entry.is_dir {
                            chunk_dirs += 1;
                            next_frontier.push(child_id);
                        } else {
                            chunk_files += 1;
                            chunk_bytes = chunk_bytes.saturating_add(entry.size);
                            if entry.size > 0 {
                                *top_live_sizes.entry(this_top).or_insert(0) += entry.size;
                            }
                        }
                    }

                    let parent_node = &mut nodes[dir_id as usize];
                    parent_node.first_child = first_child;
                    parent_node.child_count = count;
                }

                progress.add_counts(chunk_files, chunk_dirs, chunk_bytes);

                if last_live_push.elapsed().as_millis() >= 120 {
                    let mut live: Vec<(String, u64)> = top_live_sizes
                        .iter()
                        .map(|(&tid, &sz)| {
                            let tn = &nodes[tid as usize];
                            let s = &names
                                [tn.name_off as usize..tn.name_off as usize + tn.name_len as usize];
                            (s.to_owned(), sz)
                        })
                        .collect();
                    live.sort_unstable_by(|a, b| b.1.cmp(&a.1));
                    live.truncate(12);
                    progress.update_live_top(live);
                    last_live_push = Instant::now();
                }
            }

            frontier.clear();
            std::mem::swap(&mut frontier, &mut next_frontier);
        }

        finalize_tree(&mut nodes, &names, &mut children);
    }

    nodes.shrink_to_fit();
    names.shrink_to_fit();
    children.shrink_to_fit();

    Ok(Some(ScanResult {
        root: 0,
        root_path,
        nodes,
        names,
        children,
        skipped_errors: progress.skipped_errors.load(Ordering::Relaxed),
        elapsed_ms: started.elapsed().as_millis(),
        used_mft: false,
    }))
}

pub(crate) struct RawMftItem {
    pub parent_frn: u64,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_secs: u32,
}

pub(crate) fn build_scan_result_from_mft(
    root_path: PathBuf,
    records: Vec<Option<RawMftItem>>,
    root_frn: u64,
    elapsed_ms: u128,
) -> ScanResult {
    let cap = records.len();
    // CSR (Compressed Sparse Row) child lookup over dense FRNs — zero HashMaps, zero per-dir Vecs.
    let mut child_counts = vec![0u32; cap];
    let mut live_count = 0usize;
    for (frn, slot) in records.iter().enumerate() {
        let Some(item) = slot else {
            continue;
        };
        live_count += 1;
        if frn as u64 == root_frn || item.parent_frn == frn as u64 || item.name.is_empty() {
            continue;
        }
        let pidx = item.parent_frn as usize;
        if pidx < cap {
            child_counts[pidx] = child_counts[pidx].saturating_add(1);
        }
    }

    let mut offsets = vec![0u32; cap + 1];
    for i in 0..cap {
        offsets[i + 1] = offsets[i].saturating_add(child_counts[i]);
    }
    let total_links = offsets[cap] as usize;
    let mut csr_children = vec![0u32; total_links];
    let mut cursor = offsets[..cap].to_vec();

    for (frn, slot) in records.iter().enumerate() {
        let Some(item) = slot else {
            continue;
        };
        if frn as u64 == root_frn || item.parent_frn == frn as u64 || item.name.is_empty() {
            continue;
        }
        let pidx = item.parent_frn as usize;
        if pidx < cap {
            let pos = cursor[pidx] as usize;
            csr_children[pos] = frn as u32;
            cursor[pidx] += 1;
        }
    }
    drop(child_counts);
    drop(cursor);

    let mut nodes: Vec<Node> = Vec::with_capacity(live_count + 1);
    let mut names = String::with_capacity(live_count * 20);
    let mut children: Vec<u32> = Vec::with_capacity(live_count);

    let root_name = display_name(&root_path);
    let (name_off, name_len) = push_name(&mut names, &root_name);
    let root_mod = records
        .get(root_frn as usize)
        .and_then(|s| s.as_ref())
        .map(|r| r.modified_secs)
        .unwrap_or(0);
    nodes.push(Node {
        size: 0,
        parent: NO_PARENT,
        name_off,
        first_child: 0,
        child_count: 0,
        file_count: 0,
        dir_count: 0,
        modified_secs: root_mod,
        name_len,
        flags: FLAG_DIR,
    });

    // BFS from root_frn guarantees child_id > parent_id for bottom-up aggregation.
    let mut queue: Vec<(u32, u32)> = vec![(0, root_frn as u32)];
    let mut q_idx = 0usize;

    while q_idx < queue.len() {
        let (dir_id, dir_frn) = queue[q_idx];
        q_idx += 1;

        let df = dir_frn as usize;
        if df >= cap {
            continue;
        }
        let start = offsets[df] as usize;
        let end = offsets[df + 1] as usize;
        if start == end {
            continue;
        }

        let first_child = children.len() as u32;
        let mut added = 0u32;

        for &cfrn in &csr_children[start..end] {
            let Some(item) = records.get(cfrn as usize).and_then(|s| s.as_ref()) else {
                continue;
            };
            let child_id = nodes.len() as u32;
            let (off, len) = push_name(&mut names, &item.name);
            nodes.push(Node {
                size: if item.is_dir { 0 } else { item.size },
                parent: dir_id,
                name_off: off,
                first_child: 0,
                child_count: 0,
                file_count: u32::from(!item.is_dir),
                dir_count: 0,
                modified_secs: item.modified_secs,
                name_len: len,
                flags: if item.is_dir { FLAG_DIR } else { 0 },
            });
            children.push(child_id);
            added += 1;
            if item.is_dir {
                queue.push((child_id, cfrn));
            }
        }

        let parent_node = &mut nodes[dir_id as usize];
        parent_node.first_child = first_child;
        parent_node.child_count = added;
    }

    finalize_tree(&mut nodes, &names, &mut children);
    nodes.shrink_to_fit();
    names.shrink_to_fit();
    children.shrink_to_fit();

    ScanResult {
        root: 0,
        root_path,
        nodes,
        names,
        children,
        skipped_errors: 0,
        elapsed_ms,
        used_mft: true,
    }
}

fn finalize_tree(nodes: &mut [Node], names: &str, children: &mut [u32]) {
    for id in (1..nodes.len()).rev() {
        let (parent, size, files, dirs, is_dir, mod_secs) = {
            let n = &nodes[id];
            (
                n.parent as usize,
                n.size,
                n.file_count,
                n.dir_count,
                n.is_dir(),
                n.modified_secs,
            )
        };
        let p = &mut nodes[parent];
        p.size = p.size.saturating_add(size);
        p.file_count = p.file_count.saturating_add(files);
        p.dir_count = p
            .dir_count
            .saturating_add(dirs)
            .saturating_add(u32::from(is_dir));
        if mod_secs > p.modified_secs {
            p.modified_secs = mod_secs;
        }
    }

    for id in 0..nodes.len() {
        let count = nodes[id].child_count as usize;
        if count > 1 {
            let start = nodes[id].first_child as usize;
            children[start..start + count].sort_unstable_by(|&a, &b| {
                let na = &nodes[a as usize];
                let nb = &nodes[b as usize];
                nb.size.cmp(&na.size).then_with(|| {
                    let sa = &names[na.name_off as usize..na.name_off as usize + na.name_len as usize];
                    let sb = &names[nb.name_off as usize..nb.name_off as usize + nb.name_len as usize];
                    sa.cmp(sb)
                })
            });
        }
    }
}

pub fn available_drives() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        (0u32..26)
            .filter(|i| (mask & (1 << i)) != 0)
            .map(|i| {
                let letter = (b'A' + i as u8) as char;
                PathBuf::from(format!("{letter}:\\"))
            })
            .collect()
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec![PathBuf::from("/")]
    }
}

pub fn available_drive_infos() -> Vec<DriveInfo> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetVolumeInformationW,
        };

        available_drives()
            .into_iter()
            .map(|path| {
                let wide: Vec<u16> = path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();

                let mut free_avail = 0u64;
                let mut total_bytes = 0u64;
                let mut total_free = 0u64;
                unsafe {
                    GetDiskFreeSpaceExW(
                        wide.as_ptr(),
                        &mut free_avail,
                        &mut total_bytes,
                        &mut total_free,
                    );
                }

                let mut vol_name = [0u16; 128];
                let mut fs_name = [0u16; 64];
                let ok = unsafe {
                    GetVolumeInformationW(
                        wide.as_ptr(),
                        vol_name.as_mut_ptr(),
                        vol_name.len() as u32,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        fs_name.as_mut_ptr(),
                        fs_name.len() as u32,
                    )
                };
                let (label, fs_str) = if ok != 0 {
                    let vlen = vol_name.iter().position(|&c| c == 0).unwrap_or(0);
                    let flen = fs_name.iter().position(|&c| c == 0).unwrap_or(0);
                    (
                        String::from_utf16_lossy(&vol_name[..vlen]),
                        String::from_utf16_lossy(&fs_name[..flen]),
                    )
                } else {
                    (String::new(), String::new())
                };

                DriveInfo {
                    path,
                    label,
                    fs_name: fs_str,
                    total_bytes,
                    free_bytes: total_free,
                }
            })
            .collect()
    }
    #[cfg(not(target_os = "windows"))]
    {
        available_drives()
            .into_iter()
            .map(|path| DriveInfo {
                path,
                label: String::new(),
                fs_name: String::new(),
                total_bytes: 0,
                free_bytes: 0,
            })
            .collect()
    }
}

pub fn local_utc_offset_secs() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::System::Time::{
                GetTimeZoneInformation, TIME_ZONE_INFORMATION,
            };
            let mut tzi: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
            let state = unsafe { GetTimeZoneInformation(&mut tzi) };
            // Windows Bias is in minutes such that UTC = local + Bias => local = UTC - Bias.
            let mut bias_min = tzi.Bias as i64;
            if state == 1 {
                bias_min += tzi.StandardBias as i64;
            } else if state == 2 {
                bias_min += tzi.DaylightBias as i64;
            }
            -bias_min * 60
        }
        #[cfg(not(target_os = "windows"))]
        {
            0
        }
    })
}

/// Formats a Unix timestamp in system local time as `YYYY-MM-DD HH:MM`, or `"-"` when 0.
pub fn format_timestamp_local(unix_secs: u32) -> String {
    if unix_secs == 0 {
        return "-".to_string();
    }
    format_unix_with_offset(unix_secs as i64 + local_utc_offset_secs())
}

/// Formats a Unix timestamp (UTC) as `YYYY-MM-DD HH:MM`, or `"-"` when 0.
pub fn format_timestamp(unix_secs: u32) -> String {
    if unix_secs == 0 {
        return "-".to_string();
    }
    format_unix_with_offset(unix_secs as i64)
}

fn format_unix_with_offset(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

/// Returns the filename extension without leading dot; dotfiles like `.gitignore` return `""`.
pub fn file_extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < name.len() => &name[idx + 1..],
        _ => "",
    }
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut idx = 0;
    while value >= 1024.0 && idx < UNITS.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    format!("{value:.1} {}", UNITS[idx])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn node_struct_stays_compact_for_full_drive_scans() {
        assert!(
            std::mem::size_of::<Node>() <= 40,
            "Node grew to {} bytes; keep compact for multi-million file drives",
            std::mem::size_of::<Node>()
        );
    }

    #[test]
    fn scans_empty_directory() {
        let dir = TempDir::new().unwrap();
        let res = scan_path(dir.path()).unwrap();

        let root = res.node(res.root);
        assert!(root.is_dir());
        assert_eq!(root.size, 0);
        assert_eq!(root.file_count, 0);
        assert_eq!(root.dir_count, 0);
        assert!(res.child_ids(res.root).is_empty());
        assert_eq!(res.skipped_errors, 0);
    }

    #[test]
    fn aggregates_nested_sizes_sorts_descending_and_reconstructs_paths() {
        let dir = TempDir::new().unwrap();
        let sub_small = dir.path().join("alpha");
        let sub_big = dir.path().join("beta");
        let deep = sub_big.join("deep");
        fs::create_dir_all(&sub_small).unwrap();
        fs::create_dir_all(&deep).unwrap();

        fs::write(dir.path().join("root.txt"), vec![0u8; 50]).unwrap();
        fs::write(sub_small.join("a.bin"), vec![0u8; 100]).unwrap();
        fs::write(sub_big.join("b.bin"), vec![0u8; 200]).unwrap();
        fs::write(deep.join("c.bin"), vec![0u8; 300]).unwrap();

        let res = scan_path(dir.path()).unwrap();
        let root = res.node(res.root);

        assert_eq!(root.size, 650);
        assert_eq!(root.file_count, 4);
        assert_eq!(root.dir_count, 3);

        let top_children = res.children_of(res.root);
        let names_and_sizes: Vec<(&str, u64)> = top_children
            .iter()
            .map(|&(id, n)| (res.name(id), n.size))
            .collect();
        assert_eq!(
            names_and_sizes,
            vec![("beta", 500), ("alpha", 100), ("root.txt", 50)]
        );

        let (beta_id, beta) = top_children[0];
        assert_eq!(beta.parent(), Some(res.root));
        assert_eq!(beta.file_count, 2);
        assert_eq!(beta.dir_count, 1);

        let deep_id = res.child_ids(beta_id)[0] as NodeId;
        let c_id = res.child_ids(deep_id)[0] as NodeId;
        assert_eq!(res.path_of(c_id), deep.join("c.bin"));
        assert_eq!(
            res.rel_path_of(c_id),
            PathBuf::from("beta").join("deep").join("c.bin")
        );
    }

    #[test]
    fn breaks_size_ties_alphabetically() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("z.txt"), b"1234").unwrap();
        fs::write(dir.path().join("a.txt"), b"5678").unwrap();
        fs::write(dir.path().join("m.txt"), b"9012").unwrap();

        let res = scan_path(dir.path()).unwrap();
        let names: Vec<&str> = res
            .child_ids(res.root)
            .iter()
            .map(|&id| res.name(id as NodeId))
            .collect();
        assert_eq!(names, vec!["a.txt", "m.txt", "z.txt"]);
    }

    #[test]
    fn scans_single_file_as_root() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("solo.dat");
        fs::write(&file, vec![1u8; 42]).unwrap();

        let res = scan_path(&file).unwrap();
        let root = res.node(res.root);
        assert!(!root.is_dir());
        assert_eq!(res.name(res.root), "solo.dat");
        assert_eq!(res.path_of(res.root), file);
        assert_eq!(root.size, 42);
        assert_eq!(root.file_count, 1);
        assert_eq!(root.dir_count, 0);
    }

    #[test]
    fn returns_error_for_nonexistent_path() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("does_not_exist");
        let err = scan_path(&missing).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn formats_human_readable_sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(1024 * 1024 * 5), "5.0 MB");
        assert_eq!(format_size(1024 * 1024 * 1024 * 2), "2.0 GB");
    }

    #[test]
    fn rolls_up_recursive_latest_modified_timestamp() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("f.txt"), b"hello").unwrap();

        let res = scan_path(dir.path()).unwrap();
        let sub_id = res.child_ids(res.root)[0] as NodeId;
        let file_id = res.child_ids(sub_id)[0] as NodeId;
        let file_ts = res.node(file_id).modified_secs;
        assert!(
            file_ts > 1_600_000_000,
            "expected real unix timestamp, got {file_ts}"
        );
        assert!(res.node(sub_id).modified_secs >= file_ts);
        assert!(res.node(res.root).modified_secs >= res.node(sub_id).modified_secs);
    }

    #[test]
    fn mark_deleted_updates_ancestors_and_is_idempotent() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("a.bin"), vec![0u8; 300]).unwrap();
        fs::write(sub.join("b.bin"), vec![0u8; 100]).unwrap();
        fs::write(dir.path().join("root.txt"), vec![0u8; 50]).unwrap();

        let mut res = scan_path(dir.path()).unwrap();
        assert_eq!(res.node(res.root).size, 450);

        let sub_id = res
            .active_children_of(res.root)
            .into_iter()
            .find(|&(id, _)| res.name(id) == "sub")
            .unwrap()
            .0;
        let a_id = res
            .active_children_of(sub_id)
            .into_iter()
            .find(|&(id, _)| res.name(id) == "a.bin")
            .unwrap()
            .0;

        res.mark_deleted(a_id);
        res.mark_deleted(a_id);
        assert!(res.node(a_id).is_deleted());
        assert_eq!(res.node(sub_id).size, 100);
        assert_eq!(res.node(sub_id).file_count, 1);
        assert_eq!(res.node(res.root).size, 150);
        assert_eq!(res.node(res.root).file_count, 2);

        res.mark_deleted(sub_id);
        assert!(res.node(sub_id).is_deleted());
        assert_eq!(res.node(res.root).size, 50);
        assert_eq!(res.node(res.root).file_count, 1);
        assert_eq!(res.node(res.root).dir_count, 0);
        assert_eq!(res.active_children_of(res.root).len(), 1);
    }

    #[test]
    fn scan_path_with_progress_honors_cancellation() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.txt"), b"abc").unwrap();

        let progress = ScanProgress::new();
        progress.cancel();
        let res = scan_path_with_progress(dir.path(), &progress).unwrap();
        assert!(res.is_none());
    }

    #[test]
    fn formats_unix_timestamps_and_parses_extensions() {
        assert_eq!(format_timestamp(0), "-");
        assert_eq!(format_timestamp(1_704_067_200), "2024-01-01 00:00");
        assert_eq!(file_extension("archive.tar.gz"), "gz");
        assert_eq!(file_extension("VIDEO.MP4"), "MP4");
        assert_eq!(file_extension(".gitignore"), "");
        assert_eq!(file_extension("Makefile"), "");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn normalizes_forward_slashes_in_root_path_on_windows() {
        let dir = TempDir::new().unwrap();
        let slash_path = dir.path().to_string_lossy().replace('\\', "/");
        let res = scan_path(&slash_path).unwrap();
        assert!(
            !res.root_path.to_string_lossy().contains('/'),
            "expected backslashes on Windows, got {}",
            res.root_path.display()
        );
    }

    #[test]
    fn rescan_subtree_refreshes_only_target_folder_and_updates_ancestors() {
        let dir = TempDir::new().unwrap();
        let sub_a = dir.path().join("a");
        let sub_b = dir.path().join("b");
        fs::create_dir_all(&sub_a).unwrap();
        fs::create_dir_all(&sub_b).unwrap();
        fs::write(sub_a.join("old.bin"), vec![0u8; 100]).unwrap();
        fs::write(sub_b.join("keep.bin"), vec![0u8; 200]).unwrap();

        let mut scan = scan_path(dir.path()).unwrap();
        assert_eq!(scan.node(scan.root).size, 300);

        let a_id = scan
            .active_children_of(scan.root)
            .into_iter()
            .find(|&(id, _)| scan.name(id) == "a")
            .unwrap()
            .0;

        // Mutate disk only inside `a`
        fs::remove_file(sub_a.join("old.bin")).unwrap();
        fs::write(sub_a.join("new1.bin"), vec![0u8; 400]).unwrap();
        fs::write(sub_a.join("new2.bin"), vec![0u8; 150]).unwrap();

        scan.rescan_subtree(a_id).unwrap();
        assert_eq!(scan.node(a_id).size, 550);
        assert_eq!(scan.node(a_id).file_count, 2);
        assert_eq!(scan.node(scan.root).size, 750);
        assert_eq!(scan.node(scan.root).file_count, 3);
        let top_first = scan.active_children_of(scan.root)[0].0;
        assert_eq!(scan.name(top_first), "a"); // re-sorted ahead of `b` (200)
    }
}
