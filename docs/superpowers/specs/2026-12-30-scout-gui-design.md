# Scout Native GUI (TreeSize + Instant Search) Design

## 1. Intent & Why
`scout` already has a compact, multi-threaded Rust scanning and zero-allocation search core (~68 bytes/item, full `C:\` drive of 1.65M items scanned in ~15.5s using ~131 MB Peak RAM).
The goal of this milestone is to build a **standalone, pure-Rust native Windows desktop `.exe`** modeled on **TreeSize** plus Scout's instant search bar: fast startup, zero background daemon, zero WebView2/Electron bloat, and low memory usage even on a full `C:\` scan.

## 2. Goals, Non-Goals, Anti-Goals

### Goals
- **Standalone native `.exe`**: Double-clicking `scout.exe` opens the desktop GUI directly with no console window flashing behind it (`windows_subsystem = "windows"` on Windows).
- **Non-blocking async scan**: Scanning `C:\` runs on a background worker thread with live progress (files, dirs, bytes scanned) and immediate cancellation.
- **TreeSize core experience**:
  - Quick Windows drive buttons (`C:\`, `D:\`, ...) + native folder picker dialog (`rfd`).
  - Expandable/collapsible **Directory Tree Table** with inline proportional size bars, Size, % of Parent, File count, Dir count, Last Modified date, and sortable columns.
  - **Interactive Treemap** (squarified layout) synced bidirectionally with the currently focused directory.
  - **Top 100 Largest Files** tab scoped to the currently focused folder (or root).
  - **Extensions Breakdown** tab aggregating size, share %, and count by file extension; clicking an extension filters matching files.
- **Instant Search & Filters**: Top search bar (`Ctrl+F`) supporting multi-token, case-insensitive, Korean/Unicode, and fuzzy matching, combinable with minimum size filter (`All`, `10 MB+`, `100 MB+`, `1 GB+`) and extension filter.
- **Safe File Actions**: Right-click context menu & toolbar to open file, reveal in Windows Explorer, copy path, focus folder in treemap/tree, export CSV report, and **Move to Recycle Bin** (with confirmation dialog and instant in-memory tree/stats update without full rescan).
- **Korean UI & Filename Support**: Load Windows system Korean font (`C:\Windows\Fonts\malgun.ttf`, fallback `gulim.ttc`) at startup so Korean filenames and UI labels render crisply without bloating the binary.
- **Keep Existing CLI/TUI Intact**: Preserve the CLI/TUI executable as `scout-cli.exe` in the same Cargo package sharing the `scout` library crate.

### Non-Goals (Deferred to Future Milestones)
- Background system-tray daemon or global OS hotkey popup (explicitly rejected for this milestone; app runs on demand like a regular `.exe`).
- Windows NTFS MFT raw volume parsing (requires Administrator/UAC elevation; standard parallel filesystem walk works without elevation and already scans `C:\` in ~15s).
- Persistent SQLite/on-disk index or live filesystem watcher (`ReadDirectoryChangesW`).
- Content-based semantic embedding search (Phase 2+).
- Duplicate file hashing (MD5/SHA256) and file age histograms (can be added later as additional tabs).

### Anti-Goals
- **Memory regression**: `Node` must stay ≤ 40 bytes and search must not duplicate full path/name strings. Full `C:\` (~1.65M items) total process RAM (core + GUI) should stay under ~250 MB.
- **UI freezing**: Never run filesystem scanning, CSV export, or Trash deletion on the UI thread in a way that locks rendering.
- **Permanent accidental deletion**: Never call `fs::remove_file` / `fs::remove_dir_all`; always move to the OS Recycle Bin via `trash` and always require explicit confirmation showing path, size, and file count.

## 3. Constraints
- **Platform**: Primary target Windows 10/11 (`x86_64`), pure Rust (`edition = "2024"`).
- **Workspace**: `C:\DEV\side\scout`.
- **Single binary**: No external runtime dependencies (no WebView2, Node, or bundled DLLs).
- **Memory**: Keep `std::mem::size_of::<Node>() <= 40` enforced by unit test.

## 4. Approaches Considered

| Approach | Summary | Tradeoffs | Decision |
|---|---|---|---|
| **`eframe` / `egui`** | Pure Rust immediate-mode GPU GUI (`glow` OpenGL / `wgpu` backend) + `egui_extras::TableBuilder` + `Painter` | Virtual scrolling handles 100k+ rows effortlessly at 60fps; custom squarified Treemap & inline size bars take minimal code; ~5–8 MB single `.exe`, ~25 MB GUI RAM. Visual style is clean modern-tool rather than exact Win32 Fluent. | **Selected** |
| **`iced`** | Pure Rust Elm-architecture retained-mode GUI | Clean declarative state, nice native feel, single `.exe`, but virtualized multi-column resizable TreeTable + interactive Treemap require significantly more boilerplate. | Rejected |
| **`windows-rs` (Raw Win32)** | Direct Win32 API calls (`TreeView`, `ListView`, Direct2D) | Smallest binary and 100% native controls, but massive low-level boilerplate for owner-drawn bars, DPI scaling, and interactive Treemap. | Rejected |

## 5. Technical Design

### 5.1 Core Engine Extensions (`src/scanner.rs`)
1. **Zero-extra-byte `Node` extension (remains 40 bytes)**:
   - Add `modified_secs: u32` (Unix timestamp seconds, saturating/clamped to `u32`, `0` if unavailable; covers dates up to year 2106).
   - **Builder call — Directory `modified_secs` semantics**: Mirrors TreeSize's *"Last Change"* column by rolling up the recursive `max(modified_secs)` of all descendants during the existing bottom-up pass. In `mark_deleted`, recomputes each ancestor's `modified_secs` as the max of its remaining non-deleted direct children (O(depth × direct children), microsecond-scale).
   - Replace `is_dir: bool` with `flags: u8` (`FLAG_DIR = 1 << 0`, `FLAG_DELETED = 1 << 1`) plus helper methods `is_dir()`, `is_deleted()`.
   - Struct layout: `size: u64` (8) + 7 × `u32` (28) + `name_len: u16` (2) + `flags: u8` (1) + 1 byte pad = **40 bytes** (same as before!).
2. **Async/Cancellable Progress API**:
   - `pub struct ScanProgress` with `AtomicU64` fields (`scanned_files`, `scanned_dirs`, `scanned_bytes`, `skipped_errors`) and `cancel: AtomicBool`.
   - `pub fn scan_path_with_progress(root: impl AsRef<Path>, progress: &ScanProgress) -> io::Result<Option<ScanResult>>`: checks `progress.cancel` between BFS chunks and returns `Ok(None)` when cancelled.
   - `scan_path(root)` stays as a thin wrapper calling `scan_path_with_progress`.
3. **In-Memory Incremental Deletion (`ScanResult::mark_deleted(&mut self, id: NodeId)`)**:
   - Marks `id` and all its descendants (via stack/queue traversal over `child_ids`) with `FLAG_DELETED`.
   - Subtracts the deleted node's `size`, `file_count`, and `dir_count + u32::from(is_dir)` from every ancestor up to `root`.
   - Re-sorts each affected ancestor's `children` slice so size-descending order remains exact without re-scanning the disk.
4. **Drive Enumeration (`available_drives() -> Vec<PathBuf>`)**:
   - On Windows, probes `A:\`..`Z:\` via `Path::exists()` (or `GetLogicalDrives` if needed; `A..=Z` probe on existing drive letters using `fs::symlink_metadata` is fast and stdlib-only—note: avoid triggering floppy/optical prompts; actually checking `C:\`..`Z:\` or calling `windows-sys` `GetLogicalDrives`, which is already in our dependency tree via `crossterm` / `eframe`!). Calling `GetLogicalDrives` via Win32 bitmask takes microseconds and never wakes sleeping/empty drives.

### 5.2 Analytics & Treemap Module (`src/analytics.rs`)
Pure, UI-independent, unit-tested functions operating on `&ScanResult`:
1. **`top_files(scan: &ScanResult, scope: NodeId, limit: usize) -> Vec<NodeId>`**:
   - Walks non-deleted descendants of `scope`, keeps a min-heap (or partial sort) of top `limit` (default 100) largest files.
2. **`extension_stats(scan: &ScanResult, scope: NodeId) -> Vec<ExtensionStat>`**:
   - Aggregates non-deleted files under `scope` by lowercase extension (empty string `""` rendered as `(확장자 없음)`).
   - Returns `Vec<ExtensionStat { ext: String, total_size: u64, file_count: u32 }>` sorted descending by `total_size`.
3. **`treemap_layout(scan: &ScanResult, dir_id: NodeId, bounds: Rect2D, max_tiles: usize) -> Vec<TreemapTile>`**:
   - Classic squarified treemap over non-deleted children of `dir_id` with `size > 0`.
   - Caps individual tiles at `max_tiles` (e.g. 60) and groups remaining tiny items into a single synthetic `"기타 (N개 항목)"` tile (`node_id: None`) so layout stays legible and fast.
4. **`export_csv(scan: &ScanResult, scope: NodeId, writer: &mut impl Write) -> io::Result<()>`**:
   - Streams RFC-4180 escaped CSV (`Type,Name,Path,SizeBytes,SizeHuman,Files,Dirs,Modified`) for non-deleted nodes under `scope`.

### 5.3 Search Filter Extensions (`src/search.rs`)
- Add `SearchTarget { All, FilesOnly, DirsOnly }` and `SearchFilter { min_size: Option<u64>, ext: Option<String>, scope: Option<NodeId>, target: SearchTarget }`, with `search_filtered(scan, query, &filter, limit) -> Vec<SearchHit>`.
- Existing `search(scan, query, limit)` calls `search_filtered` with `SearchFilter::default()`.
- **Builder calls on search scope & file/dir filtering**:
  - **Scoped extension click vs. global search bar**: Typing in the top search bar (`Ctrl+F`) searches globally across the scanned root by default. Clicking an extension row in the scoped `확장자` tab sets both `ext` and `scope = Some(focused_dir)` (displaying a clearable `범위: <폴더명> ×` chip next to the extension chip). When `scope` is set to a subfolder, search iterates only that subtree's descendants instead of all nodes.
  - **Filter-only `min_size` / `ext` targeting**: Extension filters always match files (`!is_dir`). When `query` is empty and `min_size` is active, `FilesOnly` is applied automatically unless the user explicitly selects `전체` or `폴더만` in the search bar's target selector—preventing top-level ancestor folders (`C:\Users`, `C:\Windows`) from crowding out large files. When a text query is present (e.g. `"node_modules"` + `100 MB+`), `All` matches both files and folders.

### 5.4 GUI Architecture (`src/bin/scout.rs` + `src/gui/`)
Cargo binary split:
- `src/bin/scout.rs` (default binary `scout.exe`, `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`) — Pure Rust `eframe`/`egui` GUI.
- `src/bin/scout-cli.rs` (`scout-cli.exe`) — Preserves existing CLI (`--top`, `-q`) and Ratatui TUI.

GUI layout & state (`src/gui/`):
- **Top Bar**:
  - Detected drive buttons (`C:\`, `D:\`, ...) + `폴더 선택` (`rfd::FileDialog::pick_folder()`)
  - Active scan root path, `재스캔` (or `취소` while scanning), `CSV 내보내기` (**Builder call**: exports the currently focused folder — which equals the full scan root when at root — on a background thread with completion toast)
  - Search bar (`Ctrl+F` focuses) + `최소 크기` dropdown (`전체`, `10 MB+`, `100 MB+`, `1 GB+`) + `대상` selector (`전체`, `파일만`, `폴더만`) + active extension/scope filter chips (`×` to clear)
- **Central Split Pane**:
  - **Left/Main Panel** (~62% width, resizable):
    - Mode Tabs: `트리` | `대용량 Top 100` | `확장자` | `검색 결과` (auto-switches to `검색 결과` when query/filter becomes active, returns to previous tab when cleared).
    - **Tree Tab**: Flattened visible rows computed from `expanded: HashSet<NodeId>` + current `SortColumn` (`Size`, `Name`, `Files`, `Dirs`, `Modified`) + `SortDir`. Rendered with `egui_extras::TableBuilder` virtual rows (`body.rows(row_height, total_rows, ...)`), so even 100k expanded items render in <1 ms. Each row shows expand/collapse chevron `▶`/`▼` (for dirs), name, inline proportional usage bar painted inside the Size cell, `%` of parent, file count, dir count, and `YYYY-MM-DD HH:MM` modified timestamp.
    - **Top 100 Tab**: Virtual table of top 100 files under the currently focused directory (breadcrumb shows scope + button to switch scope back to root).
    - **Extensions Tab**: Table of extensions sorted by total size with usage bar, share %, file count. Clicking an extension sets the extension filter and shows matching files in `검색 결과`.
    - **Search Tab**: Ranked results from `search_filtered` (limit 500) showing Type, Name, Size, Relative Path, Modified date.
  - **Right Panel** (~38% width, collapsible toggle `트리맵`):
    - Breadcrumb of `treemap_dir` (synced when selecting a directory in the Tree, or double-clicking a Treemap block; `상위 폴더` button to go up).
    - Interactive GPU-painted squarified Treemap with hover highlight + tooltip (`이름`, `크기`, `비율`, `파일 수`), single-click to select & sync tree, double-click directory tile to drill in, right-click for the same file context menu.
- **Context Menu & Delete Confirmation Modal**:
  - Right-click any row or treemap tile:
    - `열기` (default OS handler)
    - `탐색기에서 보기` (`explorer /select,<path>`)
    - `경로 복사` (`ctx.copy_text(...)`)
    - `트리에서 위치 보기` (expands ancestors and scrolls/selects node in Tree tab)
    - `이 폴더 CSV로 내보내기` (for directories; background export with save dialog & toast)
    - `휴지통으로 이동 (삭제)` → opens confirmation modal displaying exact path, total size, and item count → on confirm, runs `trash::delete(&path)` and calls `scan.mark_deleted(id)` + invalidates cached flattened tree / Top 100 / Extensions / Treemap!
- **Bottom Status Bar**:
  - While scanning: progress indicator + live `scanned_files`, `scanned_dirs`, `format_size(scanned_bytes)` + `취소` button.
  - Idle: total size, total files/dirs, scan time (`ms`/`s`), index memory (`approx_memory_bytes`), skipped error count, and transient toast message (e.g. `"휴지통으로 이동 완료"`, `"CSV 저장 완료"`).
- **Caching for 60fps**:
  - Flattened tree rows (`Vec<FlatRow>`), `top_files`, `extension_stats`, and `treemap_tiles` are cached in `GuiApp` and only recomputed when `scan` changes, `expanded` changes, `sort` changes, `scope` changes, `delete` occurs, or treemap rect resizes. Zero per-frame full-tree traversals!

### 5.5 Dependencies Added
- `eframe = "0.31"` (with default `glow` renderer for fastest Windows compile & broad GPU compatibility)
- `egui_extras = "0.31"` (for `TableBuilder` virtual scrolling)
- `rfd = "0.15"` (native Windows folder picker & Save-CSV file dialog)
- `trash = "5"` (safe OS Recycle Bin deletion)
- `windows-sys` (`Win32_Storage_FileSystem` for `GetLogicalDrives` — already pulled transitively)

## 6. Decisions Left to the Builder
- Exact dark/light color palette, treemap tile color mapping (e.g., deterministic HSL palette by extension/directory), and column default widths.
- Exact timestamp formatting helper (minimal civil-date conversion from Unix seconds in ~20 lines of std Rust rather than pulling `chrono`).
- Whether to default initial launch to an empty welcome screen with quick drive cards (`C:\`, `D:\`, `폴더 선택`) so startup is instant (<100ms) rather than auto-scanning `C:\` before the user clicks. *(Recommended default: instant welcome/drive picker view on launch if no path arg is passed; auto-scan immediately if a path CLI arg is passed to `scout.exe <path>`.)*
