mod charts;
mod icons;
mod theme;
mod treemap;
mod win_native;

use eframe::egui::{
    self, text::LayoutJob, Color32, FontData, FontDefinitions, FontFamily, FontId, Id, Key,
    Modifiers, Rect, RichText, Sense, Stroke, TextFormat, Ui, Vec2,
};
use egui_extras::{Column, TableBuilder};
use icons::{paint_icon, Icon};
use scout::analytics::{
    self, AgeBucket, AgeBucketStat, CleanupTarget, DupProgress, DuplicateGroup,
    DuplicateKeepPolicy, ExtensionStat, Rect2D, TreemapTile,
};
use scout::gui_model::{self, FlatRow, SortColumn, SortDir};
use scout::mft;
use scout::scanner::{
    available_drive_infos, file_extension, format_size, format_timestamp_local,
    scan_path_with_progress, DriveInfo, NodeId, ScanProgress, ScanResult,
};
use scout::search::{self, SearchFilter, SearchHit, SearchTarget};
use scout::snapshot::{self, DirDiff};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use theme::{
    apply_theme, ext_color, ghost_button, paint_chevron_button, paint_file_icon,
    paint_folder_icon, paint_usage_bar, primary_button, search_input, underline_tab, Palette,
    ThemeMode,
};

pub fn scout_window_icon() -> egui::IconData {
    win_native::generate_scout_icon()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Tree,
    TopFiles,
    Extensions,
    Duplicates,
    Cleanup,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MinSizePreset {
    All,
    Mb10,
    Mb100,
    Gb1,
}

impl MinSizePreset {
    fn bytes(self) -> Option<u64> {
        match self {
            MinSizePreset::All => None,
            MinSizePreset::Mb10 => Some(10 * 1024 * 1024),
            MinSizePreset::Mb100 => Some(100 * 1024 * 1024),
            MinSizePreset::Gb1 => Some(1024 * 1024 * 1024),
        }
    }

    fn label(self) -> &'static str {
        match self {
            MinSizePreset::All => "크기: 전체",
            MinSizePreset::Mb10 => "10 MB+",
            MinSizePreset::Mb100 => "100 MB+",
            MinSizePreset::Gb1 => "1 GB+",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DupMinSize {
    Kb100,
    Mb1,
    Mb10,
    Mb100,
}

impl DupMinSize {
    fn bytes(self) -> u64 {
        match self {
            DupMinSize::Kb100 => 100 * 1024,
            DupMinSize::Mb1 => 1024 * 1024,
            DupMinSize::Mb10 => 10 * 1024 * 1024,
            DupMinSize::Mb100 => 100 * 1024 * 1024,
        }
    }

    fn label(self) -> &'static str {
        match self {
            DupMinSize::Kb100 => "최소 100 KB",
            DupMinSize::Mb1 => "최소 1 MB",
            DupMinSize::Mb10 => "최소 10 MB",
            DupMinSize::Mb100 => "최소 100 MB",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteMode {
    Trash,
    Permanent,
}

#[derive(Debug, Clone, Copy)]
pub enum ContextAction {
    Open,
    Reveal,
    CopyPath,
    LocateInTree,
    FocusFolder,
    RescanSubtree,
    ExportCsv,
    DeleteToTrash,
    DeletePermanent,
}

struct PendingDeleteItem {
    node_id: NodeId,
    path: PathBuf,
    size: u64,
    file_count: u32,
    dir_count: u32,
    is_dir: bool,
}

struct PendingDeleteBatch {
    scan_gen: u64,
    mode: DeleteMode,
    confirm_permanent: bool,
    items: Vec<PendingDeleteItem>,
}

struct ActiveScan {
    path: PathBuf,
    progress: Arc<ScanProgress>,
    rx: Receiver<io::Result<Option<ScanResult>>>,
    started: Instant,
}

enum DupWorkerMsg {
    Batch(Vec<DuplicateGroup>),
    Finished { cancelled: bool },
}

#[derive(Debug, Clone, Copy)]
enum DupDisplayRow {
    GroupHeader(usize),
    FileRow { node_id: NodeId },
}

struct ActiveDupScan {
    scan_gen: u64,
    progress: Arc<DupProgress>,
    rx: Receiver<DupWorkerMsg>,
}

struct DeleteBatchReport {
    scan_gen: u64,
    mode: DeleteMode,
    deleted_ids: Vec<NodeId>,
    errors: Vec<String>,
}

struct SearchWorkerResult {
    scan_gen: u64,
    seq: u64,
    hits: Vec<SearchHit>,
}

struct Toast {
    text: String,
    is_error: bool,
    until: Instant,
}

pub struct ScoutGuiApp {
    theme_mode: ThemeMode,
    theme_dirty: bool,
    titlebar_synced: bool,
    palette: Palette,
    #[allow(dead_code)]
    mft_elevated: bool,

    drives: Vec<DriveInfo>,
    quick_folders: Vec<(&'static str, PathBuf)>,
    recent_paths: Vec<PathBuf>,

    scan: Option<Arc<RwLock<ScanResult>>>,
    scan_gen: u64,
    active_scan: Option<ActiveScan>,
    active_dup: Option<ActiveDupScan>,
    delete_rxs: Vec<Receiver<DeleteBatchReport>>,
    pending_mark_deleted: Vec<(u64, NodeId)>,
    export_rx: Option<Receiver<Result<(PathBuf, u64), String>>>,
    sub_rescan_rx: Option<Receiver<Result<(u64, String, u128), String>>>,

    // Async debounced search state (Track B)
    search_seq: u64,
    search_debounce_until: Option<Instant>,
    search_rx: Option<Receiver<SearchWorkerResult>>,
    search_selected_idx: usize,
    scroll_to_search_row: Option<usize>,

    tab: ActiveTab,
    tab_before_search: ActiveTab,
    show_treemap: bool,

    focused_dir: NodeId,
    selected_node: Option<NodeId>,
    selected_set: HashSet<NodeId>,
    last_clicked_tree_row: Option<usize>,
    scroll_to_tree_row: Option<usize>,

    // Tree <-> Treemap cross-hover state (Track A)
    hovered_tree_node: Option<NodeId>,
    hovered_treemap_node: Option<NodeId>,

    expanded: HashSet<NodeId>,
    sort_col: SortColumn,
    sort_dir: SortDir,

    query: String,
    min_size: MinSizePreset,
    target: SearchTarget,
    ext_filter: Option<String>,
    scope_filter: Option<NodeId>,
    focus_search_next: bool,

    // Duplicate, Cleanup & Snapshot Diff state (Track C)
    dup_min_size: DupMinSize,
    dup_keep_policy: DuplicateKeepPolicy,
    dup_groups: Vec<DuplicateGroup>,
    dup_rows: Vec<DupDisplayRow>,
    dup_total_wasted: u64,
    dup_rows_dirty: bool,
    dup_checked: HashSet<NodeId>,
    cleanup_checked: HashSet<NodeId>,
    selected_age_bucket: AgeBucket,
    snapshot_diffs: Vec<DirDiff>,
    snapshot_label: Option<String>,

    // Cached derived views for 60fps rendering
    tree_dirty: bool,
    flat_rows: Vec<FlatRow>,
    top_files_dirty: bool,
    top_files_cache: Vec<NodeId>,
    ext_stats_dirty: bool,
    ext_stats_cache: Vec<ExtensionStat>,
    cleanup_dirty: bool,
    cleanup_cache: Vec<CleanupTarget>,
    age_dirty: bool,
    age_cache: Vec<AgeBucketStat>,
    search_dirty: bool,
    search_hits_cache: Vec<SearchHit>,
    treemap_dirty: bool,
    treemap_last_rect: Rect,
    treemap_tiles_cache: Vec<TreemapTile>,

    pending_delete: Option<PendingDeleteBatch>,
    recycle_bin: win_native::RecycleBinInfo,
    recycle_query_rx: Option<Receiver<win_native::RecycleBinInfo>>,
    empty_bin_rx: Option<Receiver<Result<(), String>>>,
    pending_empty_bin: Option<win_native::RecycleBinInfo>,
    toast: Option<Toast>,
}

impl ScoutGuiApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_path: Option<PathBuf>) -> Self {
        install_korean_font(&cc.egui_ctx);
        let theme_mode = ThemeMode::Dark;
        let palette = apply_theme(&cc.egui_ctx, theme_mode);
        let drives = available_drive_infos();
        let mft_elevated = drives
            .iter()
            .find(|d| d.fs_name.eq_ignore_ascii_case("NTFS"))
            .map(|d| mft::is_mft_capable(&d.path))
            .unwrap_or(false);

        let mut app = Self {
            theme_mode,
            theme_dirty: true,
            titlebar_synced: false,
            palette,
            mft_elevated,
            drives,
            quick_folders: win_native::quick_access_folders(),
            recent_paths: win_native::load_recent_paths(),
            scan: None,
            scan_gen: 0,
            active_scan: None,
            active_dup: None,
            delete_rxs: Vec::new(),
            pending_mark_deleted: Vec::new(),
            export_rx: None,
            sub_rescan_rx: None,
            search_seq: 0,
            search_debounce_until: None,
            search_rx: None,
            search_selected_idx: 0,
            scroll_to_search_row: None,
            tab: ActiveTab::Tree,
            tab_before_search: ActiveTab::Tree,
            show_treemap: true,
            focused_dir: 0,
            selected_node: None,
            selected_set: HashSet::new(),
            last_clicked_tree_row: None,
            scroll_to_tree_row: None,
            hovered_tree_node: None,
            hovered_treemap_node: None,
            expanded: HashSet::new(),
            sort_col: SortColumn::Size,
            sort_dir: SortDir::Desc,
            query: String::new(),
            min_size: MinSizePreset::All,
            target: SearchTarget::All,
            ext_filter: None,
            scope_filter: None,
            focus_search_next: false,
            dup_min_size: DupMinSize::Mb1,
            dup_keep_policy: DuplicateKeepPolicy::ShortestPath,
            dup_groups: Vec::new(),
            dup_rows: Vec::new(),
            dup_total_wasted: 0,
            dup_rows_dirty: false,
            dup_checked: HashSet::new(),
            cleanup_checked: HashSet::new(),
            selected_age_bucket: AgeBucket::Over2Years,
            snapshot_diffs: Vec::new(),
            snapshot_label: None,
            tree_dirty: true,
            flat_rows: Vec::new(),
            top_files_dirty: true,
            top_files_cache: Vec::new(),
            ext_stats_dirty: true,
            ext_stats_cache: Vec::new(),
            cleanup_dirty: true,
            cleanup_cache: Vec::new(),
            age_dirty: true,
            age_cache: Vec::new(),
            search_dirty: false,
            search_hits_cache: Vec::new(),
            treemap_dirty: true,
            treemap_last_rect: Rect::NOTHING,
            treemap_tiles_cache: Vec::new(),
            pending_delete: None,
            recycle_bin: win_native::RecycleBinInfo::default(),
            recycle_query_rx: None,
            empty_bin_rx: None,
            pending_empty_bin: None,
            toast: None,
        };

        app.refresh_recycle_bin();
        if let Some(path) = initial_path {
            app.start_scan(path);
        }
        app
    }

    fn refresh_recycle_bin(&mut self) {
        if self.recycle_query_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(win_native::query_recycle_bin());
        });
        self.recycle_query_rx = Some(rx);
    }

    fn open_empty_bin_modal(&mut self) {
        if self.empty_bin_rx.is_some() {
            self.set_toast("이미 휴지통을 비우는 중입니다", false);
            return;
        }
        let info = win_native::query_recycle_bin();
        self.recycle_bin = info;
        if info.item_count == 0 && info.total_bytes == 0 {
            self.set_toast("휴지통이 이미 비어 있습니다", false);
        } else {
            self.pending_empty_bin = Some(info);
        }
    }

    fn set_toast(&mut self, text: impl Into<String>, is_error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            is_error,
            until: Instant::now() + Duration::from_secs(4),
        });
    }

    fn invalidate_all_caches(&mut self) {
        self.tree_dirty = true;
        self.top_files_dirty = true;
        self.ext_stats_dirty = true;
        self.cleanup_dirty = true;
        self.age_dirty = true;
        self.treemap_dirty = true;
        if self.is_search_active() {
            self.schedule_search(true);
        } else {
            self.search_hits_cache.clear();
            self.search_dirty = false;
        }
    }

    fn set_focused_dir(&mut self, dir_id: NodeId) {
        if self.focused_dir != dir_id {
            self.focused_dir = dir_id;
            self.top_files_dirty = true;
            self.ext_stats_dirty = true;
            self.cleanup_dirty = true;
            self.age_dirty = true;
            self.treemap_dirty = true;
        }
    }

    fn start_scan(&mut self, path: PathBuf) {
        if let Some(prev) = self.active_scan.take() {
            prev.progress.cancel();
        }
        if let Some(prev_dup) = self.active_dup.take() {
            prev_dup.progress.cancel();
        }
        let progress = Arc::new(ScanProgress::new());
        let worker_progress = Arc::clone(&progress);
        let worker_path = path.clone();
        let (tx, rx) = mpsc::channel();

        thread::spawn(move || {
            let res = scan_path_with_progress(&worker_path, &worker_progress);
            let _ = tx.send(res);
        });

        self.active_scan = Some(ActiveScan {
            path,
            progress,
            rx,
            started: Instant::now(),
        });
    }

    fn start_subtree_rescan(&mut self, dir_id: NodeId) {
        if self.sub_rescan_rx.is_some() {
            self.set_toast("이미 부분 재스캔이 진행 중입니다", false);
            return;
        }
        let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) else {
            return;
        };
        let sgen = self.scan_gen;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let started = Instant::now();
            let result = (|| -> Result<(u64, String, u128), String> {
                let mut guard = scan_arc.write().map_err(|e| e.to_string())?;
                let name = guard.name(dir_id).to_string();
                guard.rescan_subtree(dir_id).map_err(|e| e.to_string())?;
                Ok((sgen, name, started.elapsed().as_millis()))
            })();
            let _ = tx.send(result);
        });
        self.sub_rescan_rx = Some(rx);
        self.set_toast("선택 폴더 부분 재스캔 중...", false);
    }

    fn rebuild_dup_rows(&mut self) {
        self.dup_rows.clear();
        self.dup_total_wasted = 0;
        let est_rows: usize = self.dup_groups.iter().map(|g| 1 + g.nodes.len()).sum();
        self.dup_rows.reserve(est_rows);
        for (gi, grp) in self.dup_groups.iter().enumerate() {
            self.dup_total_wasted = self.dup_total_wasted.saturating_add(grp.wasted_bytes);
            self.dup_rows.push(DupDisplayRow::GroupHeader(gi));
            for &nid in &grp.nodes {
                self.dup_rows.push(DupDisplayRow::FileRow { node_id: nid });
            }
        }
        self.dup_rows_dirty = false;
    }

    fn start_dup_scan(&mut self) {
        let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) else {
            return;
        };
        if let Some(prev) = self.active_dup.take() {
            prev.progress.cancel();
        }
        let scope = self.focused_dir;
        let min_bytes = self.dup_min_size.bytes();
        let scan_gen = self.scan_gen;
        let progress = Arc::new(DupProgress::new());
        let wp = Arc::clone(&progress);
        let (tx, rx) = mpsc::channel();

        thread::spawn(move || {
            let completed = if let Ok(guard) = scan_arc.read() {
                analytics::find_duplicates_streaming(&guard, scope, min_bytes, &wp, |batch| {
                    let _ = tx.send(DupWorkerMsg::Batch(batch));
                })
            } else {
                false
            };
            let _ = tx.send(DupWorkerMsg::Finished {
                cancelled: !completed,
            });
        });

        self.dup_groups.clear();
        self.dup_rows.clear();
        self.dup_total_wasted = 0;
        self.dup_rows_dirty = false;
        self.dup_checked.clear();
        self.active_dup = Some(ActiveDupScan {
            scan_gen,
            progress,
            rx,
        });
    }

    fn schedule_search(&mut self, immediate: bool) {
        self.search_dirty = true;
        self.search_selected_idx = 0;
        self.search_debounce_until = Some(if immediate {
            Instant::now()
        } else {
            Instant::now() + Duration::from_millis(60)
        });
    }

    fn spawn_search_worker(&mut self) {
        let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) else {
            self.search_hits_cache.clear();
            self.search_dirty = false;
            return;
        };
        if !self.is_search_active() {
            self.search_hits_cache.clear();
            self.search_dirty = false;
            self.search_rx = None;
            return;
        }
        self.search_seq = self.search_seq.wrapping_add(1);
        let seq = self.search_seq;
        let sgen = self.scan_gen;
        let q = self.query.clone();
        let filter = self.current_filter();
        let (tx, rx) = mpsc::channel();

        thread::spawn(move || {
            if let Ok(guard) = scan_arc.read() {
                let hits = search::search_filtered(&guard, &q, &filter, 500);
                let _ = tx.send(SearchWorkerResult {
                    scan_gen: sgen,
                    seq,
                    hits,
                });
            }
        });
        self.search_rx = Some(rx);
    }

    fn current_filter(&self) -> SearchFilter {
        SearchFilter {
            min_size: self.min_size.bytes(),
            ext: self.ext_filter.clone(),
            scope: self.scope_filter,
            target: self.target,
        }
    }

    fn is_search_active(&self) -> bool {
        !self.query.trim().is_empty() || self.current_filter().is_active()
    }

    fn sync_search_tab(&mut self) {
        if self.is_search_active() {
            if self.tab != ActiveTab::Search {
                self.tab_before_search = self.tab;
                self.tab = ActiveTab::Search;
            }
        } else if self.tab == ActiveTab::Search {
            self.tab = self.tab_before_search;
        }
    }

    fn clear_search(&mut self) {
        self.query.clear();
        self.min_size = MinSizePreset::All;
        self.target = SearchTarget::All;
        self.ext_filter = None;
        self.scope_filter = None;
        self.search_hits_cache.clear();
        self.search_dirty = false;
        self.search_debounce_until = None;
        self.search_rx = None;
        self.sync_search_tab();
    }

    fn save_snapshot_dialog(&mut self) {
        let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(save_path) = rfd::FileDialog::new()
            .set_file_name("scout.scoutsnap")
            .add_filter("Scout Snapshot", &["scoutsnap"])
            .save_file()
        else {
            return;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let res = (|| -> io::Result<u64> {
            let guard = scan_arc
                .read()
                .map_err(|e| io::Error::other(e.to_string()))?;
            let f = File::create(&save_path)?;
            let mut w = BufWriter::new(f);
            snapshot::save_snapshot(&guard, now, &mut w)
        })();
        match res {
            Ok(n) => self.set_toast(
                format!("스냅샷 저장 완료 ({}개 폴더): {}", format_count(n), save_path.display()),
                false,
            ),
            Err(e) => self.set_toast(format!("스냅샷 저장 실패: {e}"), true),
        }
    }

    fn compare_snapshot_dialog(&mut self) {
        let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(open_path) = rfd::FileDialog::new()
            .add_filter("Scout Snapshot", &["scoutsnap"])
            .pick_file()
        else {
            return;
        };
        let res = (|| -> io::Result<(Vec<DirDiff>, String)> {
            let f = File::open(&open_path)?;
            let snap = snapshot::load_snapshot(BufReader::new(f))?;
            let guard = scan_arc
                .read()
                .map_err(|e| io::Error::other(e.to_string()))?;
            let diffs = snapshot::diff_snapshot(&guard, &snap, 50);
            let ts = format_timestamp_local(snap.created_unix.min(u32::MAX as u64) as u32);
            let label = format!(
                "{} ({ts})",
                open_path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            );
            Ok((diffs, label))
        })();
        match res {
            Ok((diffs, label)) => {
                let count = diffs.len();
                self.snapshot_diffs = diffs;
                self.snapshot_label = Some(label);
                self.set_toast(format!("스냅샷 비교 완료: 변화된 폴더 {count}개"), false);
            }
            Err(e) => self.set_toast(format!("스냅샷 불러오기 실패: {e}"), true),
        }
    }

    fn poll_workers(&mut self, ctx: &egui::Context) {
        if let Some(active) = &self.active_scan {
            match active.rx.try_recv() {
                Ok(Ok(Some(res))) => {
                    let ms = res.elapsed_ms;
                    let total_items = res.nodes.len().saturating_sub(1);
                    let mode_label = if res.used_mft { "MFT 고속" } else { "표준" };
                    win_native::record_recent_path(&res.root_path);
                    self.recent_paths = win_native::load_recent_paths();
                    self.scan_gen = self.scan_gen.wrapping_add(1);
                    self.pending_delete = None;
                    self.pending_mark_deleted.clear();
                    self.focused_dir = res.root;
                    self.selected_node = None;
                    self.selected_set.clear();
                    self.last_clicked_tree_row = None;
                    self.expanded.clear();
                    self.scope_filter = None;
                    self.ext_filter = None;
                    self.dup_groups.clear();
                    self.dup_rows.clear();
                    self.dup_total_wasted = 0;
                    self.dup_rows_dirty = false;
                    self.dup_checked.clear();
                    self.cleanup_checked.clear();
                    self.snapshot_diffs.clear();
                    self.snapshot_label = None;
                    self.scan = Some(Arc::new(RwLock::new(res)));
                    self.active_scan = None;
                    self.drives = available_drive_infos();
                    self.invalidate_all_caches();
                    self.sync_search_tab();
                    self.set_toast(
                        format!(
                            "스캔 완료 [{mode_label}]: {}개 항목 ({:.2}초)",
                            format_count(total_items as u64),
                            ms as f64 / 1000.0
                        ),
                        false,
                    );
                }
                Ok(Ok(None)) => {
                    self.active_scan = None;
                    self.set_toast("스캔이 취소되었습니다", false);
                }
                Ok(Err(err)) => {
                    self.active_scan = None;
                    self.set_toast(format!("스캔 오류: {err}"), true);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_scan = None;
                    self.set_toast("스캔 작업이 비정상 종료되었습니다", true);
                }
            }
        }

        // Poll debounced async search
        if let Some(deadline) = self.search_debounce_until {
            let now = Instant::now();
            if now >= deadline {
                self.search_debounce_until = None;
                self.spawn_search_worker();
            } else {
                ctx.request_repaint_after(deadline - now);
            }
        }
        if let Some(rx) = &self.search_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.search_rx = None;
                    if res.scan_gen == self.scan_gen && res.seq == self.search_seq {
                        self.search_hits_cache = res.hits;
                        self.search_dirty = false;
                        self.search_selected_idx = 0;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(40));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.search_rx = None;
                    self.search_dirty = false;
                }
            }
        }

        if let Some(rx) = &self.sub_rescan_rx {
            match rx.try_recv() {
                Ok(Ok((sgen, name, ms))) => {
                    self.sub_rescan_rx = None;
                    if sgen == self.scan_gen {
                        self.invalidate_all_caches();
                        self.set_toast(format!("'{name}' 부분 재스캔 완료 ({ms} ms)"), false);
                    }
                }
                Ok(Err(err)) => {
                    self.sub_rescan_rx = None;
                    self.set_toast(format!("부분 재스캔 실패: {err}"), true);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(60));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.sub_rescan_rx = None;
                }
            }
        }

        if let Some(dup) = &self.active_dup {
            let sgen = dup.scan_gen;
            let mut finished: Option<bool> = None;
            let mut disconnected = false;
            let mut received_any = false;
            loop {
                match dup.rx.try_recv() {
                    Ok(DupWorkerMsg::Batch(mut batch)) => {
                        if sgen == self.scan_gen && !batch.is_empty() {
                            self.dup_groups.append(&mut batch);
                            received_any = true;
                        }
                    }
                    Ok(DupWorkerMsg::Finished { cancelled }) => {
                        finished = Some(cancelled);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if received_any {
                self.dup_groups.sort_unstable_by(|a, b| {
                    b.wasted_bytes
                        .cmp(&a.wasted_bytes)
                        .then_with(|| b.file_size.cmp(&a.file_size))
                });
                self.dup_rows_dirty = true;
            }
            if let Some(cancelled) = finished {
                self.active_dup = None;
                if sgen == self.scan_gen {
                    self.rebuild_dup_rows();
                    let count = self.dup_groups.len();
                    let wasted = self.dup_total_wasted;
                    if cancelled {
                        self.set_toast(
                            format!(
                                "중복 분석 중단됨 (현재까지 {count}개 그룹 · 절약 가능 {})",
                                format_size(wasted)
                            ),
                            false,
                        );
                    } else {
                        self.set_toast(
                            format!(
                                "중복 분석 완료: {count}개 그룹 (절약 가능 {})",
                                format_size(wasted)
                            ),
                            false,
                        );
                    }
                }
            } else if disconnected {
                self.active_dup = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(80));
            }
        }

        let mut still_running = Vec::new();
        let mut last_msg: Option<(String, bool)> = None;
        let mut moved_to_trash = false;
        for rx in std::mem::take(&mut self.delete_rxs) {
            match rx.try_recv() {
                Ok(report) => {
                    let ok_count = report.deleted_ids.len();
                    if report.mode == DeleteMode::Trash && ok_count > 0 {
                        moved_to_trash = true;
                    }
                    if report.scan_gen == self.scan_gen {
                        for nid in report.deleted_ids {
                            self.pending_mark_deleted.push((report.scan_gen, nid));
                        }
                    }
                    let verb = match report.mode {
                        DeleteMode::Trash => "휴지통으로 이동했습니다",
                        DeleteMode::Permanent => "영구 삭제했습니다",
                    };
                    let short_verb = match report.mode {
                        DeleteMode::Trash => "이동",
                        DeleteMode::Permanent => "영구 삭제",
                    };
                    if report.errors.is_empty() {
                        last_msg = Some((format!("{ok_count}개 항목을 {verb}"), false));
                    } else {
                        last_msg = Some((
                            format!(
                                "{ok_count}개 {short_verb}, {}개 실패 ({})",
                                report.errors.len(),
                                report.errors[0]
                            ),
                            true,
                        ));
                    }
                }
                Err(mpsc::TryRecvError::Empty) => still_running.push(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        if !still_running.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        self.delete_rxs = still_running;
        if moved_to_trash {
            self.refresh_recycle_bin();
        }
        if let Some((msg, is_err)) = last_msg {
            self.set_toast(msg, is_err);
        }

        if let Some(rx) = &self.recycle_query_rx {
            match rx.try_recv() {
                Ok(info) => {
                    self.recycle_bin = info;
                    self.recycle_query_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.recycle_query_rx = None;
                }
            }
        }

        if let Some(rx) = &self.empty_bin_rx {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.empty_bin_rx = None;
                    self.recycle_bin = win_native::RecycleBinInfo::default();
                    self.drives = available_drive_infos();
                    self.refresh_recycle_bin();
                    self.set_toast("Windows 휴지통을 비웠습니다", false);
                }
                Ok(Err(err)) => {
                    self.empty_bin_rx = None;
                    self.refresh_recycle_bin();
                    self.set_toast(err, true);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.empty_bin_rx = None;
                }
            }
        }

        if !self.pending_mark_deleted.is_empty() {
            if let Some(scan_lock) = self.scan.as_ref().map(Arc::clone) {
                let mut invalidated = false;
                match scan_lock.try_write() {
                    Ok(mut guard) => {
                        let current_gen = self.scan_gen;
                        let mut changed = false;
                        for (sgen, nid) in self.pending_mark_deleted.drain(..) {
                            if sgen == current_gen {
                                guard.mark_deleted(nid);
                                self.selected_set.remove(&nid);
                                self.dup_checked.remove(&nid);
                                self.cleanup_checked.remove(&nid);
                                changed = true;
                            }
                        }
                        if changed {
                            if self.focused_dir >= guard.nodes.len()
                                || guard.node(self.focused_dir).is_deleted()
                            {
                                self.focused_dir = guard.root;
                            }
                            if let Some(sel) = self.selected_node {
                                if sel >= guard.nodes.len() || guard.node(sel).is_deleted() {
                                    self.selected_node = None;
                                }
                            }
                            if let Some(scope_id) = self.scope_filter {
                                if scope_id >= guard.nodes.len()
                                    || guard.node(scope_id).is_deleted()
                                {
                                    self.scope_filter = None;
                                }
                            }
                            self.selected_set
                                .retain(|&id| id < guard.nodes.len() && !guard.node(id).is_deleted());
                            for grp in &mut self.dup_groups {
                                grp.nodes.retain(|&id| {
                                    id < guard.nodes.len() && !guard.node(id).is_deleted()
                                });
                                grp.wasted_bytes = grp
                                    .file_size
                                    .saturating_mul(grp.nodes.len().saturating_sub(1) as u64);
                            }
                            self.dup_groups.retain(|g| g.nodes.len() >= 2);
                            self.dup_rows_dirty = true;
                            invalidated = true;
                        }
                    }
                    Err(_) => {
                        ctx.request_repaint_after(Duration::from_millis(80));
                    }
                }
                if invalidated {
                    self.invalidate_all_caches();
                }
            } else {
                self.pending_mark_deleted.clear();
            }
        }

        if let Some(rx) = &self.export_rx {
            match rx.try_recv() {
                Ok(Ok((path, count))) => {
                    self.export_rx = None;
                    self.set_toast(
                        format!("CSV 저장 완료 ({}행): {}", format_count(count), path.display()),
                        false,
                    );
                }
                Ok(Err(err)) => {
                    self.export_rx = None;
                    self.set_toast(format!("CSV 저장 실패: {err}"), true);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.export_rx = None;
                }
            }
        }

        if let Some(t) = &self.toast {
            let now = Instant::now();
            if now >= t.until {
                self.toast = None;
            } else {
                ctx.request_repaint_after(t.until - now);
            }
        }
    }

    fn ensure_caches(&mut self, scan: &ScanResult) {
        if self.tree_dirty && self.tab == ActiveTab::Tree {
            self.flat_rows = gui_model::flatten_tree(
                scan,
                scan.root,
                &self.expanded,
                self.sort_col,
                self.sort_dir,
            );
            self.tree_dirty = false;
        }
        if self.top_files_dirty && self.tab == ActiveTab::TopFiles {
            self.top_files_cache = analytics::top_files(scan, self.focused_dir, 100);
            self.top_files_dirty = false;
        }
        if self.ext_stats_dirty && self.tab == ActiveTab::Extensions {
            self.ext_stats_cache = analytics::extension_stats(scan, self.focused_dir);
            self.ext_stats_dirty = false;
        }
        if self.cleanup_dirty && self.tab == ActiveTab::Cleanup {
            self.cleanup_cache = analytics::find_cleanup_targets(scan, self.focused_dir);
            self.cleanup_dirty = false;
        }
        if self.age_dirty && self.tab == ActiveTab::Cleanup {
            let now_secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs().min(u32::MAX as u64) as u32)
                .unwrap_or(0);
            self.age_cache = analytics::file_age_buckets(scan, self.focused_dir, now_secs);
            self.age_dirty = false;
        }
    }

    fn queue_delete_ids(&mut self, ids: Vec<NodeId>, mode: DeleteMode) {
        let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) else {
            return;
        };
        let Ok(guard) = scan_arc.read() else {
            return;
        };
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for id in ids {
            if !seen.insert(id) || id >= guard.nodes.len() || guard.node(id).is_deleted() {
                continue;
            }
            let n = guard.node(id);
            items.push(PendingDeleteItem {
                node_id: id,
                path: guard.path_of(id),
                size: n.size,
                file_count: n.file_count,
                dir_count: n.dir_count,
                is_dir: n.is_dir(),
            });
        }
        if !items.is_empty() {
            self.pending_delete = Some(PendingDeleteBatch {
                scan_gen: self.scan_gen,
                mode,
                confirm_permanent: false,
                items,
            });
        }
    }

    fn trigger_csv_export(&mut self, scope: NodeId) {
        if self.export_rx.is_some() {
            self.set_toast("이미 CSV 내보내기가 진행 중입니다", false);
            return;
        }
        let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) else {
            return;
        };
        let default_name = {
            let Ok(guard) = scan_arc.read() else {
                return;
            };
            let raw = guard.name(scope);
            let safe: String = raw
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            format!(
                "scout-{}.csv",
                if safe.is_empty() { "report" } else { &safe }
            )
        };

        let Some(save_path) = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .add_filter("CSV", &["csv"])
            .save_file()
        else {
            return;
        };

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = (|| -> Result<(PathBuf, u64), String> {
                let guard = scan_arc.read().map_err(|e| e.to_string())?;
                let file = File::create(&save_path).map_err(|e| e.to_string())?;
                let mut writer = BufWriter::new(file);
                use std::io::Write;
                writer
                    .write_all(&[0xEF, 0xBB, 0xBF])
                    .map_err(|e| e.to_string())?;
                let count =
                    analytics::export_csv(&guard, scope, &mut writer).map_err(|e| e.to_string())?;
                Ok((save_path, count))
            })();
            let _ = tx.send(result);
        });
        self.export_rx = Some(rx);
        self.set_toast("CSV 내보내는 중...", false);
    }

    fn handle_context_action(
        &mut self,
        ctx: &egui::Context,
        node_id: NodeId,
        action: ContextAction,
    ) {
        let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) else {
            return;
        };
        let (path, name, is_dir) = {
            let Ok(guard) = scan_arc.read() else {
                return;
            };
            if node_id >= guard.nodes.len() || guard.node(node_id).is_deleted() {
                return;
            }
            (
                guard.path_of(node_id),
                guard.name(node_id).to_string(),
                guard.node(node_id).is_dir(),
            )
        };

        match action {
            ContextAction::Open => {
                if let Err(err) = open_in_os(&path) {
                    self.set_toast(format!("열기 실패: {err}"), true);
                }
            }
            ContextAction::Reveal => {
                if let Err(err) = reveal_in_os(&path) {
                    self.set_toast(format!("탐색기 열기 실패: {err}"), true);
                }
            }
            ContextAction::CopyPath => {
                ctx.copy_text(path.display().to_string());
                self.set_toast(format!("경로 복사됨: {name}"), false);
            }
            ContextAction::LocateInTree => {
                if let Ok(guard) = scan_arc.read() {
                    gui_model::expand_ancestors(&guard, &mut self.expanded, node_id);
                    self.flat_rows = gui_model::flatten_tree(
                        &guard,
                        guard.root,
                        &self.expanded,
                        self.sort_col,
                        self.sort_dir,
                    );
                    self.tree_dirty = false;
                    let parent_dir = if is_dir {
                        Some(node_id)
                    } else {
                        guard.node(node_id).parent()
                    };
                    drop(guard);
                    self.tab = ActiveTab::Tree;
                    self.selected_node = Some(node_id);
                    self.selected_set.clear();
                    self.selected_set.insert(node_id);
                    if let Some(pid) = parent_dir {
                        self.set_focused_dir(pid);
                    }
                    self.scroll_to_tree_row =
                        self.flat_rows.iter().position(|r| r.node_id == node_id);
                }
            }
            ContextAction::FocusFolder => {
                if is_dir {
                    self.set_focused_dir(node_id);
                    self.selected_node = Some(node_id);
                }
            }
            ContextAction::RescanSubtree => {
                if is_dir {
                    self.start_subtree_rescan(node_id);
                }
            }
            ContextAction::ExportCsv => {
                self.trigger_csv_export(node_id);
            }
            ContextAction::DeleteToTrash => {
                if self.selected_set.contains(&node_id) && self.selected_set.len() > 1 {
                    let ids: Vec<NodeId> = self.selected_set.iter().copied().collect();
                    self.queue_delete_ids(ids, DeleteMode::Trash);
                } else {
                    self.queue_delete_ids(vec![node_id], DeleteMode::Trash);
                }
            }
            ContextAction::DeletePermanent => {
                if self.selected_set.contains(&node_id) && self.selected_set.len() > 1 {
                    let ids: Vec<NodeId> = self.selected_set.iter().copied().collect();
                    self.queue_delete_ids(ids, DeleteMode::Permanent);
                } else {
                    self.queue_delete_ids(vec![node_id], DeleteMode::Permanent);
                }
            }
        }
    }

    fn toggle_sort(&mut self, col: SortColumn) {
        if self.sort_col == col {
            self.sort_dir = match self.sort_dir {
                SortDir::Desc => SortDir::Asc,
                SortDir::Asc => SortDir::Desc,
            };
        } else {
            self.sort_col = col;
            self.sort_dir = if col == SortColumn::Name {
                SortDir::Asc
            } else {
                SortDir::Desc
            };
        }
        self.tree_dirty = true;
    }

    fn consume_shift_delete(ctx: &egui::Context) -> bool {
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::Delete) {
                return true;
            }
            // On Windows, egui-winit translates Shift+Delete into Event::Cut.
            if i.modifiers.shift && !i.modifiers.ctrl && !i.modifiers.command {
                let mut found = false;
                i.events.retain(|ev| {
                    if matches!(ev, egui::Event::Cut) {
                        found = true;
                        false
                    } else {
                        true
                    }
                });
                return found;
            }
            false
        })
    }

    /// Spotlight/Raycast keyboard flow in Search tab (works even while search input is focused!).
    fn handle_search_keyboard(
        &mut self,
        ctx: &egui::Context,
        deferred_action: &mut Option<(NodeId, ContextAction)>,
    ) {
        if self.tab != ActiveTab::Search
            || self.pending_delete.is_some()
            || self.pending_empty_bin.is_some()
            || self.search_hits_cache.is_empty()
        {
            return;
        }
        let max_idx = self.search_hits_cache.len() - 1;
        if self.search_selected_idx > max_idx {
            self.search_selected_idx = max_idx;
        }
        let in_text_input = ctx.wants_keyboard_input();

        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            self.search_selected_idx = (self.search_selected_idx + 1).min(max_idx);
            self.scroll_to_search_row = Some(self.search_selected_idx);
            let nid = self.search_hits_cache[self.search_selected_idx].node_id;
            self.selected_node = Some(nid);
            self.selected_set.clear();
            self.selected_set.insert(nid);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            self.search_selected_idx = self.search_selected_idx.saturating_sub(1);
            self.scroll_to_search_row = Some(self.search_selected_idx);
            let nid = self.search_hits_cache[self.search_selected_idx].node_id;
            self.selected_node = Some(nid);
            self.selected_set.clear();
            self.selected_set.insert(nid);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
            if let Some(hit) = self.search_hits_cache.get(self.search_selected_idx) {
                *deferred_action = Some((hit.node_id, ContextAction::Open));
            }
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            if let Some(hit) = self.search_hits_cache.get(self.search_selected_idx) {
                *deferred_action = Some((hit.node_id, ContextAction::LocateInTree));
            }
        } else if ctx.input_mut(|i| {
            i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Delete)
                || i.consume_key(Modifiers::ALT | Modifiers::SHIFT, Key::Delete)
        }) || (!in_text_input && Self::consume_shift_delete(ctx))
        {
            if let Some(hit) = self.search_hits_cache.get(self.search_selected_idx) {
                *deferred_action = Some((hit.node_id, ContextAction::DeletePermanent));
            }
        } else if ctx.input_mut(|i| {
            i.consume_key(Modifiers::COMMAND, Key::Delete)
                || i.consume_key(Modifiers::ALT, Key::Delete)
        }) || (!in_text_input && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)))
        {
            if let Some(hit) = self.search_hits_cache.get(self.search_selected_idx) {
                *deferred_action = Some((hit.node_id, ContextAction::DeleteToTrash));
            }
        }
    }

    fn handle_tree_keyboard(&mut self, ctx: &egui::Context, scan: &ScanResult) {
        if self.tab != ActiveTab::Tree
            || self.pending_delete.is_some()
            || self.pending_empty_bin.is_some()
            || ctx.wants_keyboard_input()
            || self.flat_rows.is_empty()
        {
            return;
        }

        let cur_idx = self
            .selected_node
            .and_then(|nid| self.flat_rows.iter().position(|r| r.node_id == nid));

        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            let next = match cur_idx {
                Some(i) => (i + 1).min(self.flat_rows.len() - 1),
                None => 0,
            };
            let row = &self.flat_rows[next];
            self.selected_node = Some(row.node_id);
            self.selected_set.clear();
            self.selected_set.insert(row.node_id);
            self.last_clicked_tree_row = Some(next);
            self.scroll_to_tree_row = Some(next);
            if row.is_dir {
                self.set_focused_dir(row.node_id);
            }
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            let prev = match cur_idx {
                Some(i) => i.saturating_sub(1),
                None => 0,
            };
            let row = &self.flat_rows[prev];
            self.selected_node = Some(row.node_id);
            self.selected_set.clear();
            self.selected_set.insert(row.node_id);
            self.last_clicked_tree_row = Some(prev);
            self.scroll_to_tree_row = Some(prev);
            if row.is_dir {
                self.set_focused_dir(row.node_id);
            }
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
            if let Some(i) = cur_idx {
                let row = self.flat_rows[i].clone();
                if row.has_children && !row.is_expanded {
                    self.expanded.insert(row.node_id);
                    self.tree_dirty = true;
                } else if row.is_expanded && i + 1 < self.flat_rows.len() {
                    let child = &self.flat_rows[i + 1];
                    self.selected_node = Some(child.node_id);
                    self.selected_set.clear();
                    self.selected_set.insert(child.node_id);
                    self.scroll_to_tree_row = Some(i + 1);
                }
            }
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
            if let Some(i) = cur_idx {
                let row = self.flat_rows[i].clone();
                if row.is_expanded {
                    self.expanded.remove(&row.node_id);
                    self.tree_dirty = true;
                } else if let Some(pid) = scan.node(row.node_id).parent() {
                    if pid != scan.root {
                        self.selected_node = Some(pid);
                        self.selected_set.clear();
                        self.selected_set.insert(pid);
                        self.set_focused_dir(pid);
                        self.scroll_to_tree_row =
                            self.flat_rows.iter().position(|r| r.node_id == pid);
                    }
                }
            }
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            if let Some(i) = cur_idx {
                let row = self.flat_rows[i].clone();
                if row.has_children {
                    if !self.expanded.remove(&row.node_id) {
                        self.expanded.insert(row.node_id);
                    }
                    self.tree_dirty = true;
                } else {
                    let path = scan.path_of(row.node_id);
                    let _ = open_in_os(&path);
                }
            }
        } else if Self::consume_shift_delete(ctx) {
            if !self.selected_set.is_empty() {
                let ids: Vec<NodeId> = self.selected_set.iter().copied().collect();
                self.queue_delete_ids(ids, DeleteMode::Permanent);
            } else if let Some(nid) = self.selected_node {
                self.queue_delete_ids(vec![nid], DeleteMode::Permanent);
            }
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
            if !self.selected_set.is_empty() {
                let ids: Vec<NodeId> = self.selected_set.iter().copied().collect();
                self.queue_delete_ids(ids, DeleteMode::Trash);
            } else if let Some(nid) = self.selected_node {
                self.queue_delete_ids(vec![nid], DeleteMode::Trash);
            }
        }
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let has_scan = self.scan.is_some();

        egui::TopBottomPanel::top("top_bar")
            .frame(
                egui::Frame::new()
                    .fill(p.bg_surface)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .inner_margin(egui::Margin::symmetric(12, 7)),
            )
            .show(ctx, |ui| {
                let mut drive_to_scan: Option<PathBuf> = None;
                let mut jump_dir: Option<NodeId> = None;
                let mut trigger_partial_rescan = false;

                let active_root = self
                    .active_scan
                    .as_ref()
                    .map(|a| a.path.clone())
                    .or_else(|| {
                        self.scan
                            .as_ref()
                            .and_then(|s| s.read().ok().map(|g| g.root_path.clone()))
                    });

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    for d in &self.drives {
                        let is_active = active_root.as_ref() == Some(&d.path);
                        let label = d.path.to_string_lossy();
                        let resp = ghost_button(ui, Icon::Drive, label.as_ref(), is_active, &p)
                            .on_hover_text(format!(
                                "{} ({}) — {} / {} ({:.1}% 사용)",
                                if d.label.is_empty() {
                                    "로컬 디스크"
                                } else {
                                    &d.label
                                },
                                d.fs_name,
                                format_size(d.used_bytes()),
                                format_size(d.total_bytes),
                                d.used_ratio() * 100.0
                            ));
                        if resp.clicked() {
                            drive_to_scan = Some(d.path.clone());
                        }
                    }

                    if ghost_button(ui, Icon::FolderOpen, "폴더 열기", false, &p).clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            drive_to_scan = Some(folder);
                        }
                    }

                    if let Some(scan_arc) = self.scan.as_ref().map(Arc::clone) {
                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        if let Ok(guard) = scan_arc.read() {
                            let mut chain = Vec::new();
                            let mut cur = self.focused_dir;
                            while cur < guard.nodes.len() {
                                let label = if cur == guard.root {
                                    guard.root_path.display().to_string()
                                } else {
                                    guard.name(cur).to_string()
                                };
                                chain.push((cur, label));
                                match guard.node(cur).parent() {
                                    Some(pid) => cur = pid,
                                    None => break,
                                }
                            }
                            chain.reverse();

                            let skip = chain.len().saturating_sub(4);
                            if skip > 0 {
                                ui.label(RichText::new("…").color(p.text_muted).size(13.0));
                                ui.label(RichText::new("›").color(p.text_muted).size(13.0));
                            }
                            for (i, (nid, label)) in chain.iter().skip(skip).enumerate() {
                                if i > 0 {
                                    ui.label(RichText::new("›").color(p.text_muted).size(13.0));
                                }
                                let is_last = skip + i + 1 == chain.len();
                                let txt = RichText::new(label).size(13.0).color(if is_last {
                                    p.text_primary
                                } else {
                                    p.text_secondary
                                });
                                let txt = if is_last { txt.strong() } else { txt };
                                let resp =
                                    ui.add(egui::Label::new(txt).truncate().sense(Sense::click()));
                                if resp.clicked() {
                                    jump_dir = Some(*nid);
                                }
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;

                        let theme_icon = match self.theme_mode {
                            ThemeMode::Dark => Icon::Sun,
                            ThemeMode::Light => Icon::Moon,
                        };
                        let theme_tip = match self.theme_mode {
                            ThemeMode::Dark => "라이트 테마로 전환",
                            ThemeMode::Light => "다크 테마로 전환",
                        };
                        if ghost_button(ui, theme_icon, "", false, &p)
                            .on_hover_text(theme_tip)
                            .clicked()
                        {
                            self.theme_mode = match self.theme_mode {
                                ThemeMode::Dark => ThemeMode::Light,
                                ThemeMode::Light => ThemeMode::Dark,
                            };
                            self.theme_dirty = true;
                        }

                        // Recycle Bin status & empty button
                        let bin_empty =
                            self.recycle_bin.item_count == 0 && self.recycle_bin.total_bytes == 0;
                        let bin_label = if self.empty_bin_rx.is_some() {
                            "비우는 중…".to_string()
                        } else if bin_empty {
                            String::new()
                        } else {
                            format_size(self.recycle_bin.total_bytes)
                        };
                        let bin_tip = if bin_empty {
                            "Windows 휴지통 (비어 있음)".to_string()
                        } else {
                            format!(
                                "Windows 휴지통 비우기 (현재 {}개 · {})",
                                format_count(self.recycle_bin.item_count),
                                format_size(self.recycle_bin.total_bytes)
                            )
                        };
                        ui.add_enabled_ui(self.empty_bin_rx.is_none(), |ui| {
                            if ghost_button(ui, Icon::Trash, &bin_label, !bin_empty, &p)
                                .on_hover_text(bin_tip)
                                .clicked()
                            {
                                self.open_empty_bin_modal();
                            }
                        });

                        if has_scan {
                            if ghost_button(ui, Icon::Treemap, "", self.show_treemap, &p)
                                .on_hover_text("트리맵 패널 표시/숨기기")
                                .clicked()
                            {
                                self.show_treemap = !self.show_treemap;
                            }

                            let exporting = self.export_rx.is_some();
                            ui.add_enabled_ui(!exporting, |ui| {
                                if ghost_button(ui, Icon::Export, "", false, &p)
                                    .on_hover_text("현재 폴더 CSV 내보내기")
                                    .clicked()
                                {
                                    let scope = self.focused_dir;
                                    self.trigger_csv_export(scope);
                                }
                            });
                        }

                        if let Some(active) = &self.active_scan {
                            if primary_button(
                                ui,
                                Some(Icon::Close),
                                "스캔 취소",
                                p.danger,
                                Color32::WHITE,
                            )
                            .clicked()
                            {
                                active.progress.cancel();
                            }
                        } else if let Some(root_path) = active_root.clone() {
                            let is_sub = self.scan.as_ref().is_some_and(|s| {
                                s.read().ok().is_some_and(|g| self.focused_dir != g.root)
                            });
                            let tip = if is_sub {
                                "현재 폴더만 부분 재스캔 (Shift+클릭 시 전체 재스캔)"
                            } else {
                                "다시 스캔 (F5)"
                            };
                            if ghost_button(ui, Icon::Refresh, "", false, &p)
                                .on_hover_text(tip)
                                .clicked()
                            {
                                if is_sub && !ctx.input(|i| i.modifiers.shift) {
                                    trigger_partial_rescan = true;
                                } else {
                                    drive_to_scan = Some(root_path);
                                }
                            }
                        }

                        #[cfg(target_os = "windows")]
                        if self.mft_elevated {
                            let resp = ui
                                .allocate_ui_with_layout(
                                    Vec2::new(46.0, 28.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let (dot_r, _) = ui.allocate_exact_size(
                                            Vec2::splat(8.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().circle_filled(dot_r.center(), 3.2, p.success);
                                        ui.label(
                                            RichText::new("MFT")
                                                .size(12.0)
                                                .color(p.text_muted),
                                        );
                                    },
                                )
                                .response;
                            resp.on_hover_text("관리자 권한 — NTFS MFT 초고속 스캔 활성");
                        } else if ghost_button(ui, Icon::Bolt, "MFT", false, &p)
                            .on_hover_text(
                                "관리자 권한으로 다시 실행해 C:\\ 전체를 2~4초 만에 스캔합니다",
                            )
                            .clicked()
                        {
                            match mft::relaunch_elevated(active_root.as_deref()) {
                                Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                                Err(err) => self.set_toast(err.to_string(), true),
                            }
                        }

                        if has_scan {
                            ui.add_space(6.0);
                            let search_id = Id::new("scout_search_box");
                            let focus_now = std::mem::take(&mut self.focus_search_next);
                            let (changed, cleared) = search_input(
                                ui,
                                &mut self.query,
                                search_id,
                                280.0,
                                focus_now,
                                &p,
                            );
                            if cleared {
                                self.clear_search();
                            } else if changed {
                                self.sync_search_tab();
                                self.schedule_search(false);
                            }
                        }
                    });
                });

                if trigger_partial_rescan {
                    self.start_subtree_rescan(self.focused_dir);
                }
                if let Some(path) = drive_to_scan {
                    self.start_scan(path);
                }
                if let Some(dir_id) = jump_dir {
                    self.set_focused_dir(dir_id);
                    self.selected_node = Some(dir_id);
                }
            });
    }

    fn render_status_bar(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::new()
                    .fill(p.bg_surface)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .inner_margin(egui::Margin::symmetric(12, 5)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(active) = &self.active_scan {
                        let snap = active.progress.snapshot();
                        let elapsed = active.started.elapsed().as_secs_f32();
                        let tag = if active.progress.is_mft_mode() {
                            "MFT 고속 스캔"
                        } else {
                            "스캔 중"
                        };
                        ui.spinner();
                        ui.label(
                            RichText::new(format!(
                                "{tag}: {}  |  파일 {} · 폴더 {} · {}  |  {elapsed:.1}초",
                                active.path.display(),
                                format_count(snap.scanned_files),
                                format_count(snap.scanned_dirs),
                                format_size(snap.scanned_bytes),
                            ))
                            .color(p.accent)
                            .size(12.0),
                        );
                    } else if let Some(scan_lock) = &self.scan {
                        if let Ok(guard) = scan_lock.read() {
                            let root = guard.node(guard.root);
                            let tag = if guard.used_mft { "MFT" } else { "FS" };
                            ui.label(
                                RichText::new(format!(
                                    "{}  |  총 {}  |  파일 {} · 폴더 {}  |  {:.2}초 [{tag}]  |  인덱스 {}  |  건너뜀 {}",
                                    guard.root_path.display(),
                                    format_size(root.size),
                                    format_count(root.file_count as u64),
                                    format_count(root.dir_count as u64),
                                    guard.elapsed_ms as f64 / 1000.0,
                                    format_size(guard.approx_memory_bytes() as u64),
                                    guard.skipped_errors,
                                ))
                                .color(p.text_secondary)
                                .size(12.0),
                            );
                        }
                    } else {
                        ui.label(
                            RichText::new("드라이브, 빠른 접근 또는 최근 폴더를 선택해 분석을 시작하세요.")
                                .color(p.text_muted)
                                .size(12.0),
                        );
                    }

                    if let Some(toast) = &self.toast {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let color = if toast.is_error { p.danger } else { p.success };
                            ui.label(RichText::new(&toast.text).color(color).strong().size(12.0));
                        });
                    }
                });
            });
    }

    fn render_welcome(&mut self, ui: &mut Ui) {
        let p = self.palette;

        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(46.0);
                ui.label(RichText::new("Scout").size(30.0).strong().color(p.text_primary));
                ui.add_space(6.0);
                ui.label(
                    RichText::new("디스크 용량 분석 · 중복 파일 정리 · 즉시 파일 검색")
                        .size(13.0)
                        .color(p.text_secondary),
                );
                ui.add_space(28.0);
            });

            if let Some(active) = &self.active_scan {
                let snap = active.progress.snapshot();
                let elapsed = active.started.elapsed().as_secs_f32();
                let live_top = active.progress.live_top_snapshot();
                let is_mft = active.progress.is_mft_mode();

                ui.vertical_centered(|ui| {
                    egui::Frame::new()
                        .fill(p.bg_surface)
                        .stroke(Stroke::new(1.0_f32, p.border_strong))
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::same(20))
                        .show(ui, |ui| {
                            ui.set_max_width(620.0);
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new(format!(
                                        "{} {} 중... ({elapsed:.1}초)",
                                        active.path.display(),
                                        if is_mft { "NTFS MFT 고속 스캔" } else { "스캔" }
                                    ))
                                    .size(15.0)
                                    .strong()
                                    .color(p.text_primary),
                                );
                            });
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!(
                                    "발견된 파일 {}개 · 폴더 {}개 · 누적 {}",
                                    format_count(snap.scanned_files),
                                    format_count(snap.scanned_dirs),
                                    format_size(snap.scanned_bytes),
                                ))
                                .color(p.accent),
                            );

                            if !live_top.is_empty() {
                                ui.add_space(12.0);
                                ui.separator();
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("실시간 상위 폴더 용량")
                                        .size(12.0)
                                        .color(p.text_muted),
                                );
                                ui.add_space(4.0);
                                let max_sz = live_top[0].1.max(1);
                                for (name, sz) in live_top.iter().take(8) {
                                    ui.horizontal(|ui| {
                                        ui.add_sized(
                                            [160.0, 18.0],
                                            egui::Label::new(
                                                RichText::new(name).color(p.text_primary),
                                            )
                                            .truncate(),
                                        );
                                        let ratio = (*sz as f64 / max_sz as f64) as f32;
                                        paint_usage_bar(ui, ratio, 260.0, 10.0, &p);
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format_size(*sz))
                                                        .color(p.text_secondary),
                                                );
                                            },
                                        );
                                    });
                                }
                            }
                        });
                });
                return;
            }

            // Centered 660px dashboard container
            let mut target_to_scan: Option<PathBuf> = None;
            let container_w = 660.0_f32.min(ui.available_width() - 32.0).max(320.0);
            let side_pad = ((ui.available_width() - container_w) * 0.5).max(16.0);

            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                ui.vertical(|ui| {
                    ui.set_width(container_w);

                    // 1) Drives & Folder Picker
                    ui.label(RichText::new("드라이브").size(12.0).color(p.text_muted));
                    ui.add_space(6.0);
                    let card_w = ((container_w - 12.0) * 0.5).max(240.0);
                    let inner_w = card_w - 32.0;
                    let card_h = 110.0_f32;

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(12.0, 12.0);
                        for d in &self.drives {
                            let ratio = d.used_ratio();
                            let card = egui::Frame::new()
                                .fill(p.bg_surface)
                                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::same(16));

                            let resp = card
                                .show(ui, |ui| {
                                    ui.vertical(|ui| {
                                        ui.set_width(inner_w);
                                        ui.set_min_height(card_h - 32.0);

                                        ui.horizontal(|ui| {
                                            let (ic_r, _) = ui.allocate_exact_size(
                                                Vec2::splat(18.0),
                                                Sense::hover(),
                                            );
                                            paint_icon(
                                                ui.painter(),
                                                ic_r,
                                                Icon::Drive,
                                                p.text_secondary,
                                            );
                                            ui.label(
                                                RichText::new(d.path.to_string_lossy().as_ref())
                                                    .size(18.0)
                                                    .strong()
                                                    .color(p.text_primary),
                                            );
                                            if !d.label.is_empty() {
                                                ui.label(
                                                    RichText::new(&d.label)
                                                        .size(13.0)
                                                        .color(p.text_secondary),
                                                );
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if !d.fs_name.is_empty() {
                                                        ui.label(
                                                            RichText::new(&d.fs_name)
                                                                .size(12.0)
                                                                .color(p.text_muted),
                                                        );
                                                    }
                                                },
                                            );
                                        });

                                        ui.add_space(12.0);
                                        paint_usage_bar(ui, ratio, inner_w, 9.0, &p);
                                        ui.add_space(10.0);

                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} / {} ({:.1}%)",
                                                    format_size(d.used_bytes()),
                                                    format_size(d.total_bytes),
                                                    ratio * 100.0
                                                ))
                                                .size(12.0)
                                                .color(p.text_secondary),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "여유 {}",
                                                            format_size(d.free_bytes)
                                                        ))
                                                        .size(12.0)
                                                        .strong()
                                                        .color(p.success),
                                                    );
                                                },
                                            );
                                        });
                                    });
                                })
                                .response
                                .interact(Sense::click());

                            if resp.hovered() {
                                ui.painter().rect_stroke(
                                    resp.rect,
                                    10.0,
                                    Stroke::new(1.5_f32, p.accent),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            if resp.clicked() {
                                target_to_scan = Some(d.path.clone());
                            }
                        }

                        // Folder picker card
                        let pick_card = egui::Frame::new()
                            .fill(p.bg_elevated)
                            .stroke(Stroke::new(1.0_f32, p.border_strong))
                            .corner_radius(10.0)
                            .inner_margin(egui::Margin::same(16));
                        let pick_resp = pick_card
                            .show(ui, |ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(inner_w, card_h - 32.0),
                                    egui::Layout::top_down(egui::Align::Center),
                                    |ui| {
                                        ui.add_space(12.0);
                                        let (ic_r, _) = ui.allocate_exact_size(
                                            Vec2::splat(20.0),
                                            Sense::hover(),
                                        );
                                        paint_icon(
                                            ui.painter(),
                                            ic_r,
                                            Icon::FolderOpen,
                                            p.text_secondary,
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new("특정 폴더 분석")
                                                .size(14.0)
                                                .strong()
                                                .color(p.text_primary),
                                        );
                                        ui.label(
                                            RichText::new("원하는 디렉터리만 빠르게 스캔")
                                                .size(12.0)
                                                .color(p.text_muted),
                                        );
                                    },
                                );
                            })
                            .response
                            .interact(Sense::click());
                        if pick_resp.hovered() {
                            ui.painter().rect_stroke(
                                pick_resp.rect,
                                10.0,
                                Stroke::new(1.5_f32, p.accent),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if pick_resp.clicked() {
                            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                target_to_scan = Some(folder);
                            }
                        }
                    });

                    // 2) Quick Access Folders (Track A)
                    if !self.quick_folders.is_empty() {
                        ui.add_space(22.0);
                        ui.label(RichText::new("빠른 접근").size(12.0).color(p.text_muted));
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            for (label, path) in &self.quick_folders {
                                let resp = egui::Frame::new()
                                    .fill(p.bg_surface)
                                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                    .corner_radius(7.0)
                                    .inner_margin(egui::Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            paint_folder_icon(ui, p.folder_color, false);
                                            ui.label(
                                                RichText::new(*label)
                                                    .size(13.0)
                                                    .color(p.text_primary),
                                            );
                                        });
                                    })
                                    .response
                                    .interact(Sense::click())
                                    .on_hover_text(path.display().to_string());
                                if resp.hovered() {
                                    ui.painter().rect_stroke(
                                        resp.rect,
                                        7.0,
                                        Stroke::new(1.0_f32, p.border_strong),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                if resp.clicked() {
                                    target_to_scan = Some(path.clone());
                                }
                            }
                        });
                    }

                    // 3) Recent Scans (Track A)
                    if !self.recent_paths.is_empty() {
                        ui.add_space(22.0);
                        ui.label(RichText::new("최근 스캔").size(12.0).color(p.text_muted));
                        ui.add_space(6.0);
                        egui::Frame::new()
                            .fill(p.bg_surface)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.set_width(container_w - 16.0);
                                for path in &self.recent_paths {
                                    let row_resp = ui
                                        .horizontal(|ui| {
                                            ui.set_min_width(ui.available_width());
                                            paint_folder_icon(ui, p.folder_color, false);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(path.display().to_string())
                                                        .size(13.0)
                                                        .color(p.text_primary),
                                                )
                                                .truncate(),
                                            );
                                        })
                                        .response
                                        .interact(Sense::click());
                                    if row_resp.hovered() {
                                        ui.painter().rect_filled(
                                            row_resp.rect.expand2(Vec2::new(4.0, 2.0)),
                                            5.0,
                                            p.bg_hover,
                                        );
                                    }
                                    if row_resp.clicked() {
                                        target_to_scan = Some(path.clone());
                                    }
                                }
                            });
                    }
                });
            });

            if let Some(path) = target_to_scan {
                self.start_scan(path);
            }
        });
    }

    fn render_delete_modal(&mut self, ctx: &egui::Context) {
        let Some(pending) = &mut self.pending_delete else {
            return;
        };
        let p = self.palette;
        let mut confirmed = false;
        let mut cancelled = false;

        let total_size: u64 = pending.items.iter().map(|i| i.size).sum();
        let total_files: u64 = pending.items.iter().map(|i| i.file_count as u64).sum();
        let total_dirs: u64 = pending
            .items
            .iter()
            .map(|i| i.dir_count as u64 + u64::from(i.is_dir))
            .sum();

        let is_perm = pending.mode == DeleteMode::Permanent;
        let win_title = if is_perm {
            "영구 삭제 확인"
        } else {
            "삭제 확인"
        };

        egui::Window::new(win_title)
            .id(Id::new("scout_delete_modal"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(470.0);

                // Delete mode selector (Trash vs Permanent)
                ui.horizontal(|ui| {
                    let prev_mode = pending.mode;
                    ui.radio_value(
                        &mut pending.mode,
                        DeleteMode::Trash,
                        "휴지통으로 이동 (복구 가능)",
                    );
                    ui.add_space(10.0);
                    ui.radio_value(
                        &mut pending.mode,
                        DeleteMode::Permanent,
                        RichText::new("영구 삭제 (복구 불가)").color(p.danger),
                    );
                    if pending.mode != prev_mode {
                        pending.confirm_permanent = false;
                    }
                });
                ui.add_space(8.0);

                let is_perm_now = pending.mode == DeleteMode::Permanent;
                if is_perm_now {
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(239, 88, 88, 28))
                        .stroke(Stroke::new(1.0_f32, p.danger))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                RichText::new(format!(
                                    "경고: 선택한 {}개 항목을 휴지통 없이 영구 삭제합니다. 삭제 후 복구할 수 없습니다.",
                                    pending.items.len()
                                ))
                                .strong()
                                .size(12.5)
                                .color(p.danger),
                            );
                        });
                } else {
                    ui.label(
                        RichText::new(format!(
                            "선택한 {}개 항목을 Windows 휴지통으로 이동합니다.",
                            pending.items.len()
                        ))
                        .strong()
                        .size(13.5),
                    );
                }
                ui.add_space(8.0);

                egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                    for item in pending.items.iter().take(20) {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(item.path.display().to_string())
                                        .monospace()
                                        .size(12.0),
                                )
                                .truncate(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(format_size(item.size))
                                            .size(12.0)
                                            .color(p.text_secondary),
                                    );
                                },
                            );
                        });
                    }
                    if pending.items.len() > 20 {
                        ui.label(
                            RichText::new(format!("... 외 {}개 항목", pending.items.len() - 20))
                                .color(p.text_muted),
                        );
                    }
                });

                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "합계 용량: {} (파일 {}개 · 폴더 {}개)",
                        format_size(total_size),
                        format_count(total_files),
                        format_count(total_dirs),
                    ))
                    .color(p.warning)
                    .strong(),
                );

                if is_perm_now {
                    ui.add_space(8.0);
                    ui.checkbox(
                        &mut pending.confirm_permanent,
                        RichText::new("복구할 수 없음을 이해했으며 영구 삭제합니다")
                            .color(p.text_primary)
                            .size(12.5),
                    );
                }

                ui.add_space(12.0);
                let can_confirm = !is_perm_now || pending.confirm_permanent;
                if can_confirm && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    confirmed = true;
                }
                ui.horizontal(|ui| {
                    let btn_label = if is_perm_now {
                        "영구 삭제 실행 (Enter)"
                    } else {
                        "휴지통으로 이동 (Enter)"
                    };
                    let btn_bg = if is_perm_now { p.danger } else { p.accent };
                    ui.add_enabled_ui(can_confirm, |ui| {
                        if primary_button(ui, Some(Icon::Trash), btn_label, btn_bg, Color32::WHITE)
                            .clicked()
                        {
                            confirmed = true;
                        }
                    });
                    if ghost_button(ui, Icon::Close, "취소 (Esc)", false, &p).clicked() {
                        cancelled = true;
                    }
                });
            });

        if confirmed {
            if let Some(batch) = self.pending_delete.take() {
                let sgen = batch.scan_gen;
                let mode = batch.mode;
                let items: Vec<(NodeId, PathBuf)> = batch
                    .items
                    .into_iter()
                    .map(|i| (i.node_id, i.path))
                    .collect();
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let mut deleted_ids = Vec::new();
                    let mut errors = Vec::new();
                    for (nid, path) in items {
                        let res = match mode {
                            DeleteMode::Trash => trash::delete(&path).map_err(|e| e.to_string()),
                            DeleteMode::Permanent => {
                                win_native::permanent_delete_path(&path).map_err(|e| e.to_string())
                            }
                        };
                        match res {
                            Ok(()) => deleted_ids.push(nid),
                            Err(e) => errors.push(e),
                        }
                    }
                    let _ = tx.send(DeleteBatchReport {
                        scan_gen: sgen,
                        mode,
                        deleted_ids,
                        errors,
                    });
                });
                self.delete_rxs.push(rx);
                self.set_toast(
                    match mode {
                        DeleteMode::Trash => "휴지통으로 이동 중...",
                        DeleteMode::Permanent => "영구 삭제 중...",
                    },
                    false,
                );
            }
        } else if cancelled {
            self.pending_delete = None;
        }
    }

    fn render_empty_bin_modal(&mut self, ctx: &egui::Context) {
        let Some(info) = self.pending_empty_bin else {
            return;
        };
        let p = self.palette;
        let mut confirmed = false;
        let mut cancelled = false;

        egui::Window::new("Windows 휴지통 비우기")
            .id(Id::new("scout_empty_bin_modal"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(420.0);
                ui.label(
                    RichText::new(format!(
                        "Windows 휴지통에 있는 {}개 항목 ({})을 모두 영구 삭제합니다.",
                        format_count(info.item_count),
                        format_size(info.total_bytes),
                    ))
                    .strong()
                    .size(13.5),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("휴지통을 비우면 파일은 영구적으로 삭제되며 복구할 수 없습니다.")
                        .size(12.0)
                        .color(p.danger),
                );
                ui.add_space(14.0);
                if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    confirmed = true;
                }
                ui.horizontal(|ui| {
                    if primary_button(
                        ui,
                        Some(Icon::Trash),
                        "휴지통 비우기 (Enter)",
                        p.danger,
                        Color32::WHITE,
                    )
                    .clicked()
                    {
                        confirmed = true;
                    }
                    if ghost_button(ui, Icon::Close, "취소 (Esc)", false, &p).clicked() {
                        cancelled = true;
                    }
                });
            });

        if confirmed {
            self.pending_empty_bin = None;
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                let _ = tx.send(win_native::empty_recycle_bin());
            });
            self.empty_bin_rx = Some(rx);
            self.set_toast("Windows 휴지통 비우는 중...", false);
        } else if cancelled {
            self.pending_empty_bin = None;
        }
    }
}

impl eframe::App for ScoutGuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.theme_dirty || !self.titlebar_synced {
            if self.theme_dirty {
                self.palette = apply_theme(ctx, self.theme_mode);
                self.theme_dirty = false;
            }
            self.titlebar_synced =
                win_native::apply_windows_titlebar_theme(self.theme_mode == ThemeMode::Dark);
            if !self.titlebar_synced {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        self.poll_workers(ctx);

        // Global shortcuts
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) && self.scan.is_some() {
            self.focus_search_next = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if self.pending_delete.is_some() {
                self.pending_delete = None;
            } else if self.pending_empty_bin.is_some() {
                self.pending_empty_bin = None;
            } else if self.is_search_active() {
                self.clear_search();
            } else if !self.selected_set.is_empty() {
                self.selected_set.clear();
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5))
            && self.active_scan.is_none()
            && self.pending_delete.is_none()
            && self.pending_empty_bin.is_none()
        {
            let root = self
                .scan
                .as_ref()
                .and_then(|s| s.read().ok().map(|g| g.root_path.clone()));
            if let Some(path) = root {
                self.start_scan(path);
            }
        }

        let mut deferred_action: Option<(NodeId, ContextAction)> = None;
        if self.scan.is_some() {
            self.handle_search_keyboard(ctx, &mut deferred_action);
        }

        self.render_top_bar(ctx);
        self.render_status_bar(ctx);

        if self.scan.is_none() {
            let p = self.palette;
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(p.bg_canvas))
                .show(ctx, |ui| {
                    self.render_welcome(ui);
                });
            self.render_delete_modal(ctx);
            self.render_empty_bin_modal(ctx);
            return;
        }

        let p = self.palette;
        let scan_arc = Arc::clone(self.scan.as_ref().unwrap());

        let mut deferred_toggle_expand: Option<NodeId> = None;
        let mut deferred_focus_dir: Option<NodeId> = None;
        let mut deferred_sort: Option<SortColumn> = None;
        let mut deferred_ext_click: Option<String> = None;
        let mut deferred_batch_delete: Option<Vec<NodeId>> = None;
        let mut deferred_start_dup = false;
        let mut deferred_cancel_dup = false;
        let mut deferred_save_snap = false;
        let mut deferred_load_snap = false;
        let mut deferred_empty_bin = false;
        let mut deferred_refresh_bin = false;

        let mut next_tree_hover: Option<NodeId> = None;
        let mut next_treemap_hover: Option<NodeId> = None;

        if let Ok(guard) = scan_arc.read() {
            self.handle_tree_keyboard(ctx, &guard);

            // Right Panel: 2-Level Nested Cushion Treemap with Cross-Hover
            if self.show_treemap {
                egui::SidePanel::right("treemap_panel")
                    .resizable(true)
                    .default_width(450.0)
                    .min_width(250.0)
                    .frame(
                        egui::Frame::new()
                            .fill(p.bg_surface)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .inner_margin(egui::Margin::same(10)),
                    )
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("트리맵")
                                    .strong()
                                    .size(13.0)
                                    .color(p.text_primary),
                            );
                            let focus_node = guard.node(self.focused_dir);
                            if let Some(parent_id) = focus_node.parent() {
                                if ghost_button(ui, Icon::ArrowUp, "상위", false, &p).clicked() {
                                    deferred_focus_dir = Some(parent_id);
                                }
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{} · {}",
                                        guard.name(self.focused_dir),
                                        format_size(focus_node.size)
                                    ))
                                    .color(p.text_muted)
                                    .size(12.0),
                                )
                                .truncate(),
                            );
                        });
                        ui.add_space(6.0);

                        let avail = ui.available_rect_before_wrap();
                        let rect_changed = (avail.min - self.treemap_last_rect.min).length_sq()
                            > 0.5
                            || (avail.max - self.treemap_last_rect.max).length_sq() > 0.5;
                        if self.treemap_dirty || rect_changed {
                            self.treemap_tiles_cache = analytics::nested_treemap_layout(
                                &guard,
                                self.focused_dir,
                                Rect2D {
                                    x: avail.left(),
                                    y: avail.top(),
                                    w: avail.width(),
                                    h: avail.height(),
                                },
                                48,
                                16,
                            );
                            self.treemap_last_rect = avail;
                            self.treemap_dirty = false;
                        }

                        let tm_out = treemap::draw_treemap(
                            ui,
                            &guard,
                            &self.treemap_tiles_cache,
                            self.selected_node,
                            self.hovered_tree_node,
                            avail,
                            &p,
                        );
                        next_treemap_hover = tm_out.hovered;
                        match tm_out.event {
                            treemap::TreemapEvent::None => {}
                            treemap::TreemapEvent::Select(nid) => {
                                self.selected_node = Some(nid);
                                self.selected_set.clear();
                                self.selected_set.insert(nid);
                            }
                            treemap::TreemapEvent::DrillIn(nid) => {
                                deferred_focus_dir = Some(nid);
                                self.selected_node = Some(nid);
                            }
                            treemap::TreemapEvent::ContextAction(nid, act) => {
                                deferred_action = Some((nid, act));
                            }
                        }
                    });
            }

            // Central Workspace
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(p.bg_canvas)
                        .inner_margin(egui::Margin::same(10)),
                )
                .show(ctx, |ui| {
                    // Clean underline tabs
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (tab_id, icon, label) in [
                            (ActiveTab::Tree, Icon::Tree, "트리"),
                            (ActiveTab::TopFiles, Icon::TopList, "대용량 Top 100"),
                            (ActiveTab::Extensions, Icon::Pie, "확장자 & 차트"),
                            (ActiveTab::Duplicates, Icon::Duplicate, "중복 파일"),
                            (ActiveTab::Cleanup, Icon::Cleanup, "정리 · 연령 · 비교"),
                        ] {
                            if underline_tab(ui, icon, label, self.tab == tab_id, &p).clicked() {
                                self.tab = tab_id;
                            }
                        }

                        if self.is_search_active() {
                            let lbl = format!(
                                "검색 ({})",
                                if self.search_dirty || self.search_rx.is_some() {
                                    "…".to_string()
                                } else {
                                    self.search_hits_cache.len().to_string()
                                }
                            );
                            if underline_tab(
                                ui,
                                Icon::Search,
                                &lbl,
                                self.tab == ActiveTab::Search,
                                &p,
                            )
                            .clicked()
                            {
                                self.tab = ActiveTab::Search;
                            }
                        }

                        if self.selected_set.len() >= 2
                            && matches!(
                                self.tab,
                                ActiveTab::Tree | ActiveTab::TopFiles | ActiveTab::Search
                            )
                        {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ghost_button(ui, Icon::Close, "해제", false, &p).clicked() {
                                        self.selected_set.clear();
                                    }
                                    let sel_bytes: u64 = self
                                        .selected_set
                                        .iter()
                                        .filter(|&&id| id < guard.nodes.len())
                                        .map(|&id| guard.node(id).size)
                                        .sum();
                                    if primary_button(
                                        ui,
                                        Some(Icon::Trash),
                                        &format!(
                                            "{}개 삭제 ({})",
                                            self.selected_set.len(),
                                            format_size(sel_bytes)
                                        ),
                                        p.danger,
                                        Color32::WHITE,
                                    )
                                    .clicked()
                                    {
                                        deferred_batch_delete =
                                            Some(self.selected_set.iter().copied().collect());
                                    }
                                },
                            );
                        }
                    });
                    let sep_rect = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover())
                        .0;
                    ui.painter().rect_filled(sep_rect, 0.0, p.border_subtle);
                    ui.add_space(6.0);

                    self.ensure_caches(&guard);

                    match self.tab {
                        ActiveTab::Tree => {
                            // Compact Folder Summary Strip (Track A)
                            let cur = guard.node(self.focused_dir);
                            let root_sz = guard.node(guard.root).size;
                            let share_root = if root_sz > 0 {
                                (cur.size as f64 / root_sz as f64) * 100.0
                            } else {
                                0.0
                            };
                            egui::Frame::new()
                                .fill(p.bg_surface)
                                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                .corner_radius(6.0)
                                .inner_margin(egui::Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        paint_folder_icon(ui, p.folder_color, true);
                                        ui.label(
                                            RichText::new(guard.name(self.focused_dir))
                                                .strong()
                                                .size(13.0)
                                                .color(p.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "{} ({share_root:.1}%)  ·  파일 {}  ·  폴더 {}",
                                                format_size(cur.size),
                                                format_count(cur.file_count as u64),
                                                format_count(cur.dir_count as u64),
                                            ))
                                            .size(12.0)
                                            .color(p.text_secondary),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new("↑↓ 이동 · →← 펼침 · Del 휴지통 · Shift+Del 영구삭제")
                                                        .size(11.0)
                                                        .color(p.text_muted),
                                                );
                                            },
                                        );
                                    });
                                });
                            ui.add_space(6.0);

                            let scroll_target = self.scroll_to_tree_row.take();
                            let mut builder = TableBuilder::new(ui)
                                .striped(true)
                                .resizable(true)
                                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                                .column(Column::remainder().at_least(220.0))
                                .column(Column::initial(96.0).at_least(72.0))
                                .column(Column::initial(90.0).at_least(74.0))
                                .column(Column::initial(58.0).at_least(48.0))
                                .column(Column::initial(72.0).at_least(52.0))
                                .column(Column::initial(64.0).at_least(48.0))
                                .column(Column::initial(122.0).at_least(108.0))
                                .sense(Sense::click());
                            if let Some(row_idx) = scroll_target {
                                builder = builder.scroll_to_row(row_idx, Some(egui::Align::Center));
                            }

                            let sort_col = self.sort_col;
                            let sort_dir = self.sort_dir;
                            let mods = ctx.input(|i| i.modifiers);
                            let ext_hover = self.hovered_treemap_node;

                            builder
                                .header(28.0, |mut header| {
                                    for (col, title, right_align) in [
                                        (SortColumn::Name, "이름", false),
                                        (SortColumn::Size, "점유율", false),
                                        (SortColumn::Size, "크기", true),
                                        (SortColumn::Size, "비율", true),
                                        (SortColumn::Files, "파일", true),
                                        (SortColumn::Dirs, "폴더", true),
                                        (SortColumn::Modified, "수정일", false),
                                    ] {
                                        header.col(|ui| {
                                            let r = ui.max_rect();
                                            ui.painter().rect_filled(r, 0.0, p.bg_surface);
                                            ui.painter().line_segment(
                                                [r.left_bottom(), r.right_bottom()],
                                                Stroke::new(1.0_f32, p.border_subtle),
                                            );
                                            let arrow = if sort_col == col
                                                && title != "점유율"
                                                && title != "비율"
                                            {
                                                match sort_dir {
                                                    SortDir::Desc => " ↓",
                                                    SortDir::Asc => " ↑",
                                                }
                                            } else {
                                                ""
                                            };
                                            let mut draw_btn = |ui: &mut Ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(format!(
                                                                "{title}{arrow}"
                                                            ))
                                                            .strong()
                                                            .size(12.0)
                                                            .color(p.text_secondary),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .clicked()
                                                {
                                                    deferred_sort = Some(col);
                                                }
                                            };
                                            if right_align {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    draw_btn,
                                                );
                                            } else {
                                                draw_btn(ui);
                                            }
                                        });
                                    }
                                })
                                .body(|body| {
                                    body.rows(27.0, self.flat_rows.len(), |mut row| {
                                        let r_idx = row.index();
                                        let r = &self.flat_rows[r_idx];
                                        let nid = r.node_id;
                                        let node = guard.node(nid);
                                        let ratio = if r.parent_size > 0 {
                                            (node.size as f32 / r.parent_size as f32)
                                                .clamp(0.0, 1.0)
                                        } else {
                                            0.0
                                        };
                                        let is_sel = self.selected_node == Some(nid)
                                            || self.selected_set.contains(&nid)
                                            || ext_hover == Some(nid);
                                        row.set_selected(is_sel);

                                        row.col(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            ui.add_space(r.depth as f32 * 16.0);
                                            if paint_chevron_button(
                                                ui,
                                                r.has_children,
                                                r.is_expanded,
                                                &p,
                                            ) {
                                                deferred_toggle_expand = Some(nid);
                                            }
                                            if r.is_dir {
                                                paint_folder_icon(
                                                    ui,
                                                    p.folder_color,
                                                    r.is_expanded,
                                                );
                                            } else {
                                                let ext = file_extension(guard.name(nid))
                                                    .to_ascii_lowercase();
                                                paint_file_icon(ui, ext_color(&ext), &p);
                                            }
                                            let name_text = if r.is_dir {
                                                RichText::new(guard.name(nid))
                                                    .color(p.text_primary)
                                                    .strong()
                                            } else {
                                                RichText::new(guard.name(nid))
                                                    .color(p.text_primary)
                                            };
                                            ui.add(egui::Label::new(name_text).truncate())
                                                .on_hover_text(guard.name(nid));
                                        });

                                        row.col(|ui| {
                                            let w = (ui.available_width() - 6.0).max(40.0);
                                            paint_usage_bar(ui, ratio, w, 9.0, &p);
                                        });

                                        row.col(|ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format_size(node.size))
                                                            .monospace()
                                                            .size(12.0)
                                                            .color(p.text_primary),
                                                    );
                                                },
                                            );
                                        });

                                        row.col(|ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{:>4.1}%",
                                                            ratio * 100.0
                                                        ))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(p.text_secondary),
                                                    );
                                                },
                                            );
                                        });

                                        row.col(|ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format_count(
                                                            node.file_count as u64,
                                                        ))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(p.text_secondary),
                                                    );
                                                },
                                            );
                                        });

                                        row.col(|ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format_count(
                                                            node.dir_count as u64,
                                                        ))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(p.text_muted),
                                                    );
                                                },
                                            );
                                        });

                                        row.col(|ui| {
                                            ui.label(
                                                RichText::new(format_timestamp_local(
                                                    node.modified_secs,
                                                ))
                                                .monospace()
                                                .size(12.0)
                                                .color(p.text_muted),
                                            );
                                        });

                                        let resp = row.response();
                                        if resp.hovered() {
                                            next_tree_hover = Some(nid);
                                        }
                                        if resp.double_clicked() && r.has_children {
                                            deferred_toggle_expand = Some(nid);
                                        } else if resp.clicked() {
                                            if mods.shift {
                                                if let Some(anchor) = self.last_clicked_tree_row {
                                                    let lo = anchor.min(r_idx);
                                                    let hi = anchor.max(r_idx);
                                                    for row_i in lo..=hi {
                                                        self.selected_set
                                                            .insert(self.flat_rows[row_i].node_id);
                                                    }
                                                }
                                                self.selected_node = Some(nid);
                                            } else if mods.command || mods.ctrl {
                                                if !self.selected_set.remove(&nid) {
                                                    self.selected_set.insert(nid);
                                                }
                                                self.selected_node = Some(nid);
                                                self.last_clicked_tree_row = Some(r_idx);
                                            } else {
                                                self.selected_set.clear();
                                                self.selected_set.insert(nid);
                                                self.selected_node = Some(nid);
                                                self.last_clicked_tree_row = Some(r_idx);
                                                if r.is_dir {
                                                    deferred_focus_dir = Some(nid);
                                                }
                                            }
                                        }
                                        resp.context_menu(|ui| {
                                            if let Some(act) =
                                                node_context_menu(ui, &guard, nid, false)
                                            {
                                                deferred_action = Some((nid, act));
                                            }
                                        });
                                    });
                                });
                        }

                        ActiveTab::TopFiles => {
                            render_scope_banner(
                                ui,
                                &guard,
                                self.focused_dir,
                                &p,
                                &mut deferred_focus_dir,
                            );
                            let scope_size = guard.node(self.focused_dir).size;
                            let mods = ctx.input(|i| i.modifiers);

                            TableBuilder::new(ui)
                                .striped(true)
                                .resizable(true)
                                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                                .column(Column::initial(84.0).at_least(64.0))
                                .column(Column::initial(88.0).at_least(72.0))
                                .column(Column::initial(58.0).at_least(48.0))
                                .column(Column::initial(200.0).at_least(120.0))
                                .column(Column::remainder().at_least(180.0))
                                .column(Column::initial(122.0).at_least(108.0))
                                .sense(Sense::click())
                                .header(28.0, |mut header| {
                                    for h in ["점유율", "크기", "비율", "파일명", "경로", "수정일"] {
                                        header.col(|ui| {
                                            let r = ui.max_rect();
                                            ui.painter().rect_filled(r, 0.0, p.bg_surface);
                                            ui.painter().line_segment(
                                                [r.left_bottom(), r.right_bottom()],
                                                Stroke::new(1.0_f32, p.border_subtle),
                                            );
                                            ui.label(
                                                RichText::new(h)
                                                    .strong()
                                                    .size(12.0)
                                                    .color(p.text_secondary),
                                            );
                                        });
                                    }
                                })
                                .body(|body| {
                                    body.rows(27.0, self.top_files_cache.len(), |mut row| {
                                        let nid = self.top_files_cache[row.index()];
                                        let node = guard.node(nid);
                                        let ratio = if scope_size > 0 {
                                            (node.size as f32 / scope_size as f32).clamp(0.0, 1.0)
                                        } else {
                                            0.0
                                        };
                                        row.set_selected(
                                            self.selected_node == Some(nid)
                                                || self.selected_set.contains(&nid),
                                        );

                                        row.col(|ui| {
                                            let w = (ui.available_width() - 6.0).max(40.0);
                                            paint_usage_bar(ui, ratio, w, 9.0, &p);
                                        });
                                        row.col(|ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format_size(node.size))
                                                            .monospace()
                                                            .size(12.0),
                                                    );
                                                },
                                            );
                                        });
                                        row.col(|ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{:>4.1}%",
                                                            ratio * 100.0
                                                        ))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(p.text_secondary),
                                                    );
                                                },
                                            );
                                        });
                                        row.col(|ui| {
                                            let ext = file_extension(guard.name(nid))
                                                .to_ascii_lowercase();
                                            paint_file_icon(ui, ext_color(&ext), &p);
                                            ui.add(egui::Label::new(guard.name(nid)).truncate())
                                                .on_hover_text(guard.name(nid));
                                        });
                                        row.col(|ui| {
                                            let rel =
                                                guard.rel_path_of(nid).display().to_string();
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&rel).color(p.text_secondary),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(rel);
                                        });
                                        row.col(|ui| {
                                            ui.label(
                                                RichText::new(format_timestamp_local(
                                                    node.modified_secs,
                                                ))
                                                .monospace()
                                                .size(12.0)
                                                .color(p.text_muted),
                                            );
                                        });

                                        let resp = row.response();
                                        if resp.clicked() {
                                            if mods.command || mods.ctrl {
                                                if !self.selected_set.remove(&nid) {
                                                    self.selected_set.insert(nid);
                                                }
                                            } else {
                                                self.selected_set.clear();
                                                self.selected_set.insert(nid);
                                            }
                                            self.selected_node = Some(nid);
                                        }
                                        if resp.double_clicked() {
                                            deferred_action =
                                                Some((nid, ContextAction::LocateInTree));
                                        }
                                        resp.context_menu(|ui| {
                                            if let Some(act) =
                                                node_context_menu(ui, &guard, nid, true)
                                            {
                                                deferred_action = Some((nid, act));
                                            }
                                        });
                                    });
                                });
                        }

                        ActiveTab::Extensions => {
                            render_scope_banner(
                                ui,
                                &guard,
                                self.focused_dir,
                                &p,
                                &mut deferred_focus_dir,
                            );
                            let scope_size = guard.node(self.focused_dir).size;

                            ui.horizontal_top(|ui| {
                                egui::Frame::new()
                                    .fill(p.bg_surface)
                                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.set_width(250.0);
                                        ui.vertical_centered(|ui| {
                                            ui.label(
                                                RichText::new("확장자별 용량 분포")
                                                    .strong()
                                                    .size(13.0),
                                            );
                                            ui.add_space(4.0);
                                            if let Some(ext) = charts::draw_extension_donut(
                                                ui,
                                                &self.ext_stats_cache,
                                                scope_size,
                                                &p,
                                            ) {
                                                deferred_ext_click = Some(ext);
                                            }
                                        });
                                    });

                                ui.add_space(6.0);

                                ui.vertical(|ui| {
                                    TableBuilder::new(ui)
                                        .striped(true)
                                        .resizable(true)
                                        .cell_layout(egui::Layout::left_to_right(
                                            egui::Align::Center,
                                        ))
                                        .column(Column::initial(96.0).at_least(72.0))
                                        .column(Column::remainder().at_least(70.0))
                                        .column(Column::initial(80.0).at_least(68.0))
                                        .column(Column::initial(52.0).at_least(44.0))
                                        .column(Column::initial(72.0).at_least(56.0))
                                        .sense(Sense::click())
                                        .header(28.0, |mut header| {
                                            for (h, right) in [
                                                ("확장자", false),
                                                ("점유율", false),
                                                ("합계", true),
                                                ("비율", true),
                                                ("파일 수", true),
                                            ] {
                                                header.col(|ui| {
                                                    let r = ui.max_rect();
                                                    ui.painter().rect_filled(r, 0.0, p.bg_surface);
                                                    ui.painter().line_segment(
                                                        [r.left_bottom(), r.right_bottom()],
                                                        Stroke::new(1.0_f32, p.border_subtle),
                                                    );
                                                    let lbl = RichText::new(h)
                                                        .strong()
                                                        .size(12.0)
                                                        .color(p.text_secondary);
                                                    if right {
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.label(lbl);
                                                            },
                                                        );
                                                    } else {
                                                        ui.label(lbl);
                                                    }
                                                });
                                            }
                                        })
                                        .body(|body| {
                                            body.rows(26.0, self.ext_stats_cache.len(), |mut row| {
                                                let st = &self.ext_stats_cache[row.index()];
                                                let ratio = if scope_size > 0 {
                                                    (st.total_size as f32 / scope_size as f32)
                                                        .clamp(0.0, 1.0)
                                                } else {
                                                    0.0
                                                };
                                                let ext_label = if st.ext.is_empty() {
                                                    "(없음)".to_string()
                                                } else {
                                                    format!(".{}", st.ext)
                                                };

                                                row.col(|ui| {
                                                    paint_file_icon(ui, ext_color(&st.ext), &p);
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&ext_label).strong(),
                                                        )
                                                        .truncate(),
                                                    );
                                                });
                                                row.col(|ui| {
                                                    let w = (ui.available_width() - 6.0).max(36.0);
                                                    paint_usage_bar(ui, ratio, w, 9.0, &p);
                                                });
                                                row.col(|ui| {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(format_size(
                                                                    st.total_size,
                                                                ))
                                                                .monospace()
                                                                .size(12.0),
                                                            );
                                                        },
                                                    );
                                                });
                                                row.col(|ui| {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(format!(
                                                                    "{:>4.1}%",
                                                                    ratio * 100.0
                                                                ))
                                                                .monospace()
                                                                .size(12.0)
                                                                .color(p.text_secondary),
                                                            );
                                                        },
                                                    );
                                                });
                                                row.col(|ui| {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(format_count(
                                                                    st.file_count as u64,
                                                                ))
                                                                .monospace()
                                                                .size(12.0)
                                                                .color(p.text_secondary),
                                                            );
                                                        },
                                                    );
                                                });

                                                if row.response().clicked() {
                                                    deferred_ext_click = Some(st.ext.clone());
                                                }
                                            });
                                        });
                                });
                            });
                        }

                        ActiveTab::Duplicates => {
                            render_scope_banner(
                                ui,
                                &guard,
                                self.focused_dir,
                                &p,
                                &mut deferred_focus_dir,
                            );
                            ui.horizontal_wrapped(|ui| {
                                egui::ComboBox::from_id_salt("dup_min_size")
                                    .selected_text(self.dup_min_size.label())
                                    .show_ui(ui, |ui| {
                                        for opt in [
                                            DupMinSize::Kb100,
                                            DupMinSize::Mb1,
                                            DupMinSize::Mb10,
                                            DupMinSize::Mb100,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.dup_min_size,
                                                opt,
                                                opt.label(),
                                            );
                                        }
                                    });

                                if let Some(dup) = &self.active_dup {
                                    ui.spinner();
                                    let stage = dup
                                        .progress
                                        .stage
                                        .load(std::sync::atomic::Ordering::Relaxed);
                                    let cands = dup
                                        .progress
                                        .candidates
                                        .load(std::sync::atomic::Ordering::Relaxed);
                                    let done = dup
                                        .progress
                                        .hashed
                                        .load(std::sync::atomic::Ordering::Relaxed);
                                    let stage_txt = match stage {
                                        1 => "1/3단계: 동일 크기 분류 중...".to_string(),
                                        2 => format!(
                                            "2/3단계: 빠른 지문(8KB) 비교 중... ({} / {})",
                                            format_count(done),
                                            format_count(cands)
                                        ),
                                        _ => format!(
                                            "3/3단계: SHA-256 정밀 검증 중... ({} / {})",
                                            format_count(done),
                                            format_count(cands)
                                        ),
                                    };
                                    ui.label(stage_txt);
                                    if ghost_button(ui, Icon::Close, "취소", false, &p).clicked() {
                                        deferred_cancel_dup = true;
                                    }
                                } else if primary_button(
                                    ui,
                                    Some(Icon::Search),
                                    "중복 파일 분석 시작",
                                    p.accent,
                                    Color32::WHITE,
                                )
                                .clicked()
                                {
                                    deferred_start_dup = true;
                                }

                                if self.dup_rows_dirty {
                                    self.rebuild_dup_rows();
                                }

                                if !self.dup_groups.is_empty() {
                                    ui.label(
                                        RichText::new(format!(
                                            "{}개 그룹 · 절약 가능 {}",
                                            format_count(self.dup_groups.len() as u64),
                                            format_size(self.dup_total_wasted)
                                        ))
                                        .color(p.warning)
                                        .strong(),
                                    );

                                    // Smart keep policy selector (Track C)
                                    egui::ComboBox::from_id_salt("dup_keep_policy")
                                        .selected_text(self.dup_keep_policy.label())
                                        .show_ui(ui, |ui| {
                                            for pol in [
                                                DuplicateKeepPolicy::ShortestPath,
                                                DuplicateKeepPolicy::Newest,
                                                DuplicateKeepPolicy::Oldest,
                                            ] {
                                                ui.selectable_value(
                                                    &mut self.dup_keep_policy,
                                                    pol,
                                                    pol.label(),
                                                );
                                            }
                                        });

                                    if ui.button("규칙대로 자동 선택").clicked() {
                                        self.dup_checked = analytics::select_duplicates_to_delete(
                                            &guard,
                                            &self.dup_groups,
                                            self.dup_keep_policy,
                                        );
                                    }
                                    if !self.dup_checked.is_empty() {
                                        let sel_sz: u64 = self
                                            .dup_checked
                                            .iter()
                                            .filter(|&&id| id < guard.nodes.len())
                                            .map(|&id| guard.node(id).size)
                                            .sum();
                                        if primary_button(
                                            ui,
                                            Some(Icon::Trash),
                                            &format!(
                                                "선택 {}개 삭제 ({})",
                                                self.dup_checked.len(),
                                                format_size(sel_sz)
                                            ),
                                            p.danger,
                                            Color32::WHITE,
                                        )
                                        .clicked()
                                        {
                                            deferred_batch_delete =
                                                Some(self.dup_checked.iter().copied().collect());
                                        }
                                    }
                                }
                            });

                            ui.add_space(6.0);
                            if self.dup_rows.is_empty() && self.active_dup.is_none() {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(40.0);
                                    ui.label(
                                        RichText::new(
                                            "'중복 파일 분석 시작'을 누르면 크기 일치 → 앞/뒤 8KB(하드링크 제외) → 전체 SHA-256 3단계로 대용량 중복부터 실시간 표시합니다.",
                                        )
                                        .color(p.text_muted),
                                    );
                                });
                            } else if self.dup_rows.is_empty() {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(40.0);
                                    ui.label(
                                        RichText::new(
                                            "중복 후보를 분석 중입니다. 절약 용량이 큰 그룹부터 자동으로 표시됩니다...",
                                        )
                                        .color(p.text_muted),
                                    );
                                });
                            } else {
                                // Virtualized flat row rendering: O(visible rows) per frame even with 50,000+ groups!
                                const DUP_ROW_H: f32 = 26.0;
                                egui::ScrollArea::vertical()
                                    .id_salt("dup_virtual_scroll")
                                    .auto_shrink([false, false])
                                    .show_rows(ui, DUP_ROW_H, self.dup_rows.len(), |ui, range| {
                                        for row_idx in range {
                                            match self.dup_rows[row_idx] {
                                                DupDisplayRow::GroupHeader(gi) => {
                                                    let grp = &self.dup_groups[gi];
                                                    let (rect, _) = ui.allocate_exact_size(
                                                        Vec2::new(ui.available_width(), DUP_ROW_H),
                                                        Sense::hover(),
                                                    );
                                                    ui.painter().rect_filled(
                                                        rect,
                                                        4.0,
                                                        p.bg_surface,
                                                    );
                                                    ui.painter().rect_stroke(
                                                        rect,
                                                        4.0,
                                                        Stroke::new(1.0_f32, p.border_subtle),
                                                        egui::StrokeKind::Inside,
                                                    );
                                                    // Subtle left accent bar for each group header
                                                    let bar = Rect::from_min_size(
                                                        rect.min + Vec2::new(1.0, 4.0),
                                                        Vec2::new(3.0, rect.height() - 8.0),
                                                    );
                                                    ui.painter().rect_filled(bar, 1.5, p.accent);

                                                    let inner = rect.shrink2(Vec2::new(10.0, 0.0));
                                                    ui.scope_builder(
                                                        egui::UiBuilder::new().max_rect(inner),
                                                        |ui| {
                                                            ui.horizontal_centered(|ui| {
                                                                ui.label(
                                                                    RichText::new(format!(
                                                                        "{} × {}개",
                                                                        format_size(grp.file_size),
                                                                        grp.nodes.len(),
                                                                    ))
                                                                    .strong()
                                                                    .size(12.5)
                                                                    .color(p.text_primary),
                                                                );
                                                                ui.label(
                                                                    RichText::new(format!(
                                                                        "절약 가능 {}",
                                                                        format_size(
                                                                            grp.wasted_bytes
                                                                        )
                                                                    ))
                                                                    .size(12.0)
                                                                    .color(p.warning),
                                                                );
                                                                ui.with_layout(
                                                                    egui::Layout::right_to_left(
                                                                        egui::Align::Center,
                                                                    ),
                                                                    |ui| {
                                                                        ui.label(
                                                                            RichText::new(format!(
                                                                                "SHA-256: {}…",
                                                                                grp.hash_hex
                                                                            ))
                                                                            .monospace()
                                                                            .size(11.0)
                                                                            .color(p.text_muted),
                                                                        );
                                                                    },
                                                                );
                                                            });
                                                        },
                                                    );
                                                }
                                                DupDisplayRow::FileRow { node_id: nid } => {
                                                    if nid >= guard.nodes.len()
                                                        || guard.node(nid).is_deleted()
                                                    {
                                                        continue;
                                                    }
                                                    ui.allocate_ui_with_layout(
                                                        Vec2::new(ui.available_width(), DUP_ROW_H),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.add_space(12.0);
                                                            let mut checked =
                                                                self.dup_checked.contains(&nid);
                                                            if ui
                                                                .checkbox(&mut checked, "")
                                                                .changed()
                                                            {
                                                                if checked {
                                                                    self.dup_checked.insert(nid);
                                                                } else {
                                                                    self.dup_checked.remove(&nid);
                                                                }
                                                            }
                                                            ui.label(
                                                                RichText::new(
                                                                    format_timestamp_local(
                                                                        guard
                                                                            .node(nid)
                                                                            .modified_secs,
                                                                    ),
                                                                )
                                                                .monospace()
                                                                .size(11.5)
                                                                .color(p.text_muted),
                                                            );
                                                            let rel = guard
                                                                .rel_path_of(nid)
                                                                .display()
                                                                .to_string();
                                                            let lbl = ui
                                                                .add(
                                                                    egui::Label::new(
                                                                        RichText::new(&rel).color(
                                                                            p.text_secondary,
                                                                        ),
                                                                    )
                                                                    .truncate()
                                                                    .sense(Sense::click()),
                                                                )
                                                                .on_hover_text(rel);
                                                            if lbl.double_clicked() {
                                                                deferred_action = Some((
                                                                    nid,
                                                                    ContextAction::LocateInTree,
                                                                ));
                                                            }
                                                            lbl.context_menu(|ui| {
                                                                if let Some(act) = node_context_menu(
                                                                    ui, &guard, nid, true,
                                                                ) {
                                                                    deferred_action =
                                                                        Some((nid, act));
                                                                }
                                                            });
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                    });
                            }
                        }

                        ActiveTab::Cleanup => {
                            render_scope_banner(
                                ui,
                                &guard,
                                self.focused_dir,
                                &p,
                                &mut deferred_focus_dir,
                            );

                            egui::ScrollArea::vertical().show(ui, |ui| {
                                // Section 0: Windows Recycle Bin quick strip
                                egui::Frame::new()
                                    .fill(p.bg_surface)
                                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::symmetric(12, 9))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new("Windows 휴지통")
                                                    .strong()
                                                    .size(13.5),
                                            );
                                            let bin_empty = self.recycle_bin.item_count == 0
                                                && self.recycle_bin.total_bytes == 0;
                                            if bin_empty {
                                                ui.label(
                                                    RichText::new("비어 있음")
                                                        .size(12.5)
                                                        .color(p.text_muted),
                                                );
                                            } else {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{}개 항목 · {}",
                                                        format_count(self.recycle_bin.item_count),
                                                        format_size(self.recycle_bin.total_bytes)
                                                    ))
                                                    .monospace()
                                                    .strong()
                                                    .color(p.warning),
                                                );
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.add_enabled_ui(
                                                        !bin_empty && self.empty_bin_rx.is_none(),
                                                        |ui| {
                                                            if primary_button(
                                                                ui,
                                                                Some(Icon::Trash),
                                                                if self.empty_bin_rx.is_some() {
                                                                    "비우는 중..."
                                                                } else {
                                                                    "휴지통 비우기"
                                                                },
                                                                p.danger,
                                                                Color32::WHITE,
                                                            )
                                                            .clicked()
                                                            {
                                                                deferred_empty_bin = true;
                                                            }
                                                        },
                                                    );
                                                    if ghost_button(
                                                        ui,
                                                        Icon::Refresh,
                                                        "상태 갱신",
                                                        false,
                                                        &p,
                                                    )
                                                    .clicked()
                                                    {
                                                        deferred_refresh_bin = true;
                                                    }
                                                },
                                            );
                                        });
                                    });

                                ui.add_space(10.0);

                                // Section 1: Expanded Dev / Cache / Large Image & Installer Cleanup (Track C — no 40 cap!)
                                let total_junk: u64 =
                                    self.cleanup_cache.iter().map(|c| c.size).sum();
                                egui::Frame::new()
                                    .fill(p.bg_surface)
                                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new(
                                                    "정리 후보 (빌드 캐시 · 임시폴더 · 대용량 ISO/VHDX · 다운로드 설치파일)",
                                                )
                                                .strong()
                                                .size(14.0),
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "{}개 · 총 {}",
                                                    self.cleanup_cache.len(),
                                                    format_size(total_junk)
                                                ))
                                                .color(p.warning)
                                                .strong(),
                                            );
                                            if !self.cleanup_cache.is_empty() {
                                                if ui.small_button("전체 선택").clicked() {
                                                    for c in &self.cleanup_cache {
                                                        self.cleanup_checked.insert(c.node_id);
                                                    }
                                                }
                                                if !self.cleanup_checked.is_empty() {
                                                    let sel_sz: u64 = self
                                                        .cleanup_checked
                                                        .iter()
                                                        .filter(|&&id| id < guard.nodes.len())
                                                        .map(|&id| guard.node(id).size)
                                                        .sum();
                                                    if primary_button(
                                                        ui,
                                                        Some(Icon::Trash),
                                                        &format!(
                                                            "선택 {}개 삭제 ({})",
                                                            self.cleanup_checked.len(),
                                                            format_size(sel_sz)
                                                        ),
                                                        p.danger,
                                                        Color32::WHITE,
                                                    )
                                                    .clicked()
                                                    {
                                                        deferred_batch_delete = Some(
                                                            self.cleanup_checked
                                                                .iter()
                                                                .copied()
                                                                .collect(),
                                                        );
                                                    }
                                                }
                                            }
                                        });
                                        ui.add_space(6.0);

                                        if self.cleanup_cache.is_empty() {
                                            ui.label(
                                                RichText::new(
                                                    "현재 범위에서 자동 탐지된 정리 후보가 없습니다.",
                                                )
                                                .color(p.text_muted),
                                            );
                                        } else {
                                            const CLEANUP_ROW_H: f32 = 24.0;
                                            egui::ScrollArea::vertical()
                                                .id_salt("cleanup_list_scroll")
                                                .max_height(240.0)
                                                .auto_shrink([false, false])
                                                .show_rows(
                                                    ui,
                                                    CLEANUP_ROW_H,
                                                    self.cleanup_cache.len(),
                                                    |ui, range| {
                                                        for idx in range {
                                                            let target = &self.cleanup_cache[idx];
                                                            ui.allocate_ui_with_layout(
                                                                Vec2::new(
                                                                    ui.available_width(),
                                                                    CLEANUP_ROW_H,
                                                                ),
                                                                egui::Layout::left_to_right(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    let mut checked = self
                                                                        .cleanup_checked
                                                                        .contains(&target.node_id);
                                                                    if ui
                                                                        .checkbox(&mut checked, "")
                                                                        .changed()
                                                                    {
                                                                        if checked {
                                                                            self.cleanup_checked
                                                                                .insert(
                                                                                    target.node_id,
                                                                                );
                                                                        } else {
                                                                            self.cleanup_checked
                                                                                .remove(
                                                                                    &target.node_id,
                                                                                );
                                                                        }
                                                                    }
                                                                    if target.is_dir {
                                                                        paint_folder_icon(
                                                                            ui,
                                                                            p.folder_color,
                                                                            false,
                                                                        );
                                                                    } else {
                                                                        let ext = file_extension(
                                                                            guard.name(
                                                                                target.node_id,
                                                                            ),
                                                                        )
                                                                        .to_ascii_lowercase();
                                                                        paint_file_icon(
                                                                            ui,
                                                                            ext_color(&ext),
                                                                            &p,
                                                                        );
                                                                    }
                                                                    ui.add_sized(
                                                                        [84.0, 18.0],
                                                                        egui::Label::new(
                                                                            RichText::new(
                                                                                format_size(
                                                                                    target.size,
                                                                                ),
                                                                            )
                                                                            .monospace()
                                                                            .strong()
                                                                            .color(p.warning),
                                                                        ),
                                                                    );
                                                                    ui.add_sized(
                                                                        [152.0, 18.0],
                                                                        egui::Label::new(
                                                                            RichText::new(
                                                                                target.category,
                                                                            )
                                                                            .size(12.0)
                                                                            .color(p.accent),
                                                                        )
                                                                        .truncate(),
                                                                    );
                                                                    let rel = guard
                                                                        .rel_path_of(target.node_id)
                                                                        .display()
                                                                        .to_string();
                                                                    let lbl = ui
                                                                        .add(
                                                                            egui::Label::new(
                                                                                RichText::new(&rel)
                                                                                    .color(
                                                                                        p.text_secondary,
                                                                                    ),
                                                                            )
                                                                            .truncate()
                                                                            .sense(Sense::click()),
                                                                        )
                                                                        .on_hover_text(rel);
                                                                    if lbl.double_clicked() {
                                                                        deferred_action = Some((
                                                                            target.node_id,
                                                                            ContextAction::LocateInTree,
                                                                        ));
                                                                    }
                                                                    lbl.context_menu(|ui| {
                                                                        if let Some(act) =
                                                                            node_context_menu(
                                                                                ui,
                                                                                &guard,
                                                                                target.node_id,
                                                                                true,
                                                                            )
                                                                        {
                                                                            deferred_action = Some(
                                                                                (
                                                                                    target.node_id,
                                                                                    act,
                                                                                ),
                                                                            );
                                                                        }
                                                                    });
                                                                },
                                                            );
                                                        }
                                                    },
                                                );
                                        }
                                    });

                                ui.add_space(12.0);

                                // Section 2: Snapshot Save & Capacity Diff (Track C)
                                egui::Frame::new()
                                    .fill(p.bg_surface)
                                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new("스냅샷 & 용량 변화 비교 (Diff)")
                                                    .strong()
                                                    .size(14.0),
                                            );
                                            if ghost_button(
                                                ui,
                                                Icon::Export,
                                                "현재 스냅샷 저장",
                                                false,
                                                &p,
                                            )
                                            .clicked()
                                            {
                                                deferred_save_snap = true;
                                            }
                                            if ghost_button(
                                                ui,
                                                Icon::FolderOpen,
                                                "이전 스냅샷과 비교",
                                                false,
                                                &p,
                                            )
                                            .clicked()
                                            {
                                                deferred_load_snap = true;
                                            }
                                            if let Some(ref lbl) = self.snapshot_label {
                                                ui.label(
                                                    RichText::new(format!("기준: {lbl}"))
                                                        .size(12.0)
                                                        .color(p.text_muted),
                                                );
                                            }
                                        });
                                        if !self.snapshot_diffs.is_empty() {
                                            ui.add_space(6.0);
                                            for d in self.snapshot_diffs.iter().take(20) {
                                                ui.horizontal(|ui| {
                                                    let (sign, col) = if d.delta_bytes > 0 {
                                                        ("+", p.danger)
                                                    } else {
                                                        ("-", p.success)
                                                    };
                                                    let abs_sz = d.delta_bytes.unsigned_abs();
                                                    ui.add_sized(
                                                        [96.0, 18.0],
                                                        egui::Label::new(
                                                            RichText::new(format!(
                                                                "{sign}{}",
                                                                format_size(abs_sz)
                                                            ))
                                                            .monospace()
                                                            .strong()
                                                            .color(col),
                                                        ),
                                                    );
                                                    ui.add_sized(
                                                        [155.0, 18.0],
                                                        egui::Label::new(
                                                            RichText::new(format!(
                                                                "{} → {}",
                                                                format_size(d.prev_size),
                                                                format_size(d.curr_size)
                                                            ))
                                                            .monospace()
                                                            .size(11.5)
                                                            .color(p.text_muted),
                                                        ),
                                                    );
                                                    let lbl = ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&d.rel_path)
                                                                .color(p.text_secondary),
                                                        )
                                                        .truncate()
                                                        .sense(Sense::click()),
                                                    );
                                                    if lbl.double_clicked() {
                                                        if let Some(nid) = d.node_id {
                                                            deferred_action = Some((
                                                                nid,
                                                                ContextAction::LocateInTree,
                                                            ));
                                                        }
                                                    }
                                                });
                                            }
                                        }
                                    });

                                ui.add_space(12.0);

                                // Section 3: File Age Distribution
                                egui::Frame::new()
                                    .fill(p.bg_surface)
                                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.label(
                                            RichText::new(
                                                "파일 연령별 용량 분포 (막대를 클릭해 오래된 대용량 파일 확인)",
                                            )
                                            .strong()
                                            .size(14.0),
                                        );
                                        ui.add_space(6.0);
                                        if let Some(bucket) = charts::draw_age_bar_chart(
                                            ui,
                                            &self.age_cache,
                                            self.selected_age_bucket,
                                            &p,
                                        ) {
                                            self.selected_age_bucket = bucket;
                                        }

                                        if let Some(stat) = self
                                            .age_cache
                                            .iter()
                                            .find(|b| b.bucket == self.selected_age_bucket)
                                        {
                                            ui.add_space(8.0);
                                            ui.label(
                                                RichText::new(format!(
                                                    "[{}] 상위 대용량 파일 ({}개 표시)",
                                                    stat.bucket.label(),
                                                    stat.top_files.len()
                                                ))
                                                .strong()
                                                .size(12.0)
                                                .color(p.text_secondary),
                                            );
                                            ui.add_space(4.0);
                                            for &nid in stat.top_files.iter().take(25) {
                                                let n = guard.node(nid);
                                                ui.horizontal(|ui| {
                                                    let ext = file_extension(guard.name(nid))
                                                        .to_ascii_lowercase();
                                                    paint_file_icon(ui, ext_color(&ext), &p);
                                                    ui.add_sized(
                                                        [82.0, 18.0],
                                                        egui::Label::new(
                                                            RichText::new(format_size(n.size))
                                                                .monospace()
                                                                .size(12.0),
                                                        ),
                                                    );
                                                    ui.add_sized(
                                                        [120.0, 18.0],
                                                        egui::Label::new(
                                                            RichText::new(format_timestamp_local(
                                                                n.modified_secs,
                                                            ))
                                                            .monospace()
                                                            .size(12.0)
                                                            .color(p.text_muted),
                                                        ),
                                                    );
                                                    let rel = guard
                                                        .rel_path_of(nid)
                                                        .display()
                                                        .to_string();
                                                    let lbl = ui
                                                        .add(
                                                            egui::Label::new(
                                                                RichText::new(&rel)
                                                                    .color(p.text_secondary),
                                                            )
                                                            .truncate()
                                                            .sense(Sense::click()),
                                                        )
                                                        .on_hover_text(rel);
                                                    if lbl.double_clicked() {
                                                        deferred_action = Some((
                                                            nid,
                                                            ContextAction::LocateInTree,
                                                        ));
                                                    }
                                                    lbl.context_menu(|ui| {
                                                        if let Some(act) = node_context_menu(
                                                            ui, &guard, nid, true,
                                                        ) {
                                                            deferred_action = Some((nid, act));
                                                        }
                                                    });
                                                });
                                            }
                                        }
                                    });
                            });
                        }

                        ActiveTab::Search => {
                            // Power Search Filter Bar (Track B)
                            let mut filter_changed = false;
                            ui.horizontal_wrapped(|ui| {
                                let prev_min = self.min_size;
                                egui::ComboBox::from_id_salt("min_size_combo")
                                    .selected_text(self.min_size.label())
                                    .width(96.0)
                                    .show_ui(ui, |ui| {
                                        for preset in [
                                            MinSizePreset::All,
                                            MinSizePreset::Mb10,
                                            MinSizePreset::Mb100,
                                            MinSizePreset::Gb1,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.min_size,
                                                preset,
                                                preset.label(),
                                            );
                                        }
                                    });
                                if self.min_size != prev_min {
                                    filter_changed = true;
                                }

                                let prev_target = self.target;
                                let target_label = match self.target {
                                    SearchTarget::All => "대상: 전체",
                                    SearchTarget::FilesOnly => "대상: 파일만",
                                    SearchTarget::DirsOnly => "대상: 폴더만",
                                };
                                egui::ComboBox::from_id_salt("target_combo")
                                    .selected_text(target_label)
                                    .width(98.0)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut self.target,
                                            SearchTarget::All,
                                            "대상: 전체",
                                        );
                                        ui.selectable_value(
                                            &mut self.target,
                                            SearchTarget::FilesOnly,
                                            "대상: 파일만",
                                        );
                                        ui.selectable_value(
                                            &mut self.target,
                                            SearchTarget::DirsOnly,
                                            "대상: 폴더만",
                                        );
                                    });
                                if self.target != prev_target {
                                    filter_changed = true;
                                }

                                // "현재 폴더만" scope toggle (Track B)
                                if self.focused_dir != guard.root {
                                    let mut in_current = self.scope_filter == Some(self.focused_dir);
                                    let label = format!("'{}' 폴더만", guard.name(self.focused_dir));
                                    if ui.checkbox(&mut in_current, label).changed() {
                                        self.scope_filter =
                                            in_current.then_some(self.focused_dir);
                                        filter_changed = true;
                                    }
                                }

                                if let Some(ext) = self.ext_filter.clone() {
                                    let chip = if ext.is_empty() {
                                        "확장자: (없음) ×".to_string()
                                    } else {
                                        format!("확장자: .{ext} ×")
                                    };
                                    if primary_button(ui, None, &chip, p.accent, Color32::WHITE)
                                        .clicked()
                                    {
                                        self.ext_filter = None;
                                        filter_changed = true;
                                    }
                                }

                                if self.search_rx.is_some() {
                                    ui.spinner();
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(
                                                "문법: *.mp4  >100mb  !node_modules  |  ↑↓·Enter 이동 · Del/Ctrl+Del 삭제",
                                            )
                                            .size(11.0)
                                            .color(p.text_muted),
                                        );
                                    },
                                );
                            });

                            if filter_changed {
                                self.sync_search_tab();
                                self.schedule_search(true);
                            }

                            ui.add_space(4.0);
                            let mods = ctx.input(|i| i.modifiers);
                            let scroll_s = self.scroll_to_search_row.take();
                            let mut builder = TableBuilder::new(ui)
                                .striped(true)
                                .resizable(true)
                                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                                .column(Column::initial(92.0).at_least(76.0))
                                .column(Column::initial(230.0).at_least(130.0))
                                .column(Column::remainder().at_least(200.0))
                                .column(Column::initial(122.0).at_least(108.0))
                                .sense(Sense::click());
                            if let Some(idx) = scroll_s {
                                builder = builder.scroll_to_row(idx, Some(egui::Align::Center));
                            }

                            builder
                                .header(28.0, |mut header| {
                                    for h in ["크기", "이름", "상대 경로", "수정일"] {
                                        header.col(|ui| {
                                            let r = ui.max_rect();
                                            ui.painter().rect_filled(r, 0.0, p.bg_surface);
                                            ui.painter().line_segment(
                                                [r.left_bottom(), r.right_bottom()],
                                                Stroke::new(1.0_f32, p.border_subtle),
                                            );
                                            ui.label(
                                                RichText::new(h)
                                                    .strong()
                                                    .size(12.0)
                                                    .color(p.text_secondary),
                                            );
                                        });
                                    }
                                })
                                .body(|body| {
                                    body.rows(27.0, self.search_hits_cache.len(), |mut row| {
                                        let r_idx = row.index();
                                        let hit = &self.search_hits_cache[r_idx];
                                        let nid = hit.node_id;
                                        let node = guard.node(nid);
                                        row.set_selected(
                                            r_idx == self.search_selected_idx
                                                || self.selected_node == Some(nid)
                                                || self.selected_set.contains(&nid),
                                        );

                                        row.col(|ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format_size(node.size))
                                                            .monospace()
                                                            .size(12.0)
                                                            .color(p.warning),
                                                    );
                                                },
                                            );
                                        });
                                        row.col(|ui| {
                                            if node.is_dir() {
                                                paint_folder_icon(ui, p.folder_color, false);
                                            } else {
                                                let ext = file_extension(guard.name(nid))
                                                    .to_ascii_lowercase();
                                                paint_file_icon(ui, ext_color(&ext), &p);
                                            }
                                            let job = highlighted_name_job(
                                                guard.name(nid),
                                                &self.query,
                                                &p,
                                            );
                                            ui.add(egui::Label::new(job).truncate())
                                                .on_hover_text(guard.name(nid));
                                        });
                                        row.col(|ui| {
                                            let rel =
                                                guard.rel_path_of(nid).display().to_string();
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&rel).color(p.text_secondary),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(rel);
                                        });
                                        row.col(|ui| {
                                            ui.label(
                                                RichText::new(format_timestamp_local(
                                                    node.modified_secs,
                                                ))
                                                .monospace()
                                                .size(12.0)
                                                .color(p.text_muted),
                                            );
                                        });

                                        let resp = row.response();
                                        if resp.clicked() {
                                            ctx.memory_mut(|m| {
                                                m.surrender_focus(Id::new("scout_search_box"))
                                            });
                                            if mods.shift {
                                                let lo = self.search_selected_idx.min(r_idx);
                                                let hi = self.search_selected_idx.max(r_idx);
                                                for idx in lo..=hi {
                                                    if let Some(h) = self.search_hits_cache.get(idx)
                                                    {
                                                        self.selected_set.insert(h.node_id);
                                                    }
                                                }
                                            } else if mods.command || mods.ctrl {
                                                if !self.selected_set.remove(&nid) {
                                                    self.selected_set.insert(nid);
                                                }
                                            } else {
                                                self.selected_set.clear();
                                                self.selected_set.insert(nid);
                                            }
                                            self.search_selected_idx = r_idx;
                                            self.selected_node = Some(nid);
                                        }
                                        if resp.double_clicked() {
                                            deferred_action =
                                                Some((nid, ContextAction::LocateInTree));
                                        }
                                        resp.context_menu(|ui| {
                                            if let Some(act) =
                                                node_context_menu(ui, &guard, nid, true)
                                            {
                                                deferred_action = Some((nid, act));
                                            }
                                        });
                                    });
                                });
                        }
                    }
                });
        }

        self.hovered_tree_node = next_tree_hover;
        self.hovered_treemap_node = next_treemap_hover;

        if let Some(col) = deferred_sort {
            self.toggle_sort(col);
        }
        if let Some(nid) = deferred_toggle_expand {
            if !self.expanded.remove(&nid) {
                self.expanded.insert(nid);
            }
            self.tree_dirty = true;
        }
        if let Some(dir_id) = deferred_focus_dir {
            self.set_focused_dir(dir_id);
        }
        if let Some(ext) = deferred_ext_click {
            self.ext_filter = Some(ext);
            self.scope_filter = Some(self.focused_dir);
            self.sync_search_tab();
            self.schedule_search(true);
        }
        if deferred_start_dup {
            self.start_dup_scan();
        }
        if deferred_cancel_dup {
            if let Some(dup) = self.active_dup.take() {
                dup.progress.cancel();
            }
        }
        if deferred_save_snap {
            self.save_snapshot_dialog();
        }
        if deferred_load_snap {
            self.compare_snapshot_dialog();
        }
        if deferred_empty_bin {
            self.open_empty_bin_modal();
        }
        if deferred_refresh_bin {
            self.refresh_recycle_bin();
        }
        if let Some(ids) = deferred_batch_delete {
            self.queue_delete_ids(ids, DeleteMode::Trash);
        }
        if let Some((nid, act)) = deferred_action {
            self.handle_context_action(ctx, nid, act);
        }

        self.render_delete_modal(ctx);
        self.render_empty_bin_modal(ctx);
    }
}

fn highlighted_name_job(name: &str, query: &str, p: &Palette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let ranges = search::find_match_ranges(name, query);
    let normal = TextFormat {
        font_id: FontId::proportional(13.0),
        color: p.text_primary,
        ..Default::default()
    };
    let highlight = TextFormat {
        font_id: FontId::proportional(13.0),
        color: p.accent,
        background: Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 36),
        ..Default::default()
    };

    if ranges.is_empty() {
        job.append(name, 0.0, normal);
        return job;
    }

    let mut pos = 0usize;
    for (s, e) in ranges {
        if s > pos && s <= name.len() {
            job.append(&name[pos..s], 0.0, normal.clone());
        }
        if e > s && e <= name.len() {
            job.append(&name[s..e], 0.0, highlight.clone());
            pos = e;
        }
    }
    if pos < name.len() {
        job.append(&name[pos..], 0.0, normal);
    }
    job
}

fn render_scope_banner(
    ui: &mut Ui,
    scan: &ScanResult,
    scope: NodeId,
    p: &Palette,
    deferred_focus_dir: &mut Option<NodeId>,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "분석 범위: {} ({})",
                scan.path_of(scope).display(),
                format_size(scan.node(scope).size)
            ))
            .color(p.text_secondary)
            .size(12.0),
        );
        if scope != scan.root && ui.small_button("전체 루트로 확장").clicked() {
            *deferred_focus_dir = Some(scan.root);
        }
    });
    ui.add_space(4.0);
}

fn menu_item(ui: &mut Ui, icon: Icon, label: &str, shortcut: &str, color: Color32) -> bool {
    let mut clicked = false;
    let resp = ui
        .horizontal(|ui| {
            ui.set_min_width(195.0);
            let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            paint_icon(ui.painter(), ic_r, icon, color);
            ui.label(RichText::new(label).size(12.5).color(color));
            if !shortcut.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(shortcut)
                            .size(11.0)
                            .color(Color32::from_rgb(130, 134, 144)),
                    );
                });
            }
        })
        .response
        .interact(Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(
            resp.rect.expand2(Vec2::new(4.0, 2.0)),
            4.0,
            Color32::from_rgba_unmultiplied(128, 128, 140, 34),
        );
    }
    if resp.clicked() {
        clicked = true;
        ui.close_menu();
    }
    clicked
}

pub fn node_context_menu(
    ui: &mut Ui,
    scan: &ScanResult,
    node_id: NodeId,
    include_locate: bool,
) -> Option<ContextAction> {
    let is_dir = scan.node(node_id).is_dir();
    let normal = ui.visuals().text_color();
    let danger = Color32::from_rgb(239, 88, 88);
    let mut chosen = None;

    if menu_item(ui, Icon::FolderOpen, "열기", "Enter", normal) {
        chosen = Some(ContextAction::Open);
    }
    if menu_item(ui, Icon::Search, "탐색기에서 위치 보기", "", normal) {
        chosen = Some(ContextAction::Reveal);
    }
    if menu_item(ui, Icon::Duplicate, "전체 경로 복사", "Ctrl+C", normal) {
        chosen = Some(ContextAction::CopyPath);
    }
    if include_locate && menu_item(ui, Icon::Tree, "트리에서 위치 보기", "", normal) {
        chosen = Some(ContextAction::LocateInTree);
    }
    if is_dir {
        ui.separator();
        if menu_item(ui, Icon::Treemap, "이 폴더로 분석 포커스", "", normal) {
            chosen = Some(ContextAction::FocusFolder);
        }
        if menu_item(ui, Icon::Refresh, "이 폴더만 재스캔", "", normal) {
            chosen = Some(ContextAction::RescanSubtree);
        }
        if menu_item(ui, Icon::Export, "이 폴더 CSV 내보내기", "", normal) {
            chosen = Some(ContextAction::ExportCsv);
        }
    }
    ui.separator();
    if menu_item(ui, Icon::Trash, "휴지통으로 이동", "Del", normal) {
        chosen = Some(ContextAction::DeleteToTrash);
    }
    if menu_item(ui, Icon::Close, "영구 삭제 (복구 불가)", "Shift+Del", danger) {
        chosen = Some(ContextAction::DeletePermanent);
    }
    chosen
}

fn install_korean_font(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
    }

    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\consola.ttf") {
        fonts
            .font_data
            .insert("consolas".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".to_owned());
    }

    let kr_candidates: &[&str] = &[
        r"C:\Windows\Fonts\malgun.ttf",
        r"C:\Windows\Fonts\gulim.ttc",
        r"C:\Windows\Fonts\batang.ttc",
        "/System/Library/Fonts/AppleSDGothicNeo.ttc",
        "/System/Library/Fonts/Supplemental/AppleGothic.ttf",
        "/Library/Fonts/AppleGothic.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/nanum/NanumGothic.ttf",
    ];
    for path in kr_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fd = FontData::from_owned(bytes);
            fd.tweak.scale = 1.04;
            fonts
                .font_data
                .insert("kr_system".to_owned(), Arc::new(fd));

            let prop = fonts.families.entry(FontFamily::Proportional).or_default();
            let insert_pos = usize::from(prop.first().map(String::as_str) == Some("segoe_ui"));
            prop.insert(insert_pos, "kr_system".to_owned());

            let mono = fonts.families.entry(FontFamily::Monospace).or_default();
            let mono_pos = usize::from(mono.first().map(String::as_str) == Some("consolas"));
            mono.insert(mono_pos, "kr_system".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}

pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn open_in_os(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

fn reveal_in_os(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg("-R").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = path.parent().unwrap_or(path);
        Command::new("xdg-open").arg(target).spawn()?;
        Ok(())
    }
}
