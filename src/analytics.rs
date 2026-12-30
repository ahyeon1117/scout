use crate::scanner::{file_extension, format_size, format_timestamp, NodeId, ScanResult};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionStat {
    pub ext: String,
    pub total_size: u64,
    pub file_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect2D {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TreemapTile {
    pub node_id: Option<NodeId>,
    pub label: String,
    pub size: u64,
    pub share: f32,
    pub rect: Rect2D,
    pub is_dir: bool,
    pub depth: u8,
    pub has_inner: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub hash_hex: String,
    pub file_size: u64,
    pub wasted_bytes: u64,
    pub nodes: Vec<NodeId>,
}

pub struct DupProgress {
    /// 0 = idle, 1 = size grouping, 2 = 8KB quick fingerprint, 3 = full SHA-256
    pub stage: AtomicU8,
    pub candidates: AtomicU64,
    pub hashed: AtomicU64,
    pub cancel: AtomicBool,
}

impl DupProgress {
    pub fn new() -> Self {
        Self {
            stage: AtomicU8::new(0),
            candidates: AtomicU64::new(0),
            hashed: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

impl Default for DupProgress {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeBucket {
    Under30d,
    Months1To6,
    Months6To12,
    Years1To2,
    Over2Years,
}

impl AgeBucket {
    pub fn label(self) -> &'static str {
        match self {
            AgeBucket::Under30d => "30일 이내",
            AgeBucket::Months1To6 => "1~6개월",
            AgeBucket::Months6To12 => "6~12개월",
            AgeBucket::Years1To2 => "1~2년",
            AgeBucket::Over2Years => "2년 이상",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgeBucketStat {
    pub bucket: AgeBucket,
    pub total_size: u64,
    pub file_count: u32,
    pub top_files: Vec<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateKeepPolicy {
    ShortestPath,
    Newest,
    Oldest,
}

impl DuplicateKeepPolicy {
    pub fn label(self) -> &'static str {
        match self {
            DuplicateKeepPolicy::ShortestPath => "가장 짧은 경로 유지",
            DuplicateKeepPolicy::Newest => "가장 최신 파일 유지",
            DuplicateKeepPolicy::Oldest => "가장 오래된 파일 유지",
        }
    }
}

/// Returns the set of duplicate node IDs to delete while keeping exactly 1 file per group
/// according to `policy`.
pub fn select_duplicates_to_delete(
    scan: &ScanResult,
    groups: &[DuplicateGroup],
    policy: DuplicateKeepPolicy,
) -> std::collections::HashSet<NodeId> {
    let mut to_delete = std::collections::HashSet::new();
    for grp in groups {
        if grp.nodes.len() < 2 {
            continue;
        }
        let keep_idx = match policy {
            DuplicateKeepPolicy::ShortestPath => grp
                .nodes
                .iter()
                .enumerate()
                .min_by_key(|&(_, &id)| (scan.rel_path_of(id).as_os_str().len(), scan.path_of(id)))
                .map(|(i, _)| i)
                .unwrap_or(0),
            DuplicateKeepPolicy::Newest => grp
                .nodes
                .iter()
                .enumerate()
                .max_by_key(|&(_, &id)| scan.node(id).modified_secs)
                .map(|(i, _)| i)
                .unwrap_or(0),
            DuplicateKeepPolicy::Oldest => grp
                .nodes
                .iter()
                .enumerate()
                .min_by_key(|&(_, &id)| {
                    let ts = scan.node(id).modified_secs;
                    if ts == 0 { u32::MAX } else { ts }
                })
                .map(|(i, _)| i)
                .unwrap_or(0),
        };
        for (i, &id) in grp.nodes.iter().enumerate() {
            if i != keep_idx {
                to_delete.insert(id);
            }
        }
    }
    to_delete
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupTarget {
    pub node_id: NodeId,
    pub category: &'static str,
    pub size: u64,
    pub file_count: u32,
    pub is_dir: bool,
}

pub fn top_files(scan: &ScanResult, scope: NodeId, limit: usize) -> Vec<NodeId> {
    if limit == 0 || scope >= scan.nodes.len() || scan.node(scope).is_deleted() {
        return Vec::new();
    }
    let mut heap: BinaryHeap<Reverse<(u64, NodeId)>> = BinaryHeap::with_capacity(limit + 1);
    let mut stack = vec![scope];

    while let Some(cur) = stack.pop() {
        let node = scan.node(cur);
        if node.is_deleted() {
            continue;
        }
        if node.is_dir() {
            for &cid in scan.child_ids(cur) {
                let cid = cid as NodeId;
                if !scan.node(cid).is_deleted() {
                    stack.push(cid);
                }
            }
        } else {
            let entry = Reverse((node.size, cur));
            if heap.len() < limit {
                heap.push(entry);
            } else if let Some(&Reverse((min_sz, _))) = heap.peek() {
                if node.size > min_sz {
                    heap.pop();
                    heap.push(entry);
                }
            }
        }
    }

    let mut result: Vec<NodeId> = heap.into_iter().map(|Reverse((_, id))| id).collect();
    result.sort_unstable_by(|&a, &b| {
        scan.node(b)
            .size
            .cmp(&scan.node(a).size)
            .then_with(|| scan.name(a).cmp(scan.name(b)))
    });
    result
}

pub fn extension_stats(scan: &ScanResult, scope: NodeId) -> Vec<ExtensionStat> {
    if scope >= scan.nodes.len() || scan.node(scope).is_deleted() {
        return Vec::new();
    }
    let mut map: HashMap<String, (u64, u32)> = HashMap::new();
    let mut stack = vec![scope];

    while let Some(cur) = stack.pop() {
        let node = scan.node(cur);
        if node.is_deleted() {
            continue;
        }
        if node.is_dir() {
            for &cid in scan.child_ids(cur) {
                let cid = cid as NodeId;
                if !scan.node(cid).is_deleted() {
                    stack.push(cid);
                }
            }
        } else {
            let raw_ext = file_extension(scan.name(cur));
            if raw_ext.is_ascii() && raw_ext.len() <= 32 {
                let mut buf = [0u8; 32];
                for (dst, &b) in buf.iter_mut().zip(raw_ext.as_bytes()) {
                    *dst = b.to_ascii_lowercase();
                }
                let key = std::str::from_utf8(&buf[..raw_ext.len()]).unwrap_or("");
                if let Some(entry) = map.get_mut(key) {
                    entry.0 = entry.0.saturating_add(node.size);
                    entry.1 = entry.1.saturating_add(1);
                } else {
                    map.insert(key.to_owned(), (node.size, 1));
                }
            } else {
                let ext = raw_ext.to_lowercase();
                let entry = map.entry(ext).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(node.size);
                entry.1 = entry.1.saturating_add(1);
            }
        }
    }

    let mut stats: Vec<ExtensionStat> = map
        .into_iter()
        .map(|(ext, (total_size, file_count))| ExtensionStat {
            ext,
            total_size,
            file_count,
        })
        .collect();
    stats.sort_unstable_by(|a, b| {
        b.total_size
            .cmp(&a.total_size)
            .then_with(|| b.file_count.cmp(&a.file_count))
            .then_with(|| a.ext.cmp(&b.ext))
    });
    stats
}

struct LayoutItem {
    node_id: Option<NodeId>,
    label: String,
    size: u64,
    area: f64,
    is_dir: bool,
}

pub fn treemap_layout(
    scan: &ScanResult,
    dir_id: NodeId,
    bounds: Rect2D,
    max_tiles: usize,
) -> Vec<TreemapTile> {
    if dir_id >= scan.nodes.len()
        || scan.node(dir_id).is_deleted()
        || max_tiles == 0
        || !bounds.w.is_finite()
        || !bounds.h.is_finite()
        || bounds.w <= 0.5
        || bounds.h <= 0.5
    {
        return Vec::new();
    }

    let mut raw: Vec<(Option<NodeId>, String, u64, bool)> = scan
        .active_children_of(dir_id)
        .into_iter()
        .filter(|(_, n)| n.size > 0)
        .map(|(id, n)| (Some(id), scan.name(id).to_string(), n.size, n.is_dir()))
        .collect();

    if raw.is_empty() {
        return Vec::new();
    }

    // Ensure descending order by size for optimal squarified aspect ratios.
    raw.sort_unstable_by(|a, b| b.2.cmp(&a.2));

    if raw.len() > max_tiles && max_tiles >= 2 {
        let rest = raw.split_off(max_tiles - 1);
        let rest_count = rest.len();
        let rest_size: u64 = rest.iter().map(|x| x.2).sum();
        if rest_size > 0 {
            raw.push((None, format!("기타 ({rest_count}개 항목)"), rest_size, false));
        }
    } else if raw.len() > max_tiles {
        raw.truncate(max_tiles);
    }

    let total_size: u64 = raw.iter().map(|x| x.2).sum();
    if total_size == 0 {
        return Vec::new();
    }

    let total_area = bounds.w as f64 * bounds.h as f64;
    let items: Vec<LayoutItem> = raw
        .into_iter()
        .map(|(node_id, label, size, is_dir)| LayoutItem {
            node_id,
            label,
            size,
            area: (size as f64 / total_size as f64) * total_area,
            is_dir,
        })
        .collect();

    let mut out = Vec::with_capacity(items.len());
    let mut rx = bounds.x as f64;
    let mut ry = bounds.y as f64;
    let mut rw = bounds.w as f64;
    let mut rh = bounds.h as f64;

    let mut idx = 0usize;
    while idx < items.len() && rw > 0.0 && rh > 0.0 {
        let short_side = rw.min(rh);
        let mut row_end = idx + 1;
        let mut row_sum = items[idx].area;
        let mut best_worst = worst_aspect(&items[idx..row_end], row_sum, short_side);

        while row_end < items.len() {
            let next_sum = row_sum + items[row_end].area;
            let next_worst = worst_aspect(&items[idx..row_end + 1], next_sum, short_side);
            if next_worst <= best_worst {
                row_end += 1;
                row_sum = next_sum;
                best_worst = next_worst;
            } else {
                break;
            }
        }

        let row = &items[idx..row_end];
        if rw >= rh {
            let strip_w = if rh > 0.0 { (row_sum / rh).min(rw) } else { 0.0 };
            let mut cur_y = ry;
            for item in row {
                let tile_h = if strip_w > 0.0 {
                    (item.area / strip_w).min((ry + rh - cur_y).max(0.0))
                } else {
                    0.0
                };
                out.push(TreemapTile {
                    node_id: item.node_id,
                    label: item.label.clone(),
                    size: item.size,
                    share: (item.size as f64 / total_size as f64) as f32,
                    rect: Rect2D {
                        x: rx as f32,
                        y: cur_y as f32,
                        w: strip_w as f32,
                        h: tile_h as f32,
                    },
                    is_dir: item.is_dir,
                    depth: 0,
                    has_inner: false,
                });
                cur_y += tile_h;
            }
            rx += strip_w;
            rw = (rw - strip_w).max(0.0);
        } else {
            let strip_h = if rw > 0.0 { (row_sum / rw).min(rh) } else { 0.0 };
            let mut cur_x = rx;
            for item in row {
                let tile_w = if strip_h > 0.0 {
                    (item.area / strip_h).min((rx + rw - cur_x).max(0.0))
                } else {
                    0.0
                };
                out.push(TreemapTile {
                    node_id: item.node_id,
                    label: item.label.clone(),
                    size: item.size,
                    share: (item.size as f64 / total_size as f64) as f32,
                    rect: Rect2D {
                        x: cur_x as f32,
                        y: ry as f32,
                        w: tile_w as f32,
                        h: strip_h as f32,
                    },
                    is_dir: item.is_dir,
                    depth: 0,
                    has_inner: false,
                });
                cur_x += tile_w;
            }
            ry += strip_h;
            rh = (rh - strip_h).max(0.0);
        }

        idx = row_end;
    }

    out
}

/// Produces a 2-level nested treemap: top-level children of `dir_id` plus inner tiles
/// inside large directory blocks for WizTree/TreeSize-style hierarchical density.
pub fn nested_treemap_layout(
    scan: &ScanResult,
    dir_id: NodeId,
    bounds: Rect2D,
    max_top: usize,
    max_inner: usize,
) -> Vec<TreemapTile> {
    let mut top_tiles = treemap_layout(scan, dir_id, bounds, max_top);
    let mut inner_all = Vec::new();

    for tile in &mut top_tiles {
        let Some(nid) = tile.node_id else {
            continue;
        };
        if !tile.is_dir || tile.rect.w < 104.0 || tile.rect.h < 68.0 {
            continue;
        }
        let header_h = 19.0;
        let inner_bounds = Rect2D {
            x: tile.rect.x + 3.0,
            y: tile.rect.y + header_h,
            w: (tile.rect.w - 6.0).max(0.0),
            h: (tile.rect.h - header_h - 3.0).max(0.0),
        };
        let mut children_tiles = treemap_layout(scan, nid, inner_bounds, max_inner);
        if !children_tiles.is_empty() {
            tile.has_inner = true;
            for ct in &mut children_tiles {
                ct.depth = 1;
            }
            inner_all.extend(children_tiles);
        }
    }

    top_tiles.extend(inner_all);
    top_tiles
}

/// 3-stage parallel duplicate file detector: exact size -> 8KB edge hash -> full SHA-256.
pub fn find_duplicates(
    scan: &ScanResult,
    scope: NodeId,
    min_size: u64,
    progress: &DupProgress,
) -> Option<Vec<DuplicateGroup>> {
    let mut all = Vec::new();
    let completed = find_duplicates_streaming(scan, scope, min_size, progress, |mut batch| {
        all.append(&mut batch);
    });
    if !completed {
        return None;
    }
    all.sort_unstable_by(|a, b| {
        b.wasted_bytes
            .cmp(&a.wasted_bytes)
            .then_with(|| b.file_size.cmp(&a.file_size))
    });
    Some(all)
}

/// 3-stage duplicate finder that streams verified `DuplicateGroup` batches as they finish,
/// prioritized by largest potential space savings first, and skips NTFS hardlink aliases.
/// Returns `true` if completed normally or `false` if cancelled.
pub fn find_duplicates_streaming<F>(
    scan: &ScanResult,
    scope: NodeId,
    min_size: u64,
    progress: &DupProgress,
    mut on_batch: F,
) -> bool
where
    F: FnMut(Vec<DuplicateGroup>),
{
    if scope >= scan.nodes.len() || scan.node(scope).is_deleted() {
        return true;
    }
    let effective_min = min_size.max(1);
    progress.stage.store(1, Ordering::Relaxed);
    progress.candidates.store(0, Ordering::Relaxed);
    progress.hashed.store(0, Ordering::Relaxed);

    // Stage 1: Group non-deleted files by exact byte size (zero disk I/O).
    let mut by_size: HashMap<u64, Vec<NodeId>> = HashMap::new();
    let mut stack = vec![scope];
    while let Some(cur) = stack.pop() {
        if progress.is_cancelled() {
            return false;
        }
        let node = scan.node(cur);
        if node.is_deleted() {
            continue;
        }
        if node.is_dir() {
            for &cid in scan.child_ids(cur) {
                let cid = cid as NodeId;
                if !scan.node(cid).is_deleted() {
                    stack.push(cid);
                }
            }
        } else if node.size >= effective_min {
            by_size.entry(node.size).or_default().push(cur);
        }
    }

    let size_candidates: Vec<(u64, NodeId)> = by_size
        .into_iter()
        .filter(|(_, ids)| ids.len() >= 2)
        .flat_map(|(sz, ids)| ids.into_iter().map(move |id| (sz, id)))
        .collect();

    if size_candidates.is_empty() {
        return true;
    }

    // Stage 2: Parallel 8KB head+tail quick fingerprint + hardlink identity check.
    progress.stage.store(2, Ordering::Relaxed);
    progress
        .candidates
        .store(size_candidates.len() as u64, Ordering::Relaxed);
    progress.hashed.store(0, Ordering::Relaxed);

    let quick_hashed: Vec<((u64, [u8; 32]), Option<(u64, u64)>, NodeId)> = size_candidates
        .into_par_iter()
        .filter_map(|(sz, id)| {
            if progress.is_cancelled() {
                return None;
            }
            let path = scan.path_of(id);
            let res = quick_hash_file(&path, sz).ok();
            progress.hashed.fetch_add(1, Ordering::Relaxed);
            let (h, phys_id) = res?;
            Some(((sz, h), phys_id, id))
        })
        .collect();

    if progress.is_cancelled() {
        return false;
    }

    let mut by_quick: HashMap<(u64, [u8; 32]), Vec<(Option<(u64, u64)>, NodeId)>> = HashMap::new();
    for (key, phys_id, id) in quick_hashed {
        by_quick.entry(key).or_default().push((phys_id, id));
    }

    // Deduplicate hardlinks pointing to the same physical file on disk (e.g. WinSxS),
    // then sort remaining buckets by largest potential wasted space first.
    let mut candidate_buckets: Vec<(u64, u64, Vec<NodeId>)> = by_quick
        .into_iter()
        .filter_map(|((sz, _), entries)| {
            let mut seen_phys: HashSet<(u64, u64)> = HashSet::new();
            let mut unique_ids = Vec::with_capacity(entries.len());
            for (phys, id) in entries {
                if let Some(pk) = phys {
                    if !seen_phys.insert(pk) {
                        continue;
                    }
                }
                unique_ids.push(id);
            }
            if unique_ids.len() >= 2 {
                let potential_waste = sz.saturating_mul((unique_ids.len() - 1) as u64);
                Some((potential_waste, sz, unique_ids))
            } else {
                None
            }
        })
        .collect();

    candidate_buckets.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let total_full_files: u64 = candidate_buckets.iter().map(|b| b.2.len() as u64).sum();
    progress.stage.store(3, Ordering::Relaxed);
    progress
        .candidates
        .store(total_full_files, Ordering::Relaxed);
    progress.hashed.store(0, Ordering::Relaxed);

    // Stage 3: Stream full SHA-256 verification chunk-by-chunk (largest savings first).
    const BUCKETS_PER_BATCH: usize = 24;
    for chunk in candidate_buckets.chunks(BUCKETS_PER_BATCH) {
        if progress.is_cancelled() {
            return false;
        }
        let flat_chunk: Vec<(u64, NodeId)> = chunk
            .iter()
            .flat_map(|(_, sz, ids)| ids.iter().map(move |&id| (*sz, id)))
            .collect();

        let full_hashed: Vec<((u64, [u8; 32]), NodeId)> = flat_chunk
            .into_par_iter()
            .filter_map(|(sz, id)| {
                if progress.is_cancelled() {
                    return None;
                }
                let path = scan.path_of(id);
                let h = full_hash_file(&path, &progress.cancel).ok()?;
                progress.hashed.fetch_add(1, Ordering::Relaxed);
                Some(((sz, h), id))
            })
            .collect();

        if progress.is_cancelled() {
            return false;
        }

        let mut by_full: HashMap<(u64, [u8; 32]), Vec<NodeId>> = HashMap::new();
        for (key, id) in full_hashed {
            by_full.entry(key).or_default().push(id);
        }

        let mut batch_groups: Vec<DuplicateGroup> = by_full
            .into_iter()
            .filter(|(_, ids)| ids.len() >= 2)
            .map(|((sz, digest), mut nodes)| {
                nodes.sort_by(|&a, &b| scan.path_of(a).cmp(&scan.path_of(b)));
                let wasted_bytes = sz.saturating_mul((nodes.len() - 1) as u64);
                let hash_hex = digest
                    .iter()
                    .take(8)
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                DuplicateGroup {
                    hash_hex,
                    file_size: sz,
                    wasted_bytes,
                    nodes,
                }
            })
            .collect();

        if !batch_groups.is_empty() {
            batch_groups.sort_unstable_by(|a, b| {
                b.wasted_bytes
                    .cmp(&a.wasted_bytes)
                    .then_with(|| b.file_size.cmp(&a.file_size))
            });
            on_batch(batch_groups);
        }
    }

    true
}

#[cfg(target_os = "windows")]
fn physical_file_key(file: &File) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
    if ok != 0 {
        let idx = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
        Some((info.dwVolumeSerialNumber as u64, idx))
    } else {
        None
    }
}

#[cfg(unix)]
fn physical_file_key(file: &File) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    file.metadata().ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(not(any(target_os = "windows", unix)))]
fn physical_file_key(_file: &File) -> Option<(u64, u64)> {
    None
}

fn quick_hash_file(path: &std::path::Path, size: u64) -> io::Result<([u8; 32], Option<(u64, u64)>)> {
    let mut f = File::open(path)?;
    let phys_key = physical_file_key(&f);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 4096];
    let n = f.read(&mut buf)?;
    hasher.update(&buf[..n]);
    if size > 8192 {
        f.seek(SeekFrom::End(-4096))?;
        let n2 = f.read(&mut buf)?;
        hasher.update(&buf[..n2]);
    }
    Ok((hasher.finalize().into(), phys_key))
}

fn full_hash_file(path: &std::path::Path, cancel: &AtomicBool) -> io::Result<[u8; 32]> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

/// Groups non-deleted files under `scope` into 5 age buckets relative to `now_secs`.
pub fn file_age_buckets(scan: &ScanResult, scope: NodeId, now_secs: u32) -> Vec<AgeBucketStat> {
    const DAY: u32 = 86_400;
    let buckets = [
        AgeBucket::Under30d,
        AgeBucket::Months1To6,
        AgeBucket::Months6To12,
        AgeBucket::Years1To2,
        AgeBucket::Over2Years,
    ];
    let mut totals = [0u64; 5];
    let mut counts = [0u32; 5];
    let mut heaps: [BinaryHeap<Reverse<(u64, NodeId)>>; 5] = Default::default();

    if scope < scan.nodes.len() && !scan.node(scope).is_deleted() {
        let mut stack = vec![scope];
        while let Some(cur) = stack.pop() {
            let node = scan.node(cur);
            if node.is_deleted() {
                continue;
            }
            if node.is_dir() {
                for &cid in scan.child_ids(cur) {
                    let cid = cid as NodeId;
                    if !scan.node(cid).is_deleted() {
                        stack.push(cid);
                    }
                }
            } else {
                let age = now_secs.saturating_sub(node.modified_secs);
                let idx = if node.modified_secs == 0 || age >= 730 * DAY {
                    4
                } else if age >= 365 * DAY {
                    3
                } else if age >= 180 * DAY {
                    2
                } else if age >= 30 * DAY {
                    1
                } else {
                    0
                };
                totals[idx] = totals[idx].saturating_add(node.size);
                counts[idx] = counts[idx].saturating_add(1);
                let entry = Reverse((node.size, cur));
                if heaps[idx].len() < 50 {
                    heaps[idx].push(entry);
                } else if let Some(&Reverse((min_sz, _))) = heaps[idx].peek() {
                    if node.size > min_sz {
                        heaps[idx].pop();
                        heaps[idx].push(entry);
                    }
                }
            }
        }
    }

    buckets
        .into_iter()
        .enumerate()
        .map(|(i, bucket)| {
            let mut top: Vec<NodeId> = std::mem::take(&mut heaps[i])
                .into_iter()
                .map(|Reverse((_, id))| id)
                .collect();
            top.sort_unstable_by(|&a, &b| scan.node(b).size.cmp(&scan.node(a).size));
            AgeBucketStat {
                bucket,
                total_size: totals[i],
                file_count: counts[i],
                top_files: top,
            }
        })
        .collect()
}

/// Instant zero-I/O scan over the arena to find regenerable dev/build/cache directories,
/// large VM/disk images (>= 500 MB), and large Downloads installers (>= 50 MB).
pub fn find_cleanup_targets(scan: &ScanResult, scope: NodeId) -> Vec<CleanupTarget> {
    if scope >= scan.nodes.len() || scan.node(scope).is_deleted() {
        return Vec::new();
    }
    const MB: u64 = 1024 * 1024;
    let mut out = Vec::new();
    let mut stack = vec![(scope, false)]; // (node_id, inside_downloads)

    while let Some((cur, in_downloads)) = stack.pop() {
        let node = scan.node(cur);
        if node.is_deleted() {
            continue;
        }
        if node.is_dir() {
            if cur != scope && node.size > 0 {
                if let Some(cat) = classify_cleanup_dir(scan, cur, node.size) {
                    out.push(CleanupTarget {
                        node_id: cur,
                        category: cat,
                        size: node.size,
                        file_count: node.file_count,
                        is_dir: true,
                    });
                    // Do not descend into matched junk dir so nested node_modules aren't double-counted.
                    continue;
                }
            }
            let next_dl = in_downloads || scan.name(cur).eq_ignore_ascii_case("Downloads");
            for &cid in scan.child_ids(cur) {
                let cid = cid as NodeId;
                if !scan.node(cid).is_deleted() {
                    stack.push((cid, next_dl));
                }
            }
        } else {
            let ext = file_extension(scan.name(cur));
            if node.size >= 500 * MB
                && (ext.eq_ignore_ascii_case("vhdx")
                    || ext.eq_ignore_ascii_case("vhd")
                    || ext.eq_ignore_ascii_case("iso")
                    || ext.eq_ignore_ascii_case("vmdk"))
            {
                out.push(CleanupTarget {
                    node_id: cur,
                    category: "가상 디스크/ISO 이미지",
                    size: node.size,
                    file_count: 1,
                    is_dir: false,
                });
            } else if in_downloads
                && node.size >= 50 * MB
                && (ext.eq_ignore_ascii_case("exe")
                    || ext.eq_ignore_ascii_case("msi")
                    || ext.eq_ignore_ascii_case("zip")
                    || ext.eq_ignore_ascii_case("7z"))
            {
                out.push(CleanupTarget {
                    node_id: cur,
                    category: "다운로드 설치파일/압축",
                    size: node.size,
                    file_count: 1,
                    is_dir: false,
                });
            }
        }
    }

    out.sort_unstable_by(|a, b| b.size.cmp(&a.size));
    out
}

fn classify_cleanup_dir(scan: &ScanResult, id: NodeId, size: u64) -> Option<&'static str> {
    const MB: u64 = 1024 * 1024;
    let name = scan.name(id);
    if name.eq_ignore_ascii_case("node_modules") {
        return Some("Node.js 패키지");
    }
    if name.eq_ignore_ascii_case(".venv")
        || name.eq_ignore_ascii_case("__pycache__")
        || name.eq_ignore_ascii_case(".pytest_cache")
        || name.eq_ignore_ascii_case(".mypy_cache")
    {
        return Some("Python 가상환경/캐시");
    }
    if name.eq_ignore_ascii_case(".next")
        || name.eq_ignore_ascii_case(".nuxt")
        || name.eq_ignore_ascii_case(".turbo")
        || name.eq_ignore_ascii_case(".parcel-cache")
        || name.eq_ignore_ascii_case(".vite")
    {
        return Some("프론트엔드 빌드 캐시");
    }
    if name.eq_ignore_ascii_case(".gradle") {
        return Some("Gradle 빌드 캐시");
    }
    if name.eq_ignore_ascii_case("CrashDumps")
        || name.eq_ignore_ascii_case("Code Cache")
        || name.eq_ignore_ascii_case("GPUCache")
        || name.eq_ignore_ascii_case("DawnCache")
        || name.eq_ignore_ascii_case("ShaderCache")
    {
        return Some("앱/GPU 캐시");
    }
    if (name.eq_ignore_ascii_case("Temp") || name.eq_ignore_ascii_case(".cache"))
        && size >= 10 * MB
    {
        return Some("임시/캐시 폴더");
    }
    if name.eq_ignore_ascii_case("target") && has_sibling(scan, id, &["Cargo.toml", "pom.xml"]) {
        return Some("Rust/Maven 빌드 (target)");
    }
    if name.eq_ignore_ascii_case("dist") && has_sibling(scan, id, &["package.json"]) {
        return Some("JS/TS 빌드 (dist)");
    }
    None
}

fn has_sibling(scan: &ScanResult, id: NodeId, candidates: &[&str]) -> bool {
    let Some(parent) = scan.node(id).parent() else {
        return false;
    };
    scan.child_ids(parent).iter().any(|&cid| {
        let cid = cid as NodeId;
        !scan.node(cid).is_deleted()
            && candidates
                .iter()
                .any(|want| scan.name(cid).eq_ignore_ascii_case(want))
    })
}

fn worst_aspect(row: &[LayoutItem], row_sum: f64, short_side: f64) -> f64 {
    if row.is_empty() || row_sum <= 0.0 || short_side <= 0.0 {
        return f64::INFINITY;
    }
    let s2 = short_side * short_side;
    let sum2 = row_sum * row_sum;
    let mut worst = 0.0f64;
    for item in row {
        if item.area <= 0.0 {
            continue;
        }
        let r1 = (s2 * item.area) / sum2;
        let r2 = sum2 / (s2 * item.area);
        worst = worst.max(r1.max(r2));
    }
    worst
}

pub fn export_csv<W: io::Write>(
    scan: &ScanResult,
    scope: NodeId,
    writer: &mut W,
) -> io::Result<u64> {
    if scope >= scan.nodes.len() || scan.node(scope).is_deleted() {
        return Ok(0);
    }
    writeln!(
        writer,
        "Type,Name,Path,SizeBytes,SizeHuman,Files,Dirs,Modified"
    )?;
    let mut count = 0u64;
    let mut stack = vec![scope];

    while let Some(cur) = stack.pop() {
        let node = scan.node(cur);
        if node.is_deleted() {
            continue;
        }
        let kind = if node.is_dir() { "DIR" } else { "FILE" };
        let name = scan.name(cur);
        let path = scan.path_of(cur).to_string_lossy().into_owned();
        let human = format_size(node.size);
        let modified = format_timestamp(node.modified_secs);

        writeln!(
            writer,
            "{},{},{},{},{},{},{},{}",
            kind,
            csv_escape(name),
            csv_escape(&path),
            node.size,
            csv_escape(&human),
            node.file_count,
            node.dir_count,
            csv_escape(&modified),
        )?;
        count += 1;

        if node.is_dir() {
            // Push in reverse so DFS writes children in size-descending order.
            for &cid in scan.child_ids(cur).iter().rev() {
                let cid = cid as NodeId;
                if !scan.node(cid).is_deleted() {
                    stack.push(cid);
                }
            }
        }
    }
    writer.flush()?;
    Ok(count)
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::scan_path;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn top_files_returns_largest_non_deleted_files_in_scope() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("a")).unwrap();
        fs::write(dir.path().join("a/big.bin"), vec![0u8; 500]).unwrap();
        fs::write(dir.path().join("a/mid.bin"), vec![0u8; 250]).unwrap();
        fs::write(dir.path().join("small.txt"), vec![0u8; 50]).unwrap();

        let mut scan = scan_path(dir.path()).unwrap();
        let top = top_files(&scan, scan.root, 2);
        let names: Vec<&str> = top.iter().map(|&id| scan.name(id)).collect();
        assert_eq!(names, vec!["big.bin", "mid.bin"]);

        scan.mark_deleted(top[0]);
        let top_after = top_files(&scan, scan.root, 2);
        let names_after: Vec<&str> = top_after.iter().map(|&id| scan.name(id)).collect();
        assert_eq!(names_after, vec!["mid.bin", "small.txt"]);
    }

    #[test]
    fn extension_stats_aggregates_lowercase_and_handles_dotfiles() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("A.TXT"), vec![0u8; 100]).unwrap();
        fs::write(dir.path().join("b.txt"), vec![0u8; 200]).unwrap();
        fs::write(dir.path().join("movie.MP4"), vec![0u8; 500]).unwrap();
        fs::write(dir.path().join(".gitignore"), vec![0u8; 30]).unwrap();

        let scan = scan_path(dir.path()).unwrap();
        let stats = extension_stats(&scan, scan.root);
        assert_eq!(
            stats,
            vec![
                ExtensionStat {
                    ext: "mp4".to_string(),
                    total_size: 500,
                    file_count: 1,
                },
                ExtensionStat {
                    ext: "txt".to_string(),
                    total_size: 300,
                    file_count: 2,
                },
                ExtensionStat {
                    ext: String::new(),
                    total_size: 30,
                    file_count: 1,
                },
            ]
        );
    }

    #[test]
    fn treemap_layout_covers_bounds_and_groups_overflow_tail() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("f1.bin"), vec![0u8; 600]).unwrap();
        fs::write(dir.path().join("f2.bin"), vec![0u8; 250]).unwrap();
        fs::write(dir.path().join("f3.bin"), vec![0u8; 100]).unwrap();
        fs::write(dir.path().join("f4.bin"), vec![0u8; 50]).unwrap();

        let scan = scan_path(dir.path()).unwrap();
        let bounds = Rect2D {
            x: 10.0,
            y: 20.0,
            w: 400.0,
            h: 200.0,
        };
        let tiles = treemap_layout(&scan, scan.root, bounds, 3);
        assert_eq!(tiles.len(), 3);
        assert!(tiles[0].node_id.is_some());
        assert!(tiles[1].node_id.is_some());
        assert!(tiles[2].node_id.is_none());
        assert_eq!(tiles[2].size, 150);

        let total_area: f32 = tiles.iter().map(|t| t.rect.w * t.rect.h).sum();
        let expected_area = bounds.w * bounds.h;
        assert!((total_area - expected_area).abs() < expected_area * 0.01);
        for t in &tiles {
            assert!(t.rect.x.is_finite() && t.rect.y.is_finite());
            assert!(t.rect.w >= 0.0 && t.rect.h >= 0.0);
            assert!(t.rect.x >= bounds.x - 0.1 && t.rect.y >= bounds.y - 0.1);
            assert!(t.rect.x + t.rect.w <= bounds.x + bounds.w + 0.5);
            assert!(t.rect.y + t.rect.h <= bounds.y + bounds.h + 0.5);
        }
    }

    #[test]
    fn treemap_layout_handles_empty_or_zero_size_dirs() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("empty.txt"), b"").unwrap();
        let scan = scan_path(dir.path()).unwrap();
        let bounds = Rect2D {
            x: 0.0,
            y: 0.0,
            w: 300.0,
            h: 200.0,
        };
        assert!(treemap_layout(&scan, scan.root, bounds, 60).is_empty());
    }

    #[test]
    fn export_csv_escapes_quotes_commas_and_skips_deleted() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a,b.txt"), b"1234").unwrap();
        fs::write(dir.path().join("drop.txt"), b"9999").unwrap();

        let mut scan = scan_path(dir.path()).unwrap();
        let drop_id = scan
            .active_children_of(scan.root)
            .into_iter()
            .find(|&(id, _)| scan.name(id) == "drop.txt")
            .unwrap()
            .0;
        scan.mark_deleted(drop_id);

        let mut buf = Vec::new();
        let count = export_csv(&scan, scan.root, &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert_eq!(count, 2); // root + a,b.txt
        assert!(text.starts_with("Type,Name,Path,SizeBytes,SizeHuman,Files,Dirs,Modified\n"));
        assert!(text.contains("\"a,b.txt\""));
        assert!(!text.contains("drop.txt"));
    }

    #[test]
    fn find_duplicates_groups_identical_files_and_skips_unique() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("a")).unwrap();
        fs::create_dir_all(dir.path().join("b")).unwrap();
        let payload = vec![42u8; 16_384];
        fs::write(dir.path().join("a/dup1.bin"), &payload).unwrap();
        fs::write(dir.path().join("b/dup2.bin"), &payload).unwrap();
        fs::write(dir.path().join("b/diff.bin"), vec![99u8; 16_384]).unwrap();

        let scan = scan_path(dir.path()).unwrap();
        let progress = DupProgress::new();
        let groups = find_duplicates(&scan, scan.root, 1024, &progress).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].nodes.len(), 2);
        assert_eq!(groups[0].wasted_bytes, 16_384);

        let to_del = select_duplicates_to_delete(&scan, &groups, DuplicateKeepPolicy::ShortestPath);
        assert_eq!(to_del.len(), 1);
    }

    #[test]
    fn find_duplicates_streaming_skips_hardlinks_and_emits_largest_first() {
        let dir = TempDir::new().unwrap();
        let big = vec![7u8; 32_768];
        let small = vec![3u8; 4_096];
        fs::write(dir.path().join("big1.bin"), &big).unwrap();
        fs::write(dir.path().join("big2.bin"), &big).unwrap();
        fs::write(dir.path().join("small1.bin"), &small).unwrap();
        fs::write(dir.path().join("small2.bin"), &small).unwrap();
        // Hardlink to an otherwise unique file must NOT be reported as duplicate.
        let hl_orig = dir.path().join("hl_orig.bin");
        fs::write(&hl_orig, vec![55u8; 16_384]).unwrap();
        let _ = fs::hard_link(&hl_orig, dir.path().join("hl_alias.bin"));

        let scan = scan_path(dir.path()).unwrap();
        let progress = DupProgress::new();
        let mut collected = Vec::new();
        let ok = find_duplicates_streaming(&scan, scan.root, 1024, &progress, |mut batch| {
            collected.append(&mut batch);
        });
        assert!(ok);
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].file_size, 32_768);
        assert_eq!(collected[1].file_size, 4_096);
    }

    #[test]
    fn find_cleanup_targets_detects_dev_caches_without_double_counting() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("web/node_modules/pkg/node_modules")).unwrap();
        fs::create_dir_all(dir.path().join("rustapp/target/debug")).unwrap();
        fs::write(dir.path().join("rustapp/Cargo.toml"), b"[package]").unwrap();
        fs::write(
            dir.path().join("rustapp/target/debug/app.exe"),
            vec![0u8; 2000],
        )
        .unwrap();
        fs::write(
            dir.path().join("web/node_modules/pkg/node_modules/inner.js"),
            vec![0u8; 500],
        )
        .unwrap();

        let scan = scan_path(dir.path()).unwrap();
        let targets = find_cleanup_targets(&scan, scan.root);
        assert_eq!(targets.len(), 2);
        assert_eq!(scan.name(targets[0].node_id), "target");
        assert_eq!(targets[0].size, 2000);
        assert_eq!(scan.name(targets[1].node_id), "node_modules");
        assert_eq!(targets[1].size, 500);
    }

    #[test]
    fn nested_treemap_emits_inner_tiles_for_large_directories() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("bigdir")).unwrap();
        fs::write(dir.path().join("bigdir/huge.bin"), vec![0u8; 800]).unwrap();
        fs::write(dir.path().join("bigdir/small.bin"), vec![0u8; 200]).unwrap();

        let scan = scan_path(dir.path()).unwrap();
        let tiles = nested_treemap_layout(
            &scan,
            scan.root,
            Rect2D {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 300.0,
            },
            20,
            10,
        );
        assert!(tiles.iter().any(|t| t.depth == 0 && t.has_inner));
        assert!(tiles.iter().any(|t| t.depth == 1 && t.label == "huge.bin"));
    }
}
