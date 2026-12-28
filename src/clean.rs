use crate::{rules::*, scan::*};
use std::{
    fs,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    sync::atomic::Ordering::Relaxed,
};
use windows::Win32::{
    Foundation::{BOOLEAN, HANDLE},
    Storage::FileSystem::*,
};
fn recycle_reason(err: trash::Error) -> String {
    use windows::Win32::UI::Shell::*;
    let trash::Error::Os { code, description } = err else {
        return format!("Could not recycle: {err}");
    };
    let reason = match windows::core::HRESULT(code) {
        COPYENGINE_E_ACCESS_DENIED_SRC | windows::Win32::Foundation::E_ACCESSDENIED => {
            "Windows denied access to the source file"
        }
        COPYENGINE_E_SHARING_VIOLATION_SRC => "File in use",
        COPYENGINE_E_RECYCLE_FORCE_NUKE | COPYENGINE_E_RECYCLE_BIN_NOT_FOUND => {
            "Recycle Bin unavailable on this drive"
        }
        COPYENGINE_E_RECYCLE_SIZE_TOO_BIG => "File too large for the Recycle Bin",
        COPYENGINE_E_RECYCLE_PATH_TOO_LONG => "Path too long for the Recycle Bin",
        _ => return format!("Could not recycle: {description}"),
    };
    format!("{reason} (0x{code:08X})")
}
fn check(i: &Item, delete: bool) -> Result<fs::File, String> {
    if !plain(&i.path) {
        return Err("Missing or linked path".into());
    }
    let file = fs::OpenOptions::new()
        .access_mode(if delete { 0x10080 } else { 0x80 })
        .custom_flags(0x200000)
        .share_mode(0)
        .open(&i.path)
        .map_err(|e| e.to_string())?;
    let m = file.metadata().map_err(|e| e.to_string())?;
    if !eligible(&m) {
        return Err("No longer an eligible local file".into());
    }
    if m.permissions().readonly() {
        return Err("Read-only file".into());
    }
    if m.creation_time() != i.created || m.last_write_time() != i.stamp || m.len() != i.size {
        return Err("File changed since preview".into());
    }
    Ok(file)
}
fn remove_temp(i: &Item) -> Result<(), String> {
    let f = check(i, true)?;
    let info = FILE_DISPOSITION_INFO {
        DeleteFile: BOOLEAN(1),
    };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(f.as_raw_handle()),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    }
    .map_err(|e| e.to_string())
}
fn one(m: Mode, root: &Path, i: &Item, bin: &[trash::TrashItem]) -> Result<(), String> {
    if !i.path.starts_with(root) || !i.selected {
        return Err("Outside selection".into());
    }
    if m == Mode::Bin {
        let t = i.bin.as_ref().ok_or("Missing preview")?;
        let live = bin
            .iter()
            .find(|x| {
                x.id == t.id
                    && x.time_deleted == t.time_deleted
                    && x.name == t.name
                    && x.original_parent == t.original_parent
            })
            .ok_or("Bin entry changed")?;
        if bin_size(live) != Some(i.size) {
            return Err("Size changed".into());
        }
        return trash::os_limited::purge_all([live]).map_err(|e| e.to_string());
    }
    if m.temp() {
        if !matches_file(m, &i.path, i.size, i.days * 86400, 0) {
            return Err("Outside temp rules".into());
        }
        return remove_temp(i);
    }
    if !m.personal() || !find_allowed(&i.path) {
        return Err("Protected app, project or unsupported file type".into());
    }
    drop(check(i, false)?);
    // Pinned trash version uses ITransferSource::RecycleItem without permanent fallback.
    trash::delete(&i.path).map_err(recycle_reason)
}
// A folder can become a project after Find caches its results. Recheck
// markers once per directory per cleanup, including parent folders.
fn safe_tree(
    path: &Path,
    root: &Path,
    seen: &mut std::collections::HashMap<std::path::PathBuf, bool>,
) -> bool {
    if !path.starts_with(root) || !find_allowed(path) || !plain(path) {
        return false;
    }
    path.ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .all(|dir| {
            *seen.entry(dir.to_owned()).or_insert_with(|| {
                fs::read_dir(dir).is_ok_and(|mut entries| {
                    entries.all(|entry| entry.is_ok_and(|e| !project_marker(&e.file_name())))
                })
            })
        })
}
pub struct Cleanup {
    pub message: String,
    pub errors: Vec<String>,
    pub removed: std::collections::HashSet<std::path::PathBuf>,
}
pub fn run(m: Mode, drive: &Path, files: Vec<Item>, g: &Progress) -> Result<Cleanup, String> {
    let mut removed = std::collections::HashSet::new();
    let dir = root(m, drive)?;
    let bin = if m == Mode::Bin {
        trash::os_limited::list().map_err(|e| e.to_string())?
    } else {
        vec![]
    };
    let mut errors = vec![];
    let mut bytes = 0u64;
    let mut done = 0;
    // A cached duplicate group may have lost its retained copy since the scan.
    let mut keepers = std::collections::HashMap::new();
    if m == Mode::Duplicates {
        for i in files.iter().filter(|i| !i.selected) {
            keepers.entry(i.group).or_insert(i);
        }
    }
    let mut checked_dirs = std::collections::HashMap::new();
    for i in files.iter().filter(|i| i.selected) {
        if g.stopped() {
            break;
        }
        let result = if m.personal() && !safe_tree(&i.path, &dir, &mut checked_dirs) {
            Err("Protected project or inaccessible folder".into())
        } else if m == Mode::Duplicates {
            keepers
                .get(&i.group)
                .and_then(|keep| check(keep, false).ok())
                .ok_or_else(|| {
                    "Retained copy unavailable or changed. Rescan before recycling.".to_owned()
                })
                .and_then(|_guard| one(m, &dir, i, &bin))
        } else {
            one(m, &dir, i, &bin)
        };
        match result {
            Ok(()) => {
                bytes += i.size;
                done += 1;
                if m.personal() {
                    removed.insert(i.path.clone());
                }
            }
            Err(e) => errors.push(format!("{e}\n{}", i.path.display())),
        }
        g.count.fetch_add(1, Relaxed);
    }
    Ok(Cleanup {
        message: format!(
            "{} {done} files ({})   ·   {} skipped{}",
            if m.personal() { "Recycled" } else { "Deleted" },
            crate::size(bytes),
            errors.len(),
            if g.stopped() { "   ·   Cancelled" } else { "" }
        ),
        errors,
        removed,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguish_recycle_errors() {
        let reason = |code| {
            recycle_reason(trash::Error::Os {
                code,
                description: "unneeded details".into(),
            })
        };
        let denied = reason(-2144927711);
        assert!(
            denied.contains("denied") && denied.contains("0x80270021") && !denied.contains("Bin")
        );
        assert!(
            reason(windows::Win32::UI::Shell::COPYENGINE_E_RECYCLE_BIN_NOT_FOUND.0)
                .contains("Bin unavailable")
        );
    }
    #[test]
    fn new_project_after_scan() {
        let dir = tempfile::Builder::new()
            .prefix("runner-fixture-")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap();
        let path = dir.path().join("movie.mp4");
        fs::write(&path, "abc").unwrap();
        assert!(safe_tree(&path, dir.path(), &mut Default::default()));
        fs::write(dir.path().join("package.json"), "{}").unwrap();
        assert!(!safe_tree(&path, dir.path(), &mut Default::default()));
    }
    #[test]
    fn dummy_cleanup() {
        let d = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let p = d.path().join(name);
            fs::write(&p, b"1234").unwrap();
            let mut i = snapshot(p.clone(), &fs::metadata(p).unwrap(), true);
            i.days = 2;
            i
        };
        let a = make("locked.tmp");
        let b = make("changed.tmp");
        let c = make("free.tmp");
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&a.path)
            .unwrap();
        fs::write(&b.path, b"new content").unwrap();
        assert!(one(Mode::Temp, d.path(), &a, &[]).is_err());
        assert_eq!(
            one(Mode::Temp, d.path(), &b, &[]).unwrap_err(),
            "File changed since preview"
        );
        one(Mode::Temp, d.path(), &c, &[]).unwrap();
        assert!(!c.path.exists());
        assert!(b.path.exists());
    }
}

// Resolve the actual recycled payload through the Shell. Never construct a
// deletion target from the original path or a filename alone.
fn payload(t: &trash::TrashItem) -> Result<std::path::PathBuf, String> {
    use windows::{
        core::HSTRING,
        Win32::{System::Com::CoTaskMemFree, UI::Shell::*},
    };
    let path = unsafe {
        let shell: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(t.id.as_os_str()), None)
            .map_err(|e| e.to_string())?;
        let name = shell
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|e| e.to_string())?;
        use std::os::windows::ffi::OsStringExt;
        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.0.cast()));
        path
    };
    if !path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .is_some_and(|v| v.eq_ignore_ascii_case("$Recycle.Bin"))
        || !path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_ascii_uppercase().starts_with("$R"))
    {
        return Err("Cannot verify Recycle Bin location".into());
    }
    Ok(path)
}
fn open_regular(path: &Path, share: u32) -> Result<fs::File, String> {
    if !plain(path) {
        return Err("Missing or linked file".into());
    }
    let f = fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(|e| e.to_string())?;
    let m = f.metadata().map_err(|e| e.to_string())?;
    if !eligible(&m) {
        return Err("Not a local regular file".into());
    }
    // A comparison of the default stream says nothing about alternate streams.
    // Fail closed when the filesystem cannot enumerate them.
    let mut streams = [0u64; 128];
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(f.as_raw_handle()),
            FileStreamInfo,
            streams.as_mut_ptr().cast(),
            std::mem::size_of_val(&streams) as u32,
        )
        .map_err(|_| "Cannot verify file streams")?;
        let first = &*streams.as_ptr().cast::<FILE_STREAM_INFO>();
        if first.NextEntryOffset != 0
            || first.StreamNameLength != 14
            || std::slice::from_raw_parts(streams.as_ptr().cast::<u16>().add(12), 7)
                != [58, 58, 36, 68, 65, 84, 65]
        {
            return Err("Additional or unknown streams".into());
        }
    }
    Ok(f)
}
fn compare(
    original: &Path,
    bin: &Path,
    g: &Progress,
    buf: &mut [u8],
) -> Result<(fs::File, fs::File, u64, blake3::Hash), String> {
    use std::io::Read;
    if original.components().any(|c| {
        c.as_os_str().eq_ignore_ascii_case("$Recycle.Bin")
            || matches!(c, std::path::Component::ParentDir)
    }) {
        return Err("Invalid original path".into());
    }
    // Keep the original open without write or delete sharing through the purge.
    let mut a = open_regular(original, 1)?;
    let mut b = open_regular(bin, 5)?;
    let size = a.metadata().map_err(|e| e.to_string())?.len();
    if b.metadata().map_err(|e| e.to_string())?.len() != size {
        return Err("Different sizes".into());
    }
    let mut hash = blake3::Hasher::new();
    let (x, y) = buf.split_at_mut(buf.len() / 2);
    let mut left = size;
    while left > 0 {
        if g.stopped() {
            return Err("Cancelled".into());
        }
        let n = left.min(x.len() as u64) as usize;
        a.read_exact(&mut x[..n])
            .and_then(|_| b.read_exact(&mut y[..n]))
            .map_err(|e| e.to_string())?;
        if x[..n] != y[..n] {
            return Err("Different contents".into());
        }
        hash.update(&x[..n]);
        left -= n as u64;
    }
    Ok((a, b, size, hash.finalize()))
}
pub fn find_matches(items: Vec<trash::TrashItem>, g: &Progress) -> Result<Vec<Item>, String> {
    use windows::Win32::System::Com::*;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| e.to_string())?;
    }
    let mut matches = vec![];
    let mut buf = vec![0; 262144];
    g.total.store(items.len(), Relaxed);
    for t in items {
        if g.stopped() {
            break;
        }
        let path = t.original_path();
        let result = payload(&t).and_then(|p| compare(&path, &p, g, &mut buf));
        match result {
            Ok((_original, _bin, size, hash)) => matches.push(Item {
                path,
                size,
                verified: Some(Box::new(hash)),
                bin: Some(t),
                selected: false,
                days: 0,
                stamp: 0,
                created: 0,
                group: 0,
            }),
            Err(_) => {
                g.skipped.fetch_add(1, Relaxed);
            }
        }
        g.count.fetch_add(1, Relaxed);
    }
    unsafe {
        CoUninitialize();
    }
    matches.sort_by_key(|i| std::cmp::Reverse(i.size));
    Ok(matches)
}
fn checked_purge(
    item: &Item,
    live: &trash::TrashItem,
    path: &Path,
    g: &Progress,
    buf: &mut [u8],
    purge: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let prev = item.bin.as_ref().ok_or("Missing preview")?;
    if !item.selected
        || prev.id != live.id
        || prev.time_deleted != live.time_deleted
        || live.original_path() != item.path
        || prev.original_path() != item.path
    {
        return Err("Bin entry changed".into());
    }
    let (_original, _bin, size, hash) = compare(&item.path, path, g, buf)?;
    if size != item.size || item.verified.as_deref() != Some(&hash) {
        return Err("Changed since preview".into());
    }
    if g.stopped() {
        return Err("Cancelled".into());
    }
    purge()
}
pub fn purge_matches(files: Vec<Item>, g: &Progress) -> Result<(String, Vec<String>), String> {
    let live: std::collections::HashMap<_, _> = trash::os_limited::list()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|t| (t.id.clone(), t))
        .collect();
    let mut buf = vec![0; 262144];
    let mut skipped = vec![];
    let mut done = 0;
    let mut bytes = 0;
    g.total.store(files.len(), Relaxed);
    for item in files {
        if g.stopped() {
            break;
        }
        let result = item
            .bin
            .as_ref()
            .and_then(|t| live.get(&t.id))
            .ok_or_else(|| "No longer in the bin".to_string())
            .and_then(|t| {
                checked_purge(&item, t, &payload(t)?, g, &mut buf, || {
                    trash::os_limited::purge_all([t]).map_err(|e| e.to_string())
                })
            });
        match result {
            Ok(()) => {
                done += 1;
                bytes += item.size;
            }
            Err(e) => skipped.push(format!("{e}\n{}", item.path.display())),
        }
        g.count.fetch_add(1, Relaxed);
    }
    Ok((
        format!(
            "Deleted {done} bin copies ({}) / {} skipped{}",
            crate::size(bytes),
            skipped.len(),
            if g.stopped() { " / Cancelled" } else { "" }
        ),
        skipped,
    ))
}

#[cfg(test)]
mod recovered_tests {
    use super::*;
    #[test]
    fn purge_gate() {
        let d = tempfile::tempdir().unwrap();
        let original = d.path().join("original.txt");
        let bin = d.path().join("recycled.txt");
        let g = Progress::default();
        let mut buf = [0; 8];
        let t = trash::TrashItem {
            id: "test".into(),
            original_parent: d.path().into(),
            name: "original.txt".into(),
            time_deleted: 42,
        };
        fs::write(&bin, b"abcdefg").unwrap();
        assert!(compare(&original, &bin, &g, &mut buf).is_err());
        fs::write(&original, b"abcdefX").unwrap();
        assert!(compare(&original, &bin, &g, &mut buf).is_err());
        fs::write(&original, b"abcdefg").unwrap();
        let hash = compare(&original, &bin, &g, &mut buf).unwrap().3;
        let mut item = snapshot(original.clone(), &fs::metadata(&original).unwrap(), false);
        item.bin = Some(t.clone());
        item.verified = Some(Box::new(hash));
        assert!(checked_purge(&item, &t, &bin, &g, &mut buf, || panic!()).is_err());
        item.selected = true;
        let mut stale = t.clone();
        stale.time_deleted += 1;
        assert!(checked_purge(&item, &stale, &bin, &g, &mut buf, || panic!()).is_err());
        let mut called = false;
        checked_purge(&item, &t, &bin, &g, &mut buf, || {
            called = true;
            assert!(fs::OpenOptions::new().write(true).open(&original).is_err());
            Ok(())
        })
        .unwrap();
        assert!(called);
        fs::write(&original, b"changed").unwrap();
        assert!(checked_purge(&item, &t, &bin, &g, &mut buf, || panic!()).is_err());
        fs::write(&bin, b"changed").unwrap();
        assert!(checked_purge(&item, &t, &bin, &g, &mut buf, || panic!()).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"changed");
    }
}
