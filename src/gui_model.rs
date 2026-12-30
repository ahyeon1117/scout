use crate::scanner::{NodeId, ScanResult};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Size,
    Name,
    Files,
    Dirs,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatRow {
    pub node_id: NodeId,
    pub depth: u16,
    pub is_dir: bool,
    pub has_children: bool,
    pub is_expanded: bool,
    pub parent_size: u64,
}

pub fn flatten_tree(
    scan: &ScanResult,
    root: NodeId,
    expanded: &HashSet<NodeId>,
    sort_col: SortColumn,
    sort_dir: SortDir,
) -> Vec<FlatRow> {
    if root >= scan.nodes.len() || scan.node(root).is_deleted() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    let mut stack: Vec<(NodeId, u16, u64)> = Vec::new();

    push_sorted_children(scan, root, 0, sort_col, sort_dir, &mut stack);

    while let Some((id, depth, parent_size)) = stack.pop() {
        let node = scan.node(id);
        if node.is_deleted() {
            continue;
        }
        let is_dir = node.is_dir();
        let has_children = is_dir
            && scan
                .child_ids(id)
                .iter()
                .any(|&cid| !scan.node(cid as NodeId).is_deleted());
        let is_expanded = has_children && expanded.contains(&id);

        rows.push(FlatRow {
            node_id: id,
            depth,
            is_dir,
            has_children,
            is_expanded,
            parent_size,
        });

        if is_expanded {
            push_sorted_children(
                scan,
                id,
                depth.saturating_add(1),
                sort_col,
                sort_dir,
                &mut stack,
            );
        }
    }

    rows
}

fn push_sorted_children(
    scan: &ScanResult,
    parent_id: NodeId,
    child_depth: u16,
    sort_col: SortColumn,
    sort_dir: SortDir,
    stack: &mut Vec<(NodeId, u16, u64)>,
) {
    let parent_size = scan.node(parent_id).size;
    let mut kids: Vec<NodeId> = scan
        .child_ids(parent_id)
        .iter()
        .filter_map(|&cid| {
            let cid = cid as NodeId;
            (!scan.node(cid).is_deleted()).then_some(cid)
        })
        .collect();

    if !(sort_col == SortColumn::Size && sort_dir == SortDir::Desc) {
        kids.sort_unstable_by(|&a, &b| {
            let na = scan.node(a);
            let nb = scan.node(b);
            let ord = match sort_col {
                SortColumn::Size => na.size.cmp(&nb.size),
                SortColumn::Name => scan
                    .name(a)
                    .to_lowercase()
                    .cmp(&scan.name(b).to_lowercase())
                    .then_with(|| scan.name(a).cmp(scan.name(b))),
                SortColumn::Files => na.file_count.cmp(&nb.file_count),
                SortColumn::Dirs => na.dir_count.cmp(&nb.dir_count),
                SortColumn::Modified => na.modified_secs.cmp(&nb.modified_secs),
            };
            let directed = match sort_dir {
                SortDir::Asc => ord,
                SortDir::Desc => ord.reverse(),
            };
            directed
                .then_with(|| nb.size.cmp(&na.size))
                .then_with(|| scan.name(a).cmp(scan.name(b)))
        });
    }

    for &cid in kids.iter().rev() {
        stack.push((cid, child_depth, parent_size));
    }
}

pub fn expand_ancestors(scan: &ScanResult, expanded: &mut HashSet<NodeId>, target: NodeId) {
    if target >= scan.nodes.len() {
        return;
    }
    let mut cur = scan.node(target).parent();
    while let Some(pid) = cur {
        if pid == scan.root {
            break;
        }
        expanded.insert(pid);
        cur = scan.node(pid).parent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::scan_path;
    use std::fs;
    use tempfile::TempDir;

    fn sample_tree() -> (TempDir, ScanResult) {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("beta/deep")).unwrap();
        fs::create_dir_all(dir.path().join("alpha")).unwrap();
        fs::write(dir.path().join("beta/deep/leaf.bin"), vec![0u8; 400]).unwrap();
        fs::write(dir.path().join("alpha/small.txt"), vec![0u8; 100]).unwrap();
        fs::write(dir.path().join("root.txt"), vec![0u8; 50]).unwrap();
        let scan = scan_path(dir.path()).unwrap();
        (dir, scan)
    }

    #[test]
    fn flatten_tree_respects_expanded_set_depth_and_skips_deleted() {
        let (_dir, mut scan) = sample_tree();
        let mut expanded = HashSet::new();

        let rows = flatten_tree(&scan, scan.root, &expanded, SortColumn::Size, SortDir::Desc);
        let names: Vec<(&str, u16)> = rows.iter().map(|r| (scan.name(r.node_id), r.depth)).collect();
        assert_eq!(names, vec![("beta", 0), ("alpha", 0), ("root.txt", 0)]);

        let beta_id = rows[0].node_id;
        let alpha_id = rows[1].node_id;
        expanded.insert(beta_id);
        scan.mark_deleted(alpha_id);

        let rows2 = flatten_tree(&scan, scan.root, &expanded, SortColumn::Size, SortDir::Desc);
        let names2: Vec<(&str, u16)> = rows2.iter().map(|r| (scan.name(r.node_id), r.depth)).collect();
        assert_eq!(names2, vec![("beta", 0), ("deep", 1), ("root.txt", 0)]);
    }

    #[test]
    fn flatten_tree_sorts_siblings_within_each_directory() {
        let (_dir, scan) = sample_tree();
        let expanded = HashSet::new();
        let rows = flatten_tree(&scan, scan.root, &expanded, SortColumn::Name, SortDir::Asc);
        let names: Vec<&str> = rows.iter().map(|r| scan.name(r.node_id)).collect();
        assert_eq!(names, vec!["alpha", "beta", "root.txt"]);
    }

    #[test]
    fn expand_ancestors_reveals_deeply_nested_file() {
        let (_dir, scan) = sample_tree();
        let leaf_id = (0..scan.nodes.len())
            .find(|&id| scan.name(id) == "leaf.bin")
            .unwrap();

        let mut expanded = HashSet::new();
        expand_ancestors(&scan, &mut expanded, leaf_id);
        let rows = flatten_tree(&scan, scan.root, &expanded, SortColumn::Size, SortDir::Desc);
        assert!(rows.iter().any(|r| r.node_id == leaf_id && r.depth == 2));
    }
}
