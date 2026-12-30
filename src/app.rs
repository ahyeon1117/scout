use crate::scanner::{NodeId, ScanResult};
use crate::search;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandMode {
    Tui,
    Top(usize),
    Query { query: String, limit: usize },
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    pub path: PathBuf,
    pub mode: CommandMode,
}

impl CliArgs {
    pub fn parse<I, S>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut iter = args.into_iter().skip(1);
        let mut path: Option<PathBuf> = None;
        let mut query: Option<String> = None;
        let mut top: Option<usize> = None;
        let mut limit: usize = 30;

        while let Some(arg) = iter.next() {
            let a = arg.as_ref();
            match a {
                "-h" | "--help" => {
                    return Ok(Self {
                        path: PathBuf::from("."),
                        mode: CommandMode::Help,
                    });
                }
                "-q" | "--query" => {
                    let val = iter
                        .next()
                        .ok_or_else(|| "missing value for --query".to_string())?;
                    query = Some(val.as_ref().to_string());
                }
                "--top" => {
                    let val = iter
                        .next()
                        .ok_or_else(|| "missing value for --top".to_string())?;
                    let n: usize = val
                        .as_ref()
                        .parse()
                        .map_err(|_| format!("invalid number for --top: {}", val.as_ref()))?;
                    top = Some(n);
                }
                "-n" | "--limit" => {
                    let val = iter
                        .next()
                        .ok_or_else(|| "missing value for --limit".to_string())?;
                    limit = val
                        .as_ref()
                        .parse()
                        .map_err(|_| format!("invalid number for --limit: {}", val.as_ref()))?;
                }
                other if other.starts_with('-') => {
                    return Err(format!("unknown option: {other}"));
                }
                positional => {
                    if path.is_some() {
                        return Err(format!("unexpected extra argument: {positional}"));
                    }
                    path = Some(PathBuf::from(positional));
                }
            }
        }

        let path = path.unwrap_or_else(|| PathBuf::from("."));
        let mode = if let Some(q) = query {
            CommandMode::Query { query: q, limit }
        } else if let Some(n) = top {
            CommandMode::Top(n)
        } else {
            CommandMode::Tui
        };

        Ok(Self { path, mode })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    SizeDesc,
    FilesDesc,
    NameAsc,
}

impl SortMode {
    pub fn label(self) -> &'static str {
        match self {
            SortMode::SizeDesc => "Size ↓",
            SortMode::FilesDesc => "Files ↓",
            SortMode::NameAsc => "Name ↑",
        }
    }
}

pub struct AppState {
    pub scan: ScanResult,
    pub current_dir: NodeId,
    pub selected: usize,
    pub query: String,
    pub search_focused: bool,
    pub sort_mode: SortMode,
    pub status: Option<String>,
}

impl AppState {
    pub fn new(scan: ScanResult) -> Self {
        let current_dir = scan.root;
        Self {
            scan,
            current_dir,
            selected: 0,
            query: String::new(),
            search_focused: false,
            sort_mode: SortMode::SizeDesc,
            status: None,
        }
    }

    pub fn is_searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    pub fn visible_ids(&self) -> Vec<NodeId> {
        if self.is_searching() {
            return search::search(&self.scan, &self.query, 200)
                .into_iter()
                .map(|hit| hit.node_id)
                .collect();
        }

        let mut ids: Vec<NodeId> = self
            .scan
            .child_ids(self.current_dir)
            .iter()
            .map(|&id| id as NodeId)
            .collect();

        match self.sort_mode {
            SortMode::SizeDesc => {} // already sorted by size desc, name asc
            SortMode::FilesDesc => ids.sort_by(|&a, &b| {
                let na = self.scan.node(a);
                let nb = self.scan.node(b);
                nb.file_count
                    .cmp(&na.file_count)
                    .then_with(|| nb.size.cmp(&na.size))
                    .then_with(|| self.scan.name(a).cmp(self.scan.name(b)))
            }),
            SortMode::NameAsc => ids.sort_by(|&a, &b| {
                self.scan
                    .name(a)
                    .to_lowercase()
                    .cmp(&self.scan.name(b).to_lowercase())
                    .then_with(|| self.scan.name(a).cmp(self.scan.name(b)))
            }),
        }
        ids
    }

    pub fn selected_node_id(&self) -> Option<NodeId> {
        let ids = self.visible_ids();
        ids.get(self.selected).copied()
    }

    pub fn move_down(&mut self) {
        let len = self.visible_ids().len();
        if len > 0 && self.selected + 1 < len {
            self.selected += 1;
        }
    }

    pub fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn enter_selected(&mut self) {
        let Some(target_id) = self.selected_node_id() else {
            return;
        };
        let was_searching = self.is_searching();
        let node = self.scan.node(target_id);

        if node.is_dir() {
            self.current_dir = target_id;
            self.selected = 0;
            self.query.clear();
            self.search_focused = false;
        } else if was_searching {
            if let Some(parent_id) = node.parent() {
                self.current_dir = parent_id;
                self.query.clear();
                self.search_focused = false;
                let ids = self.visible_ids();
                self.selected = ids.iter().position(|&id| id == target_id).unwrap_or(0);
            }
        }
    }

    pub fn go_up(&mut self) {
        let prev_dir = self.current_dir;
        if let Some(parent_id) = self.scan.node(prev_dir).parent() {
            self.current_dir = parent_id;
            let ids = self.visible_ids();
            self.selected = ids.iter().position(|&id| id == prev_dir).unwrap_or(0);
        }
    }

    pub fn cycle_sort(&mut self) {
        self.sort_mode = match self.sort_mode {
            SortMode::SizeDesc => SortMode::FilesDesc,
            SortMode::FilesDesc => SortMode::NameAsc,
            SortMode::NameAsc => SortMode::SizeDesc,
        };
        self.selected = 0;
    }

    pub fn set_query(&mut self, q: String) {
        self.query = q;
        self.selected = 0;
    }

    pub fn replace_scan(&mut self, scan: ScanResult) {
        let ms = scan.elapsed_ms;
        *self = Self::new(scan);
        self.status = Some(format!("Rescanned in {ms} ms"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::scan_path;
    use std::fs;
    use tempfile::TempDir;

    fn sample_app() -> (TempDir, AppState) {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("alpha")).unwrap();
        fs::create_dir_all(dir.path().join("beta")).unwrap();
        fs::write(dir.path().join("alpha/a1.txt"), vec![0u8; 10]).unwrap();
        fs::write(dir.path().join("alpha/a2.txt"), vec![0u8; 10]).unwrap();
        fs::write(dir.path().join("alpha/a3.txt"), vec![0u8; 10]).unwrap();
        fs::write(dir.path().join("beta/big.bin"), vec![0u8; 500]).unwrap();
        fs::write(dir.path().join("readme.md"), vec![0u8; 50]).unwrap();

        let scan = scan_path(dir.path()).unwrap();
        (dir, AppState::new(scan))
    }

    #[test]
    fn parses_cli_modes_and_defaults() {
        assert_eq!(
            CliArgs::parse(["scout"]).unwrap(),
            CliArgs {
                path: PathBuf::from("."),
                mode: CommandMode::Tui,
            }
        );
        assert_eq!(
            CliArgs::parse(["scout", "C:\\Work", "--top", "15"]).unwrap(),
            CliArgs {
                path: PathBuf::from("C:\\Work"),
                mode: CommandMode::Top(15),
            }
        );
        assert_eq!(
            CliArgs::parse(["scout", "-q", "cargo", "-n", "5", "src"]).unwrap(),
            CliArgs {
                path: PathBuf::from("src"),
                mode: CommandMode::Query {
                    query: "cargo".to_string(),
                    limit: 5,
                },
            }
        );
        assert_eq!(
            CliArgs::parse(["scout", "--help"]).unwrap().mode,
            CommandMode::Help
        );
        assert!(CliArgs::parse(["scout", "--unknown"]).is_err());
    }

    #[test]
    fn navigates_down_into_dir_and_back_up_preserving_selection() {
        let (_dir, mut app) = sample_app();

        let top_names: Vec<&str> = app
            .visible_ids()
            .into_iter()
            .map(|id| app.scan.name(id))
            .collect();
        assert_eq!(top_names, vec!["beta", "readme.md", "alpha"]);

        app.move_down();
        app.move_down();
        app.enter_selected();
        assert_eq!(app.scan.name(app.current_dir), "alpha");
        assert_eq!(app.visible_ids().len(), 3);

        app.go_up();
        assert_eq!(app.current_dir, app.scan.root);
        let sel_id = app.selected_node_id().unwrap();
        assert_eq!(app.scan.name(sel_id), "alpha");
    }

    #[test]
    fn cycles_sort_modes_in_browse_view() {
        let (_dir, mut app) = sample_app();

        app.cycle_sort();
        assert_eq!(app.sort_mode, SortMode::FilesDesc);
        let first = app.visible_ids()[0];
        assert_eq!(app.scan.name(first), "alpha");

        app.cycle_sort();
        assert_eq!(app.sort_mode, SortMode::NameAsc);
        let names: Vec<&str> = app
            .visible_ids()
            .into_iter()
            .map(|id| app.scan.name(id))
            .collect();
        assert_eq!(names, vec!["alpha", "beta", "readme.md"]);
    }

    #[test]
    fn searching_switches_visible_list_and_entering_file_jumps_to_parent() {
        let (_dir, mut app) = sample_app();

        app.search_focused = true;
        app.set_query("big.bin".to_string());
        let ids = app.visible_ids();
        assert_eq!(ids.len(), 1);
        assert_eq!(app.scan.name(ids[0]), "big.bin");

        app.enter_selected();
        assert!(app.query.is_empty());
        assert!(!app.search_focused);
        assert_eq!(app.scan.name(app.current_dir), "beta");
        assert_eq!(app.scan.name(app.selected_node_id().unwrap()), "big.bin");
    }
}
