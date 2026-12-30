use crate::scanner::{NodeId, ScanResult};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub size: u64,
    pub file_count: u32,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub root_path: String,
    pub created_unix: u64,
    pub dirs: HashMap<String, SnapshotEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirDiff {
    pub rel_path: String,
    pub node_id: Option<NodeId>,
    pub prev_size: u64,
    pub curr_size: u64,
    pub delta_bytes: i64,
}

/// Writes a compact UTF-8 TSV directory snapshot (max depth 5 to keep file tiny & diff meaningful).
pub fn save_snapshot<W: Write>(
    scan: &ScanResult,
    created_unix: u64,
    writer: &mut W,
) -> io::Result<u64> {
    writeln!(writer, "#SCOUT_SNAPSHOT\t1")?;
    writeln!(writer, "#ROOT\t{}", escape_tsv(&scan.root_path.to_string_lossy()))?;
    writeln!(writer, "#CREATED\t{created_unix}")?;

    let mut count = 0u64;
    let mut stack = vec![(scan.root, 0u8)];
    while let Some((id, depth)) = stack.pop() {
        let node = scan.node(id);
        if node.is_deleted() || !node.is_dir() {
            continue;
        }
        let rel = if id == scan.root {
            ".".to_string()
        } else {
            scan.rel_path_of(id).to_string_lossy().into_owned()
        };
        writeln!(
            writer,
            "{}\t{}\t{}",
            escape_tsv(&rel),
            node.size,
            node.file_count
        )?;
        count += 1;

        if depth < 5 {
            for &cid in scan.child_ids(id).iter().rev() {
                let cid = cid as NodeId;
                let cn = scan.node(cid);
                if !cn.is_deleted() && cn.is_dir() {
                    stack.push((cid, depth + 1));
                }
            }
        }
    }
    writer.flush()?;
    Ok(count)
}

pub fn load_snapshot<R: BufRead>(reader: R) -> io::Result<Snapshot> {
    let mut root_path = String::new();
    let mut created_unix = 0u64;
    let mut dirs = HashMap::new();
    let mut saw_header = false;

    for line_res in reader.lines() {
        let line = line_res?;
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#SCOUT_SNAPSHOT\t") {
            if rest.trim() == "1" {
                saw_header = true;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#ROOT\t") {
            root_path = unescape_tsv(rest);
            continue;
        }
        if let Some(rest) = line.strip_prefix("#CREATED\t") {
            created_unix = rest.trim().parse().unwrap_or(0);
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(rel), Some(sz_s), Some(fc_s)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Ok(size) = sz_s.parse::<u64>() else {
            continue;
        };
        let file_count = fc_s.parse::<u32>().unwrap_or(0);
        dirs.insert(unescape_tsv(rel), SnapshotEntry { size, file_count });
    }

    if !saw_header {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a valid Scout snapshot file",
        ));
    }
    Ok(Snapshot {
        root_path,
        created_unix,
        dirs,
    })
}

/// Compares current scan against a previous snapshot, returning top directories with non-zero delta
/// sorted by largest growth first (then largest shrinkage).
pub fn diff_snapshot(current: &ScanResult, prev: &Snapshot, limit: usize) -> Vec<DirDiff> {
    let mut curr_map: HashMap<String, (NodeId, u64)> = HashMap::new();
    let mut stack = vec![(current.root, 0u8)];
    while let Some((id, depth)) = stack.pop() {
        let node = current.node(id);
        if node.is_deleted() || !node.is_dir() {
            continue;
        }
        if id != current.root {
            let rel = current.rel_path_of(id).to_string_lossy().into_owned();
            curr_map.insert(rel, (id, node.size));
        }
        if depth < 5 {
            for &cid in current.child_ids(id) {
                let cid = cid as NodeId;
                let cn = current.node(cid);
                if !cn.is_deleted() && cn.is_dir() {
                    stack.push((cid, depth + 1));
                }
            }
        }
    }

    let mut diffs = Vec::new();
    for (rel, (nid, curr_size)) in &curr_map {
        let prev_size = prev.dirs.get(rel).map(|e| e.size).unwrap_or(0);
        let delta = *curr_size as i64 - prev_size as i64;
        if delta != 0 {
            diffs.push(DirDiff {
                rel_path: rel.clone(),
                node_id: Some(*nid),
                prev_size,
                curr_size: *curr_size,
                delta_bytes: delta,
            });
        }
    }

    for (rel, entry) in &prev.dirs {
        if rel != "." && !curr_map.contains_key(rel) && entry.size > 0 {
            diffs.push(DirDiff {
                rel_path: rel.clone(),
                node_id: None,
                prev_size: entry.size,
                curr_size: 0,
                delta_bytes: -(entry.size as i64),
            });
        }
    }

    diffs.sort_unstable_by(|a, b| {
        b.delta_bytes
            .abs()
            .cmp(&a.delta_bytes.abs())
            .then_with(|| b.delta_bytes.cmp(&a.delta_bytes))
    });
    diffs.truncate(limit);
    diffs
}

fn escape_tsv(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unescape_tsv(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::scan_path;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn saves_loads_and_diffs_directory_growth_and_shrinkage() {
        let dir = TempDir::new().unwrap();
        let grew = dir.path().join("logs");
        let shrunk = dir.path().join("cache");
        fs::create_dir_all(&grew).unwrap();
        fs::create_dir_all(&shrunk).unwrap();
        fs::write(grew.join("a.log"), vec![0u8; 100]).unwrap();
        fs::write(shrunk.join("b.tmp"), vec![0u8; 500]).unwrap();

        let scan1 = scan_path(dir.path()).unwrap();
        let mut buf = Vec::new();
        save_snapshot(&scan1, 1_700_000_000, &mut buf).unwrap();
        let snap = load_snapshot(buf.as_slice()).unwrap();
        assert_eq!(snap.created_unix, 1_700_000_000);

        // Mutate disk: logs grows by +900, cache shrinks by -400
        fs::write(grew.join("big.log"), vec![0u8; 900]).unwrap();
        fs::write(shrunk.join("b.tmp"), vec![0u8; 100]).unwrap();

        let scan2 = scan_path(dir.path()).unwrap();
        let diffs = diff_snapshot(&scan2, &snap, 10);
        assert_eq!(diffs.len(), 2);
        assert_eq!(diffs[0].rel_path, "logs");
        assert_eq!(diffs[0].delta_bytes, 900);
        assert_eq!(diffs[1].rel_path, "cache");
        assert_eq!(diffs[1].delta_bytes, -400);
    }
}
