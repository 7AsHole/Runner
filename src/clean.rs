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
    if !eligible(&m)
        || m.creation_time() != i.created
        || m.last_write_time() != i.stamp
        || m.len() != i.size
        || m.permissions().readonly()
    {
        return Err("Changed or read-only".into());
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
    if !m.personal() || protected(&i.path) {
        return Err("Protected".into());
    }
    drop(check(i, false)?);
    // Pinned trash version uses ITransferSource::RecycleItem without permanent fallback.
    trash::delete(&i.path)
        .map_err(|e| format!("Recycle Bin unavailable or file cannot be recycled. Skipped: {e}"))
}
pub fn run(
    m: Mode,
    drive: &Path,
    files: Vec<Item>,
    g: &Progress,
) -> Result<(String, Vec<String>), String> {
    let dir = root(m, drive)?;
    let bin = if m == Mode::Bin {
        trash::os_limited::list().map_err(|e| e.to_string())?
    } else {
        vec![]
    };
    let mut errors = vec![];
    let mut bytes = 0u64;
    let mut done = 0;
    for i in files {
        if g.stopped() {
            break;
        }
        match one(m, &dir, &i, &bin) {
            Ok(()) => {
                bytes += i.size;
                done += 1
            }
            Err(e) => errors.push(format!("{}   ·   {e}", i.path.display())),
        }
        g.count.fetch_add(1, Relaxed);
    }
    Ok((
        format!(
            "{} {done} files ({})   ·   {} skipped{}",
            if m.personal() { "Recycled" } else { "Deleted" },
            crate::size(bytes),
            errors.len(),
            if g.stopped() { "   ·   Cancelled" } else { "" }
        ),
        errors,
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(one(Mode::Temp, d.path(), &b, &[]).is_err());
        one(Mode::Temp, d.path(), &c, &[]).unwrap();
        assert!(!c.path.exists());
        assert!(b.path.exists());
    }
}
