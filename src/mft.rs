use crate::scanner::{ScanProgress, ScanResult};
use std::io;
use std::path::Path;

/// Decodes NTFS non-resident data runs into `(lcn, cluster_count)` pairs.
/// Sparse runs (`lcn_offset == 0` with `lcn_bytes == 0`) are skipped.
pub fn parse_data_runs(runs: &[u8]) -> Vec<(i64, u64)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut cur_lcn = 0i64;

    while pos < runs.len() {
        let header = runs[pos];
        if header == 0 {
            break;
        }
        pos += 1;
        let len_size = (header & 0x0F) as usize;
        let off_size = (header >> 4) as usize;
        if len_size == 0 || len_size > 8 || off_size > 8 || pos + len_size + off_size > runs.len() {
            break;
        }

        let mut cluster_len = 0u64;
        for i in 0..len_size {
            cluster_len |= (runs[pos + i] as u64) << (i * 8);
        }
        pos += len_size;

        if off_size == 0 {
            // Sparse run — no physical disk clusters.
            continue;
        }

        let mut raw_off = 0i64;
        for i in 0..off_size {
            raw_off |= (runs[pos + i] as i64) << (i * 8);
        }
        // Sign-extend off_size-byte signed integer.
        let sign_bit = 1i64 << (off_size * 8 - 1);
        if (raw_off & sign_bit) != 0 && off_size < 8 {
            raw_off |= !0i64 << (off_size * 8);
        }
        pos += off_size;

        cur_lcn += raw_off;
        if cur_lcn >= 0 && cluster_len > 0 {
            out.push((cur_lcn, cluster_len));
        }
    }
    out
}

/// Applies the NTFS Update Sequence Array (USA) fixup to an MFT record in place.
pub fn apply_usa_fixup(record: &mut [u8], sector_size: usize) -> bool {
    if record.len() < 48 || sector_size < 512 || &record[0..4] != b"FILE" {
        return false;
    }
    let usa_off = u16::from_le_bytes([record[4], record[5]]) as usize;
    let usa_count = u16::from_le_bytes([record[6], record[7]]) as usize;
    if usa_count < 2 || usa_off + usa_count * 2 > record.len() {
        return false;
    }
    let usn = [record[usa_off], record[usa_off + 1]];
    for i in 1..usa_count {
        let sector_end = i * sector_size;
        if sector_end > record.len() {
            break;
        }
        if record[sector_end - 2] != usn[0] || record[sector_end - 1] != usn[1] {
            return false;
        }
        let fix_off = usa_off + i * 2;
        record[sector_end - 2] = record[fix_off];
        record[sector_end - 1] = record[fix_off + 1];
    }
    true
}

#[derive(Debug, Clone)]
pub struct ParsedMftRecord {
    pub frn: u64,
    pub base_frn: u64,
    pub parent_frn: u64,
    pub is_dir: bool,
    pub name: String,
    pub name_namespace: u8,
    pub size: u64,
    pub modified_secs: u32,
    pub data_runs: Vec<(i64, u64)>,
}

const NTFS_EPOCH_DIFF_SECS: u64 = 11_644_473_600;

fn filetime_to_unix_secs(ft: u64) -> u32 {
    let secs = ft / 10_000_000;
    secs.saturating_sub(NTFS_EPOCH_DIFF_SECS)
        .min(u32::MAX as u64) as u32
}

/// Parses a single NTFS MFT file record segment.
pub fn parse_mft_record(
    record: &mut [u8],
    frn: u64,
    sector_size: usize,
    extract_data_runs: bool,
) -> Option<ParsedMftRecord> {
    if !apply_usa_fixup(record, sector_size) {
        return None;
    }
    let flags = u16::from_le_bytes([record[22], record[23]]);
    if (flags & 0x0001) == 0 {
        // Not in use (deleted record).
        return None;
    }
    let is_dir = (flags & 0x0002) != 0;
    let base_ref = u64::from_le_bytes(record[32..40].try_into().ok()?);
    let base_frn = base_ref & 0x0000_FFFF_FFFF_FFFF;

    let mut off = u16::from_le_bytes([record[20], record[21]]) as usize;
    let mut parent_frn = u64::MAX;
    let mut name = String::new();
    let mut name_namespace = 255u8; // prefer non-DOS (namespace != 2)
    let mut size = 0u64;
    let mut modified_secs = 0u32;
    let mut data_runs = Vec::new();

    while off + 16 <= record.len() {
        let attr_type = u32::from_le_bytes(record[off..off + 4].try_into().ok()?);
        if attr_type == 0xFFFF_FFFF {
            break;
        }
        let attr_len = u32::from_le_bytes(record[off + 4..off + 8].try_into().ok()?) as usize;
        if attr_len < 16 || off + attr_len > record.len() {
            break;
        }
        let non_resident = record[off + 8];
        let attr_name_len = record[off + 9];

        match attr_type {
            // $STANDARD_INFORMATION (0x10)
            0x10 if non_resident == 0 && off + 24 <= record.len() => {
                let val_len = u32::from_le_bytes(record[off + 16..off + 20].try_into().ok()?) as usize;
                let val_off = u16::from_le_bytes(record[off + 20..off + 22].try_into().ok()?) as usize;
                let start = off + val_off;
                if val_len >= 16 && start + 16 <= off + attr_len {
                    let ft = u64::from_le_bytes(record[start + 8..start + 16].try_into().ok()?);
                    modified_secs = filetime_to_unix_secs(ft);
                }
            }
            // $FILE_NAME (0x30)
            0x30 if non_resident == 0 && off + 24 <= record.len() => {
                let val_len = u32::from_le_bytes(record[off + 16..off + 20].try_into().ok()?) as usize;
                let val_off = u16::from_le_bytes(record[off + 20..off + 22].try_into().ok()?) as usize;
                let start = off + val_off;
                if val_len >= 66 && start + 66 <= off + attr_len {
                    let fn_name_len = record[start + 64] as usize;
                    let ns = record[start + 65];
                    let bytes_needed = 66 + fn_name_len * 2;
                    if start + bytes_needed <= off + attr_len {
                        // Prefer Win32(1)/Win32+DOS(3)/POSIX(0) over DOS-only(2).
                        let better = name_namespace == 255 || (name_namespace == 2 && ns != 2);
                        if better {
                            let pref = u64::from_le_bytes(record[start..start + 8].try_into().ok()?);
                            parent_frn = pref & 0x0000_FFFF_FFFF_FFFF;
                            name_namespace = ns;
                            let utf16: Vec<u16> = record[start + 66..start + bytes_needed]
                                .chunks_exact(2)
                                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                                .collect();
                            name = String::from_utf16_lossy(&utf16);
                            if modified_secs == 0 && start + 24 <= off + attr_len {
                                let ft = u64::from_le_bytes(
                                    record[start + 16..start + 24].try_into().ok()?,
                                );
                                modified_secs = filetime_to_unix_secs(ft);
                            }
                        }
                    }
                }
            }
            // $DATA (0x80) — primary unnamed stream only
            0x80 if attr_name_len == 0 => {
                if non_resident == 0 && off + 24 <= record.len() {
                    if !is_dir {
                        let val_len =
                            u32::from_le_bytes(record[off + 16..off + 20].try_into().ok()?) as u64;
                        if val_len > size {
                            size = val_len;
                        }
                    }
                } else if non_resident == 1 && off + 56 <= record.len() {
                    let lowest_vcn =
                        u64::from_le_bytes(record[off + 16..off + 24].try_into().ok()?);
                    if !is_dir && lowest_vcn == 0 {
                        let real_size =
                            u64::from_le_bytes(record[off + 48..off + 56].try_into().ok()?);
                        if real_size > size {
                            size = real_size;
                        }
                    }
                    if extract_data_runs {
                        let runs_off =
                            u16::from_le_bytes(record[off + 32..off + 34].try_into().ok()?) as usize;
                        if off + runs_off < off + attr_len {
                            data_runs.extend(parse_data_runs(&record[off + runs_off..off + attr_len]));
                        }
                    }
                }
            }
            _ => {}
        }

        off += attr_len;
    }

    Some(ParsedMftRecord {
        frn,
        base_frn,
        parent_frn,
        is_dir,
        name,
        name_namespace,
        size,
        modified_secs,
        data_runs,
    })
}

/// Checks whether the current process has raw NTFS volume access (Administrator elevation).
pub fn is_mft_capable(drive: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let Some(letter) = drive_root_letter(drive) else {
            return false;
        };
        open_volume_handle(letter).is_ok()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = drive;
        false
    }
}

/// Relaunches the current executable with UAC elevation (`runas`) on Windows.
pub fn relaunch_elevated(target_path: Option<&Path>) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let exe = std::env::current_exe()?;
        let verb: Vec<u16> = "runas\0".encode_utf16().collect();
        let file: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let params_buf: Option<Vec<u16>> = target_path.map(|p| {
            format!("\"{}\"\0", p.display())
                .encode_utf16()
                .collect()
        });
        let params_ptr = params_buf
            .as_ref()
            .map(|v| v.as_ptr())
            .unwrap_or(std::ptr::null());

        let res = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                params_ptr,
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res as isize) > 32 {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "관리자 권한 승격이 취소되었거나 실패했습니다",
            ))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_path;
        Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
    }
}

#[cfg(target_os = "windows")]
fn drive_root_letter(path: &Path) -> Option<char> {
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    if (bytes.len() == 2 && bytes[1] == b':')
        || (bytes.len() == 3 && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/'))
    {
        let c = (bytes[0] as char).to_ascii_uppercase();
        if c.is_ascii_alphabetic() {
            return Some(c);
        }
    }
    None
}

#[cfg(target_os = "windows")]
struct VolumeHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(target_os = "windows")]
impl Drop for VolumeHandle {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(target_os = "windows")]
fn open_volume_handle(letter: char) -> io::Result<VolumeHandle> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    const GENERIC_READ: u32 = 0x8000_0000;
    let wide: Vec<u16> = format!("\\\\.\\{letter}:\0").encode_utf16().collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_SEQUENTIAL_SCAN,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(VolumeHandle(handle))
}

#[cfg(target_os = "windows")]
fn read_volume_at(handle: &VolumeHandle, byte_offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, SetFilePointerEx, FILE_BEGIN};

    let mut new_pos = 0i64;
    let ok = unsafe { SetFilePointerEx(handle.0, byte_offset as i64, &mut new_pos, FILE_BEGIN) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut read_bytes = 0u32;
    let ok = unsafe {
        ReadFile(
            handle.0,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut read_bytes,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(read_bytes as usize)
}

/// Attempts an ultra-fast raw NTFS MFT scan for Windows drive roots (e.g. `C:\`).
/// Returns `Err` when not a drive root, not NTFS, or lacking Administrator permission,
/// so the caller can fall back seamlessly to the standard filesystem walker.
pub fn try_scan_ntfs_mft(root: &Path, progress: &ScanProgress) -> io::Result<Option<ScanResult>> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (root, progress);
        Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
    }

    #[cfg(target_os = "windows")]
    {
        use crate::scanner::RawMftItem;
        use rayon::prelude::*;
        use std::time::Instant;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        use windows_sys::Win32::System::Ioctl::{
            FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER,
        };

        let started = Instant::now();
        let Some(letter) = drive_root_letter(root) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a drive root",
            ));
        };
        if progress.is_cancelled() {
            return Ok(None);
        }

        let handle = open_volume_handle(letter)?;
        let mut vol_data: NTFS_VOLUME_DATA_BUFFER = unsafe { std::mem::zeroed() };
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle.0,
                FSCTL_GET_NTFS_VOLUME_DATA,
                std::ptr::null(),
                0,
                (&mut vol_data as *mut NTFS_VOLUME_DATA_BUFFER).cast(),
                std::mem::size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }

        let sector_size = (vol_data.BytesPerSector as usize).max(512);
        let cluster_size = vol_data.BytesPerCluster as u64;
        let record_size = vol_data.BytesPerFileRecordSegment as usize;
        let mft_valid_len = vol_data.MftValidDataLength.max(0) as u64;
        let mft_start_lcn = vol_data.MftStartLcn.max(0) as u64;

        if record_size < 512 || cluster_size == 0 || mft_valid_len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid NTFS volume geometry",
            ));
        }

        // Read MFT Record #0 ($MFT itself) to get all physical LCN data runs of $MFT.
        let mut rec0 = vec![0u8; record_size.max(sector_size)];
        let n = read_volume_at(&handle, mft_start_lcn * cluster_size, &mut rec0)?;
        if n < record_size {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "failed to read MFT record 0",
            ));
        }
        let parsed0 = parse_mft_record(&mut rec0[..record_size], 0, sector_size, true)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "corrupt MFT record 0"))?;
        if parsed0.data_runs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "no MFT data runs found",
            ));
        }

        let total_records_est = (mft_valid_len / record_size as u64) as usize;
        // Dense Vec indexed directly by FRN (eliminates 1.6M HashMap hashes/allocs).
        let mut base_records: Vec<Option<RawMftItem>> = Vec::with_capacity(total_records_est + 64);
        base_records.resize_with(total_records_est + 64, || None);
        let mut ext_records: Vec<ParsedMftRecord> = Vec::new();

        // Read each $MFT extent sequentially in 8 MB chunks and parse records in parallel.
        let chunk_records = (8 * 1024 * 1024) / record_size;
        let chunk_bytes_cap = chunk_records * record_size;
        let mut buf = vec![0u8; chunk_bytes_cap];
        let mut current_frn = 0u64;
        let mut remaining_mft_bytes = mft_valid_len;

        for (lcn, clusters) in parsed0.data_runs {
            if remaining_mft_bytes == 0 {
                break;
            }
            let run_bytes = (clusters * cluster_size).min(remaining_mft_bytes);
            let mut run_pos = 0u64;

            while run_pos < run_bytes {
                if progress.is_cancelled() {
                    return Ok(None);
                }
                let to_read = ((run_bytes - run_pos) as usize).min(chunk_bytes_cap);
                let aligned_read = ((to_read + sector_size - 1) / sector_size) * sector_size;
                let read_slice = &mut buf[..aligned_read.min(chunk_bytes_cap)];
                let disk_off = (lcn as u64) * cluster_size + run_pos;
                let got = read_volume_at(&handle, disk_off, read_slice)?;
                if got < record_size {
                    break;
                }
                let valid_len = got.min(to_read);
                let num_recs = valid_len / record_size;
                let start_frn = current_frn;

                let parsed_batch: Vec<ParsedMftRecord> = read_slice[..num_recs * record_size]
                    .par_chunks_exact_mut(record_size)
                    .enumerate()
                    .filter_map(|(i, rec)| {
                        parse_mft_record(rec, start_frn + i as u64, sector_size, false)
                    })
                    .collect();

                let mut batch_files = 0u64;
                let mut batch_dirs = 0u64;
                let mut batch_bytes = 0u64;

                for rec in parsed_batch {
                    if rec.base_frn != 0 {
                        ext_records.push(rec);
                        continue;
                    }
                    if rec.frn < 24 && rec.frn != 5 {
                        continue;
                    }
                    if rec.is_dir {
                        batch_dirs += 1;
                    } else {
                        batch_files += 1;
                        batch_bytes = batch_bytes.saturating_add(rec.size);
                    }
                    let idx = rec.frn as usize;
                    if idx >= base_records.len() {
                        base_records.resize_with(idx + 1, || None);
                    }
                    base_records[idx] = Some(RawMftItem {
                        parent_frn: rec.parent_frn,
                        name: rec.name,
                        is_dir: rec.is_dir,
                        size: rec.size,
                        modified_secs: rec.modified_secs,
                    });
                }

                progress.add_counts(batch_files, batch_dirs, batch_bytes);
                current_frn += num_recs as u64;
                run_pos += (num_recs * record_size) as u64;
            }

            remaining_mft_bytes = remaining_mft_bytes.saturating_sub(run_bytes);
        }

        // Merge extension records ($DATA / $FILE_NAME overflow) back into their base FRNs.
        for ext in ext_records {
            let bidx = ext.base_frn as usize;
            if let Some(Some(base)) = base_records.get_mut(bidx) {
                if ext.size > base.size && !base.is_dir {
                    base.size = ext.size;
                }
                if base.name.is_empty() && !ext.name.is_empty() {
                    base.name = ext.name;
                    base.parent_frn = ext.parent_frn;
                }
                if ext.modified_secs > base.modified_secs {
                    base.modified_secs = ext.modified_secs;
                }
            }
        }

        if progress.is_cancelled() {
            return Ok(None);
        }

        let root_path = std::path::PathBuf::from(format!("{letter}:\\"));
        let res = crate::scanner::build_scan_result_from_mft(
            root_path,
            base_records,
            5, // NTFS root directory is always FRN 5
            started.elapsed().as_millis(),
        );
        Ok(Some(res))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ntfs_data_runs_including_negative_offsets_and_sparse() {
        // Run 1: len=0x10 (16 clusters), lcn_off=+0x04 (LCN 4) -> header 0x11
        // Run 2: sparse len=0x05, off_size=0 -> header 0x01
        // Run 3: len=0x08 (8 clusters), lcn_off=-2 (0xFE) -> header 0x11, LCN = 4 + (-2) = 2
        // Terminator: 0x00
        let runs = [0x11, 0x10, 0x04, 0x01, 0x05, 0x11, 0x08, 0xFE, 0x00];
        assert_eq!(parse_data_runs(&runs), vec![(4, 16), (2, 8)]);
    }

    #[test]
    fn parses_synthetic_mft_record_with_fixup_filename_and_data() {
        let mut rec = vec![0u8; 1024];
        rec[0..4].copy_from_slice(b"FILE");
        // USA at offset 48, count 3 (USN + 2 sectors)
        rec[4..6].copy_from_slice(&48u16.to_le_bytes());
        rec[6..8].copy_from_slice(&3u16.to_le_bytes());
        // First attribute at offset 56
        rec[20..22].copy_from_slice(&56u16.to_le_bytes());
        // Flags: IN_USE (0x0001)
        rec[22..24].copy_from_slice(&1u16.to_le_bytes());
        // Write USN = 0x1234 at USA and at sector ends 510..512 and 1022..1024
        rec[48..50].copy_from_slice(&0x1234u16.to_le_bytes());
        rec[50..52].copy_from_slice(&0xAAAAu16.to_le_bytes());
        rec[52..54].copy_from_slice(&0xBBBBu16.to_le_bytes());
        rec[510..512].copy_from_slice(&0x1234u16.to_le_bytes());
        rec[1022..1024].copy_from_slice(&0x1234u16.to_le_bytes());

        // Attribute 1: $FILE_NAME (0x30) at offset 56
        let name_utf16: Vec<u16> = "test.rs".encode_utf16().collect();
        let val_len = 66 + name_utf16.len() * 2;
        let attr1_len = ((24 + val_len + 7) / 8) * 8;
        let a1 = 56;
        rec[a1..a1 + 4].copy_from_slice(&0x30u32.to_le_bytes());
        rec[a1 + 4..a1 + 8].copy_from_slice(&(attr1_len as u32).to_le_bytes());
        rec[a1 + 8] = 0; // resident
        rec[a1 + 16..a1 + 20].copy_from_slice(&(val_len as u32).to_le_bytes());
        rec[a1 + 20..a1 + 22].copy_from_slice(&24u16.to_le_bytes());
        // parent FRN = 5
        rec[a1 + 24..a1 + 32].copy_from_slice(&5u64.to_le_bytes());
        rec[a1 + 24 + 64] = name_utf16.len() as u8;
        rec[a1 + 24 + 65] = 1; // Win32 namespace
        for (i, &u) in name_utf16.iter().enumerate() {
            let p = a1 + 24 + 66 + i * 2;
            rec[p..p + 2].copy_from_slice(&u.to_le_bytes());
        }

        // Attribute 2: non-resident $DATA (0x80) with real_size = 123_456
        let a2 = a1 + attr1_len;
        let attr2_len = 64usize;
        rec[a2..a2 + 4].copy_from_slice(&0x80u32.to_le_bytes());
        rec[a2 + 4..a2 + 8].copy_from_slice(&(attr2_len as u32).to_le_bytes());
        rec[a2 + 8] = 1; // non-resident
        rec[a2 + 9] = 0; // unnamed stream
        rec[a2 + 16..a2 + 24].copy_from_slice(&0u64.to_le_bytes()); // lowest_vcn = 0
        rec[a2 + 48..a2 + 56].copy_from_slice(&123_456u64.to_le_bytes());

        // End marker
        let a3 = a2 + attr2_len;
        rec[a3..a3 + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());

        let parsed = parse_mft_record(&mut rec, 42, 512, false).unwrap();
        assert_eq!(parsed.frn, 42);
        assert_eq!(parsed.parent_frn, 5);
        assert_eq!(parsed.name, "test.rs");
        assert!(!parsed.is_dir);
        assert_eq!(parsed.size, 123_456);
        assert_eq!(&rec[510..512], &0xAAAAu16.to_le_bytes());
    }
}
