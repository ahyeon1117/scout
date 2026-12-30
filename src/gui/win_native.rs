use eframe::egui;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Summary of Windows Recycle Bin contents across all drives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecycleBinInfo {
    pub item_count: u64,
    pub total_bytes: u64,
}

/// Queries total item count and size currently held in the Recycle Bin.
pub fn query_recycle_bin() -> RecycleBinInfo {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            i64Size: 0,
            i64NumItems: 0,
        };
        let hr = unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) };
        if hr == 0 {
            RecycleBinInfo {
                item_count: info.i64NumItems.max(0) as u64,
                total_bytes: info.i64Size.max(0) as u64,
            }
        } else {
            RecycleBinInfo::default()
        }
    }
    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME") else {
            return RecycleBinInfo::default();
        };
        let trash_dir = PathBuf::from(home).join(".Trash");
        let Ok(entries) = std::fs::read_dir(&trash_dir) else {
            return RecycleBinInfo::default();
        };
        let mut item_count = 0u64;
        let mut total_bytes = 0u64;
        for entry in entries.flatten() {
            let p = entry.path();
            if let Ok(meta) = std::fs::symlink_metadata(&p) {
                item_count += 1;
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    total_bytes = total_bytes.saturating_add(dir_size_shallow(&p, 0));
                } else {
                    total_bytes = total_bytes.saturating_add(meta.len());
                }
            }
        }
        RecycleBinInfo {
            item_count,
            total_bytes,
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        RecycleBinInfo::default()
    }
}

#[cfg(target_os = "macos")]
fn dir_size_shallow(dir: &Path, depth: u32) -> u64 {
    if depth > 16 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                sum = sum.saturating_add(dir_size_shallow(&p, depth + 1));
            } else {
                sum = sum.saturating_add(meta.len());
            }
        }
    }
    sum
}

/// Empties the OS Trash / Recycle Bin (no native UI/sound since Scout confirms first).
pub fn empty_recycle_bin() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Shell::{
            SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
        };
        let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
        let hr = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), std::ptr::null(), flags) };
        // S_OK (0) or E_UNEXPECTED (0x8000FFFF, returned when Recycle Bin is already empty)
        if hr == 0 || hr == -2147418113_i32 {
            Ok(())
        } else {
            Err(format!("Windows 휴지통 비우기 오류 (HRESULT 0x{:08X})", hr as u32))
        }
    }
    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME") else {
            return Err("HOME 디렉터리를 찾을 수 없습니다.".to_string());
        };
        let trash_dir = PathBuf::from(home).join(".Trash");
        let entries = std::fs::read_dir(&trash_dir)
            .map_err(|e| format!("휴지통 접근 실패 (전체 디스크 접근 권한 필요): {e}"))?;
        let mut first_err: Option<String> = None;
        for entry in entries.flatten() {
            if let Err(e) = permanent_delete_path(&entry.path()) {
                if first_err.is_none() {
                    first_err = Some(e.to_string());
                }
            }
        }
        match first_err {
            Some(err) => Err(format!("일부 휴지통 항목 삭제 실패: {err}")),
            None => Ok(()),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Err("휴지통 비우기는 Windows 및 macOS에서 지원됩니다.".to_string())
    }
}

fn is_dangerous_root_path(path: &Path) -> bool {
    let mut has_normal = false;
    for comp in path.components() {
        if matches!(comp, Component::Normal(_)) {
            has_normal = true;
            break;
        }
    }
    !has_normal
}

fn clear_readonly(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
}

fn remove_dir_recursive_force(dir: &Path) -> io::Result<()> {
    clear_readonly(dir);
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        let meta = std::fs::symlink_metadata(&p)?;
        if meta.file_type().is_symlink() {
            if meta.is_dir() {
                let _ = std::fs::remove_dir(&p).or_else(|_| std::fs::remove_file(&p));
            } else {
                std::fs::remove_file(&p)?;
            }
        } else if meta.is_dir() {
            remove_dir_recursive_force(&p)?;
        } else {
            clear_readonly(&p);
            std::fs::remove_file(&p)?;
        }
    }
    std::fs::remove_dir(dir)
}

/// Permanently deletes a file or directory without moving it to the Recycle Bin.
/// Refuses to delete drive roots (e.g. `C:\`) and does not follow symlinks/junctions.
pub fn permanent_delete_path(path: &Path) -> io::Result<()> {
    if is_dangerous_root_path(path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "루트 드라이브 경로는 영구 삭제할 수 없습니다",
        ));
    }
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        if meta.is_dir() {
            std::fs::remove_dir(path).or_else(|_| std::fs::remove_file(path))
        } else {
            std::fs::remove_file(path)
        }
    } else if meta.is_dir() {
        remove_dir_recursive_force(path)
    } else {
        clear_readonly(path);
        std::fs::remove_file(path)
    }
}

/// Generates a crisp 32x32 RGBA Scout application icon (dark rounded tile + treemap motif).
pub fn generate_scout_icon() -> egui::IconData {
    const W: usize = 32;
    const H: usize = 32;
    let mut rgba = vec![0u8; W * H * 4];

    let set_px = |buf: &mut [u8], x: usize, y: usize, c: [u8; 4]| {
        if x < W && y < H {
            let i = (y * W + x) * 4;
            buf[i..i + 4].copy_from_slice(&c);
        }
    };

    let fill_rect = |buf: &mut [u8], x0: usize, y0: usize, x1: usize, y1: usize, c: [u8; 4]| {
        for y in y0..y1.min(H) {
            for x in x0..x1.min(W) {
                set_px(buf, x, y, c);
            }
        }
    };

    // Rounded dark zinc tile background (radius 6)
    let bg = [24, 24, 28, 255];
    let border = [63, 63, 74, 255];
    for y in 0..H {
        for x in 0..W {
            let dx = if x < 6 {
                6.0 - x as f32 - 0.5
            } else if x >= W - 6 {
                x as f32 - (W - 6) as f32 + 0.5
            } else {
                0.0
            };
            let dy = if y < 6 {
                6.0 - y as f32 - 0.5
            } else if y >= H - 6 {
                y as f32 - (H - 6) as f32 + 0.5
            } else {
                0.0
            };
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 6.0 {
                let on_edge = x == 0 || y == 0 || x == W - 1 || y == H - 1 || dist > 5.1;
                set_px(&mut rgba, x, y, if on_edge { border } else { bg });
            }
        }
    }

    // Geometric Treemap blocks inside the tile
    fill_rect(&mut rgba, 6, 6, 17, 26, [96, 165, 250, 255]); // Left main block (Steel Blue)
    fill_rect(&mut rgba, 19, 6, 26, 16, [228, 176, 78, 255]); // Top-right block (Amber Folder)
    fill_rect(&mut rgba, 19, 18, 26, 26, [76, 184, 152, 255]); // Bottom-right block (Sage Teal)

    egui::IconData {
        rgba,
        width: W as u32,
        height: H as u32,
    }
}

/// Syncs Windows 10/11 DWM title bar dark/light mode with the app's active theme.
/// Returns `true` when at least one visible top-level window of this process was updated.
pub fn apply_windows_titlebar_theme(dark: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::core::BOOL;
        use windows_sys::Win32::Foundation::{HWND, LPARAM};
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
        };

        struct Ctx {
            pid: u32,
            dark: bool,
            visible_applied: bool,
        }

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            unsafe {
                let ctx = &mut *(lparam as *mut Ctx);
                let mut win_pid: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut win_pid);
                if win_pid == ctx.pid {
                    let dark_val: i32 = i32::from(ctx.dark);
                    // Windows 11 & Win10 20H1+ (attr 20) + legacy Win10 1903 fallback (attr 19)
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                        (&dark_val as *const i32).cast(),
                        std::mem::size_of::<i32>() as u32,
                    );
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        19,
                        (&dark_val as *const i32).cast(),
                        std::mem::size_of::<i32>() as u32,
                    );
                    // Windows 11 seamless caption & text colors matching bg_toolbar (0x00BBGGRR)
                    let caption_color: u32 = if ctx.dark { 0x0019_1616 } else { 0x00FF_FFFF };
                    let text_color: u32 = if ctx.dark { 0x00F4_F0EE } else { 0x001B_1818 };
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_CAPTION_COLOR as u32,
                        (&caption_color as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    );
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_TEXT_COLOR as u32,
                        (&text_color as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    );
                    if IsWindowVisible(hwnd) != 0 {
                        ctx.visible_applied = true;
                    }
                }
                1
            }
        }

        let mut ctx = Ctx {
            pid: std::process::id(),
            dark,
            visible_applied: false,
        };
        unsafe {
            EnumWindows(Some(enum_proc), (&mut ctx as *mut Ctx) as LPARAM);
        }
        ctx.visible_applied
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = dark;
        true
    }
}

fn recent_file_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("scout").join("recent.txt"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/scout/recent.txt"))
    }
}

pub fn load_recent_paths() -> Vec<PathBuf> {
    let Some(file) = recent_file_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .take(6)
        .collect()
}

pub fn record_recent_path(path: &Path) {
    let Some(file) = recent_file_path() else {
        return;
    };
    let mut list = load_recent_paths();
    list.retain(|p| !p.as_os_str().eq_ignore_ascii_case(path.as_os_str()));
    list.insert(0, path.to_path_buf());
    list.truncate(6);

    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = list
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = std::fs::write(file, body);
}

pub fn quick_access_folders() -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    if let Some(h) = home {
        for (label, sub) in [
            ("다운로드", Some("Downloads")),
            ("바탕화면", Some("Desktop")),
            ("문서", Some("Documents")),
            ("사용자 폴더", None),
        ] {
            let p = match sub {
                Some(s) => h.join(s),
                None => h.clone(),
            };
            if p.exists() {
                out.push((label, p));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn permanent_delete_removes_readonly_files_and_nested_dirs() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("readonly.txt");
        std::fs::write(&file, b"hello").unwrap();
        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&file, perms).unwrap();

        permanent_delete_path(&file).unwrap();
        assert!(!file.exists());

        let nested = tmp.path().join("dir_a").join("dir_b");
        std::fs::create_dir_all(&nested).unwrap();
        let inner = nested.join("locked.dat");
        std::fs::write(&inner, b"1234").unwrap();
        let mut p2 = std::fs::metadata(&inner).unwrap().permissions();
        p2.set_readonly(true);
        std::fs::set_permissions(&inner, p2).unwrap();

        let dir_a = tmp.path().join("dir_a");
        permanent_delete_path(&dir_a).unwrap();
        assert!(!dir_a.exists());
    }

    #[test]
    fn permanent_delete_refuses_drive_root() {
        let root = if cfg!(windows) {
            Path::new(r"C:\")
        } else {
            Path::new("/")
        };
        let err = permanent_delete_path(root).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }
}
