//! Restore a snapshot of the current user's Recycle Bin. Never purge items.
use crate::scan::Progress;
use std::{
    fs,
    io::ErrorKind,
    os::windows::fs::MetadataExt,
    path::{Component, Path, Prefix},
    sync::atomic::Ordering::Relaxed,
};
use trash::TrashItem;

pub fn preview(g: &Progress) -> Result<Vec<TrashItem>, String> {
    let mut items =
        trash::os_limited::list().map_err(|e| format!("Cannot read the Recycle Bin: {e}"))?;
    if g.stopped() {
        return Ok(vec![]);
    }
    // Restore parents first. For duplicate paths the latest version gets priority.
    items.sort_by_cached_key(|i| {
        (
            i.original_parent.components().count(),
            std::cmp::Reverse(i.time_deleted),
        )
    });
    Ok(items)
}
fn prepare(item: &TrashItem) -> Result<(), String> {
    let parent = &item.original_parent;
    let path = item.original_path();
    if !parent.is_absolute()
        || !matches!(parent.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        || !matches!(Path::new(&item.name).components().next(),Some(Component::Normal(name)) if name==item.name)
        || path.components().any(|c| match c {
            Component::Normal(s) => {
                let s = s.to_string_lossy();
                s.contains(':') || s.ends_with(['.', ' '])
            }
            Component::ParentDir | Component::CurDir => true,
            _ => false,
        })
    {
        return Err("Invalid or non-local destination".into());
    }
    for dir in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = match fs::symlink_metadata(dir) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound && dir.parent().is_some() => {
                fs::create_dir(dir).map_err(|e| format!("Cannot recreate parent folder: {e}"))?;
                fs::symlink_metadata(dir).map_err(|e| e.to_string())?
            }
            Err(e) => return Err(e.to_string()),
        };
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err("Parent is linked or not a folder".into());
        }
    }
    match fs::symlink_metadata(path) {
        Ok(_) => Err("Already exists".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}
pub fn run(items: Vec<TrashItem>, g: &Progress) -> (String, Vec<String>) {
    run_with(items, g, |item| {
        trash::os_limited::restore_all([item])
            .map_err(|e| format!("Windows could not restore this item: {e}"))
    })
}
fn run_with(
    items: Vec<TrashItem>,
    g: &Progress,
    mut restore: impl FnMut(TrashItem) -> Result<(), String>,
) -> (String, Vec<String>) {
    let total = items.len();
    g.total.store(total, Relaxed);
    let mut restored = 0;
    let mut skipped = Vec::new();
    for item in items {
        if g.stopped() {
            break;
        }
        let path = item.original_path();
        let result = prepare(&item).and_then(|_| restore(item)).and_then(|_| {
            fs::symlink_metadata(&path)
                .map(|_| ())
                .map_err(|_| "Could not verify the restored path".to_string())
        });
        match result {
            Ok(()) => restored += 1,
            Err(e) => skipped.push(format!("{e}\n{}", path.display())),
        }
        g.count.fetch_add(1, Relaxed);
    }
    let remaining = total - restored - skipped.len();
    (
        format!(
            "Restored {restored}   /   {} skipped   /   {remaining} unprocessed",
            skipped.len()
        ),
        skipped,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    fn item(parent: &Path, name: &str) -> TrashItem {
        TrashItem {
            id: name.into(),
            name: name.into(),
            original_parent: parent.into(),
            time_deleted: 1,
        }
    }
    #[test]
    fn restore_missing_only() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        fs::write(p.join("existing"), "keep").unwrap();
        let items = vec![
            item(p, "existing"),
            item(p, "../outside"),
            item(p, "blocked"),
            item(&p.join("sub"), "ok"),
            item(&p.join("sub"), "ok"),
        ];
        let (report, errors) = run_with(items, &Progress::default(), |i| {
            if i.name == "blocked" {
                return Err("Access denied".into());
            }
            fs::write(i.original_path(), "restored").map_err(|e| e.to_string())
        });
        assert!(report.starts_with("Restored 1"));
        assert_eq!(errors.len(), 4);
        assert_eq!(fs::read(p.join("existing")).unwrap(), b"keep");
        assert_eq!(fs::read(p.join("sub/ok")).unwrap(), b"restored");
    }
    #[test]
    fn cancel_before_restore() {
        let g = Progress::default();
        g.stop.store(true, Relaxed);
        let (report, _) = run_with(vec![item(Path::new(r"C:\"), "skip")], &g, |_| panic!());
        assert!(report.ends_with("1 unprocessed"));
    }
}
