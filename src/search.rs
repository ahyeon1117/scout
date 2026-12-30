use crate::scanner::{file_extension, NodeId, ScanResult};
use rayon::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub node_id: NodeId,
    pub score: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchTarget {
    #[default]
    All,
    FilesOnly,
    DirsOnly,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchFilter {
    pub min_size: Option<u64>,
    pub ext: Option<String>,
    pub scope: Option<NodeId>,
    pub target: SearchTarget,
}

impl SearchFilter {
    pub fn is_active(&self) -> bool {
        self.min_size.is_some() || self.ext.is_some() || self.target != SearchTarget::All
    }
}

struct ParsedQuery {
    text_tokens: Vec<String>,
    full_text: String,
    exts: Vec<String>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    excludes: Vec<String>,
}

impl ParsedQuery {
    fn parse(raw: &str) -> Self {
        let mut text_tokens = Vec::new();
        let mut exts = Vec::new();
        let mut min_size: Option<u64> = None;
        let mut max_size: Option<u64> = None;
        let mut excludes = Vec::new();

        for part in raw.split_whitespace() {
            let lower = part.to_lowercase();
            if let Some(rest) = lower.strip_prefix('!') {
                if !rest.is_empty() {
                    excludes.push(rest.to_string());
                }
                continue;
            }
            if let Some(ext) = lower.strip_prefix("*.") {
                if !ext.is_empty() {
                    exts.push(ext.to_string());
                }
                continue;
            }
            if let Some(ext) = lower.strip_prefix("ext:") {
                let clean = ext.trim_start_matches('.');
                if !clean.is_empty() {
                    exts.push(clean.to_string());
                }
                continue;
            }
            if let Some((is_min, bytes)) = parse_size_op(&lower) {
                if is_min {
                    min_size = Some(min_size.map_or(bytes, |prev| prev.max(bytes)));
                } else {
                    max_size = Some(max_size.map_or(bytes, |prev| prev.min(bytes)));
                }
                continue;
            }
            text_tokens.push(lower);
        }

        let full_text = text_tokens.join(" ");
        Self {
            text_tokens,
            full_text,
            exts,
            min_size,
            max_size,
            excludes,
        }
    }

    fn has_constraints(&self) -> bool {
        !self.text_tokens.is_empty()
            || !self.exts.is_empty()
            || self.min_size.is_some()
            || self.max_size.is_some()
            || !self.excludes.is_empty()
    }
}

fn parse_size_op(tok: &str) -> Option<(bool, u64)> {
    let (is_min, rest) = if let Some(r) = tok.strip_prefix(">=") {
        (true, r)
    } else if let Some(r) = tok.strip_prefix('>') {
        (true, r)
    } else if let Some(r) = tok.strip_prefix("<=") {
        (false, r)
    } else if let Some(r) = tok.strip_prefix('<') {
        (false, r)
    } else {
        return None;
    };
    let bytes = parse_human_size(rest)?;
    Some((is_min, bytes))
}

fn parse_human_size(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num: f64 = s[..split].parse().ok()?;
    if !num.is_finite() || num < 0.0 {
        return None;
    }
    let unit = &s[split..];
    let mult: f64 = match unit {
        "" | "b" => 1.0,
        "k" | "kb" => 1024.0,
        "m" | "mb" => 1024.0 * 1024.0,
        "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((num * mult).round() as u64)
}

/// Returns sorted, merged UTF-8 byte ranges in `name` matching the plain text tokens of `query`
/// so the GUI can highlight matched characters cleanly.
pub fn find_match_ranges(name: &str, query: &str) -> Vec<(usize, usize)> {
    let pq = ParsedQuery::parse(query);
    if pq.text_tokens.is_empty() || name.is_empty() {
        return Vec::new();
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();

    if name.is_ascii() {
        let lower_name = name.to_ascii_lowercase();
        for tok in &pq.text_tokens {
            if tok.contains('/') || tok.contains('\\') || !tok.is_ascii() {
                continue;
            }
            if let Some(pos) = lower_name.find(tok.as_str()) {
                ranges.push((pos, pos + tok.len()));
            }
        }
    } else {
        // Unicode-safe char-to-byte mapping for non-ASCII filenames (e.g., Hangul).
        let mut char_starts: Vec<usize> = name.char_indices().map(|(i, _)| i).collect();
        char_starts.push(name.len());
        let lowered_chars: Vec<char> = name
            .chars()
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect();
        for tok in &pq.text_tokens {
            if tok.contains('/') || tok.contains('\\') {
                continue;
            }
            let needle: Vec<char> = tok.chars().collect();
            if needle.is_empty() || needle.len() > lowered_chars.len() {
                continue;
            }
            for start_c in 0..=(lowered_chars.len() - needle.len()) {
                if lowered_chars[start_c..start_c + needle.len()] == needle[..] {
                    ranges.push((char_starts[start_c], char_starts[start_c + needle.len()]));
                    break;
                }
            }
        }
    }

    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_unstable_by_key(|&(s, e)| (s, e));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

/// Parallel zero-allocation search directly over the compact ScanResult arena.
pub fn search(scan: &ScanResult, query: &str, limit: usize) -> Vec<SearchHit> {
    search_filtered(scan, query, &SearchFilter::default(), limit)
}

pub fn search_filtered(
    scan: &ScanResult,
    query: &str,
    filter: &SearchFilter,
    limit: usize,
) -> Vec<SearchHit> {
    if limit == 0 || scan.nodes.len() <= 1 {
        return Vec::new();
    }
    let pq = ParsedQuery::parse(query);
    if !pq.has_constraints() && !filter.is_active() {
        return Vec::new();
    }

    let filter_ext: Option<String> = filter
        .ext
        .as_deref()
        .map(|e| e.trim().trim_start_matches('.').to_lowercase());
    let has_ext_filter = filter_ext.is_some() || !pq.exts.is_empty();

    let effective_min = match (filter.min_size, pq.min_size) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    let effective_max = pq.max_size;

    // Extension filters always target files; size-only filter defaults to FilesOnly unless overridden.
    let effective_target = if has_ext_filter {
        SearchTarget::FilesOnly
    } else if pq.text_tokens.is_empty()
        && (effective_min.is_some() || effective_max.is_some())
        && filter.target == SearchTarget::All
    {
        SearchTarget::FilesOnly
    } else {
        filter.target
    };

    let eval = |id: NodeId| -> Option<SearchHit> {
        let node = scan.node(id);
        if node.is_deleted() {
            return None;
        }
        match effective_target {
            SearchTarget::All => {}
            SearchTarget::FilesOnly if node.is_dir() => return None,
            SearchTarget::DirsOnly if !node.is_dir() => return None,
            _ => {}
        }
        if let Some(min_sz) = effective_min {
            if node.size < min_sz {
                return None;
            }
        }
        if let Some(max_sz) = effective_max {
            if node.size > max_sz {
                return None;
            }
        }
        let name = scan.name(id);
        if let Some(ref ext_want) = filter_ext {
            if !eq_icase(file_extension(name), ext_want) {
                return None;
            }
        }
        if !pq.exts.is_empty() {
            let ext_got = file_extension(name);
            if !pq.exts.iter().any(|want| eq_icase(ext_got, want)) {
                return None;
            }
        }
        for ex in &pq.excludes {
            if contains_icase(name, ex) || ancestor_contains(scan, id, ex) {
                return None;
            }
        }

        if pq.text_tokens.is_empty() {
            return Some(SearchHit {
                node_id: id,
                score: 0,
            });
        }

        let mut total = 0i32;
        for tok in &pq.text_tokens {
            total += score_token(scan, id, name, tok)?;
        }
        if eq_icase(name, &pq.full_text) {
            total += 500;
        } else if starts_with_icase(name, &pq.full_text) {
            total += 200;
        }
        Some(SearchHit {
            node_id: id,
            score: total,
        })
    };

    let mut hits: Vec<SearchHit> = match filter.scope {
        Some(scope_id) if scope_id != scan.root && scope_id < scan.nodes.len() => {
            let candidates = collect_subtree_ids(scan, scope_id);
            candidates.into_par_iter().filter_map(eval).collect()
        }
        _ => (1..scan.nodes.len()).into_par_iter().filter_map(eval).collect(),
    };

    let cmp = |a: &SearchHit, b: &SearchHit| {
        let na = scan.node(a.node_id);
        let nb = scan.node(b.node_id);
        b.score
            .cmp(&a.score)
            .then_with(|| nb.size.cmp(&na.size))
            .then_with(|| scan.name(a.node_id).len().cmp(&scan.name(b.node_id).len()))
            .then_with(|| scan.name(a.node_id).cmp(scan.name(b.node_id)))
    };
    if hits.len() > limit {
        hits.select_nth_unstable_by(limit, cmp);
        hits.truncate(limit);
    }
    hits.sort_unstable_by(cmp);
    hits
}

fn collect_subtree_ids(scan: &ScanResult, scope: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![scope];
    while let Some(cur) = stack.pop() {
        for &cid in scan.child_ids(cur) {
            let cid = cid as NodeId;
            let n = scan.node(cid);
            if !n.is_deleted() {
                out.push(cid);
                if n.is_dir() {
                    stack.push(cid);
                }
            }
        }
    }
    out
}

fn score_token(scan: &ScanResult, id: NodeId, name: &str, lower_tok: &str) -> Option<i32> {
    if lower_tok.contains('/') || lower_tok.contains('\\') {
        let rel = scan.rel_path_of(id).to_string_lossy().replace('\\', "/");
        let norm_tok = lower_tok.replace('\\', "/");
        return contains_icase(&rel, &norm_tok).then_some(250);
    }

    if eq_icase(name, lower_tok) {
        return Some(1000);
    }
    if starts_with_icase(name, lower_tok) {
        return Some(600);
    }
    if contains_icase(name, lower_tok) {
        return Some(350);
    }
    if ancestor_contains(scan, id, lower_tok) {
        return Some(150);
    }
    fuzzy_subsequence_score(name, lower_tok)
}

fn ancestor_contains(scan: &ScanResult, id: NodeId, lower_tok: &str) -> bool {
    let mut cur = scan.node(id).parent();
    while let Some(pid) = cur {
        if pid == scan.root {
            break;
        }
        if contains_icase(scan.name(pid), lower_tok) {
            return true;
        }
        cur = scan.node(pid).parent();
    }
    false
}

#[inline]
fn eq_icase(haystack: &str, lower_needle: &str) -> bool {
    if haystack.is_ascii() && lower_needle.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = lower_needle.as_bytes();
        return hb.len() == nb.len()
            && hb
                .iter()
                .zip(nb.iter())
                .all(|(&h, &n)| h.to_ascii_lowercase() == n);
    }
    haystack.to_lowercase() == lower_needle
}

#[inline]
fn starts_with_icase(haystack: &str, lower_needle: &str) -> bool {
    if haystack.is_ascii() && lower_needle.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = lower_needle.as_bytes();
        return hb.len() >= nb.len()
            && hb[..nb.len()]
                .iter()
                .zip(nb.iter())
                .all(|(&h, &n)| h.to_ascii_lowercase() == n);
    }
    haystack.to_lowercase().starts_with(lower_needle)
}

#[inline]
fn contains_icase(haystack: &str, lower_needle: &str) -> bool {
    if lower_needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && lower_needle.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = lower_needle.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        let last_start = hb.len() - nb.len();
        for i in 0..=last_start {
            if hb[i].to_ascii_lowercase() == first
                && hb[i + 1..i + nb.len()]
                    .iter()
                    .zip(&nb[1..])
                    .all(|(&h, &n)| h.to_ascii_lowercase() == n)
            {
                return true;
            }
        }
        return false;
    }
    haystack.to_lowercase().contains(lower_needle)
}

fn fuzzy_subsequence_score(haystack: &str, lower_needle: &str) -> Option<i32> {
    if haystack.is_ascii() && lower_needle.is_ascii() {
        return fuzzy_score_chars(
            haystack.bytes().map(|b| b.to_ascii_lowercase() as char),
            lower_needle,
        );
    }
    let lowered = haystack.to_lowercase();
    fuzzy_score_chars(lowered.chars(), lower_needle)
}

fn fuzzy_score_chars<I: Iterator<Item = char>>(chars: I, lower_needle: &str) -> Option<i32> {
    let mut score = 50i32;
    let mut needle_chars = lower_needle.chars().peekable();
    let mut prev_matched = false;
    let mut prev_sep = true;

    for ch in chars {
        if let Some(&target) = needle_chars.peek() {
            if ch == target {
                needle_chars.next();
                if prev_matched {
                    score += 15;
                }
                if prev_sep {
                    score += 20;
                }
                prev_matched = true;
            } else {
                prev_matched = false;
            }
        }
        prev_sep = matches!(ch, '_' | '-' | '.' | ' ' | '/' | '\\');
    }

    needle_chars.peek().is_none().then_some(score)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::scan_path;
    use std::fs;
    use tempfile::TempDir;

    fn sample_scan() -> (TempDir, ScanResult) {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("src/engine")).unwrap();
        fs::create_dir_all(dir.path().join("docs")).unwrap();

        fs::write(dir.path().join("Cargo.toml"), b"[package]").unwrap();
        fs::write(dir.path().join("src/main.rs"), vec![0u8; 300]).unwrap();
        fs::write(dir.path().join("src/engine/scanner.rs"), vec![0u8; 1000]).unwrap();
        fs::write(dir.path().join("src/engine/search_index.rs"), vec![0u8; 500]).unwrap();
        fs::write(dir.path().join("docs/scanner_notes.md"), vec![0u8; 200]).unwrap();
        fs::write(dir.path().join("docs/한글문서.txt"), vec![0u8; 120]).unwrap();
        fs::write(dir.path().join(".gitignore"), b"/target").unwrap();

        let scan = scan_path(dir.path()).unwrap();
        (dir, scan)
    }

    #[test]
    fn empty_query_returns_no_hits() {
        let (_dir, scan) = sample_scan();
        assert!(search(&scan, "", 10).is_empty());
        assert!(search(&scan, "   ", 10).is_empty());
    }

    #[test]
    fn ranks_exact_and_prefix_filename_matches_above_path_matches() {
        let (_dir, scan) = sample_scan();
        let hits = search(&scan, "scanner.rs", 10);
        assert!(!hits.is_empty());
        assert_eq!(scan.name(hits[0].node_id), "scanner.rs");
    }

    #[test]
    fn supports_case_insensitive_multi_token_path_search() {
        let (_dir, scan) = sample_scan();
        let hits = search(&scan, "DOCS scanner", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(scan.name(hits[0].node_id), "scanner_notes.md");
    }

    #[test]
    fn supports_fuzzy_subsequence_matching_on_filename() {
        let (_dir, scan) = sample_scan();
        let hits = search(&scan, "sidx", 10);
        let names: Vec<&str> = hits.iter().map(|h| scan.name(h.node_id)).collect();
        assert!(names.contains(&"search_index.rs"), "got {:?}", names);
    }

    #[test]
    fn supports_unicode_korean_and_path_separator_queries() {
        let (_dir, scan) = sample_scan();
        let kor = search(&scan, "한글", 10);
        assert_eq!(kor.len(), 1);
        assert_eq!(scan.name(kor[0].node_id), "한글문서.txt");

        let slash = search(&scan, "engine/scanner", 10);
        assert_eq!(slash.len(), 1);
        assert_eq!(scan.name(slash[0].node_id), "scanner.rs");
    }

    #[test]
    fn matches_non_ascii_unicode_case_folding() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("CAFÉ.pdf"), vec![0u8; 100]).unwrap();
        fs::write(dir.path().join("Über_notes.txt"), vec![0u8; 100]).unwrap();
        let scan = scan_path(dir.path()).unwrap();

        let cafe = search(&scan, "café", 10);
        assert_eq!(cafe.len(), 1);
        assert_eq!(scan.name(cafe[0].node_id), "CAFÉ.pdf");

        let uber = search(&scan, "über", 10);
        assert_eq!(uber.len(), 1);
        assert_eq!(scan.name(uber[0].node_id), "Über_notes.txt");
    }

    #[test]
    fn respects_result_limit() {
        let (_dir, scan) = sample_scan();
        let hits = search(&scan, "rs", 2);
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn filters_by_extension_case_insensitively_and_skips_dotfiles() {
        let (_dir, scan) = sample_scan();
        let hits_rs = search_filtered(
            &scan,
            "",
            &SearchFilter {
                ext: Some(".RS".to_string()),
                ..Default::default()
            },
            20,
        );
        let names: Vec<&str> = hits_rs.iter().map(|h| scan.name(h.node_id)).collect();
        assert_eq!(names, vec!["scanner.rs", "search_index.rs", "main.rs"]);

        let hits_noext = search_filtered(
            &scan,
            "",
            &SearchFilter {
                ext: Some(String::new()),
                ..Default::default()
            },
            20,
        );
        let noext_names: Vec<&str> = hits_noext.iter().map(|h| scan.name(h.node_id)).collect();
        assert_eq!(noext_names, vec![".gitignore"]);
    }

    #[test]
    fn filters_by_min_size_and_defaults_filter_only_to_files() {
        let (_dir, scan) = sample_scan();
        let hits = search_filtered(
            &scan,
            "",
            &SearchFilter {
                min_size: Some(400),
                ..Default::default()
            },
            20,
        );
        assert!(hits.iter().all(|h| !scan.node(h.node_id).is_dir()));
        let names: Vec<&str> = hits.iter().map(|h| scan.name(h.node_id)).collect();
        assert_eq!(names, vec!["scanner.rs", "search_index.rs"]);

        let dir_hits = search_filtered(
            &scan,
            "",
            &SearchFilter {
                min_size: Some(400),
                target: SearchTarget::DirsOnly,
                ..Default::default()
            },
            20,
        );
        assert!(!dir_hits.is_empty());
        assert!(dir_hits.iter().all(|h| scan.node(h.node_id).is_dir()));
    }

    #[test]
    fn scopes_search_to_subtree_and_skips_deleted_nodes() {
        let (_dir, mut scan) = sample_scan();
        let docs_id = scan
            .active_children_of(scan.root)
            .into_iter()
            .find(|&(id, _)| scan.name(id) == "docs")
            .unwrap()
            .0;

        let scoped = search_filtered(
            &scan,
            "scanner",
            &SearchFilter {
                scope: Some(docs_id),
                ..Default::default()
            },
            20,
        );
        assert_eq!(scoped.len(), 1);
        assert_eq!(scan.name(scoped[0].node_id), "scanner_notes.md");

        scan.mark_deleted(scoped[0].node_id);
        let after_del = search_filtered(
            &scan,
            "scanner",
            &SearchFilter {
                scope: Some(docs_id),
                ..Default::default()
            },
            20,
        );
        assert!(after_del.is_empty());
    }

    #[test]
    fn supports_power_query_operators_and_match_highlighting() {
        let (_dir, scan) = sample_scan();
        // *.rs >400b !search -> only scanner.rs (1000B); search_index.rs excluded, main.rs (300B) too small
        let hits = search(&scan, "*.rs >400b !search", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(scan.name(hits[0].node_id), "scanner.rs");

        // <250b ext:md -> scanner_notes.md (200B)
        let small_md = search(&scan, "<250b ext:md", 10);
        assert_eq!(small_md.len(), 1);
        assert_eq!(scan.name(small_md[0].node_id), "scanner_notes.md");

        let ranges = find_match_ranges("scanner_notes.md", "notes *.md");
        assert_eq!(ranges, vec![(8, 13)]);

        let kr_ranges = find_match_ranges("한글문서.txt", "문서");
        assert_eq!(kr_ranges, vec![(6, 12)]);
    }
}
