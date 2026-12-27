use crate::rules::*;
use rayon::prelude::*;
use std::{
    collections::HashMap,
    fs,
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    time::SystemTime,
};
#[derive(Default)]
pub struct Progress {
    pub stop: AtomicBool,
    pub count: AtomicUsize,
    pub skipped: AtomicUsize,
    pub hashing: AtomicBool,
}
impl Progress {
    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }
    fn skip(&self) {
        self.skipped.fetch_add(1, Relaxed);
    }
}
#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub size: u64,
    pub stamp: u64,
    pub created: u64,
    pub days: u64,
    pub selected: bool,
    pub group: usize,
    pub bin: Option<trash::TrashItem>,
}
pub fn drives() -> Vec<(PathBuf, u64, u64)> {
    sysinfo::Disks::new_with_refreshed_list()
        .iter()
        .filter(|d| d.mount_point().as_os_str().len() == 3)
        .map(|d| (d.mount_point().into(), d.available_space(), d.total_space()))
        .collect()
}
pub fn root(m: Mode, drive: &Path) -> Result<PathBuf, String> {
    let p = match m {
        Mode::Temp => {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing LocalAppData")?)
                .join("Temp")
        }
        Mode::Windows => {
            if !unsafe { windows::Win32::UI::Shell::IsUserAnAdmin() }.as_bool() {
                return Err("Start Runner as administrator for Windows temp.".into());
            }
            PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?).join("Temp")
        }
        _ => drive.into(),
    };
    if !p.starts_with(drive) {
        return Err(format!("Choose the drive containing {}", p.display()));
    }
    Ok(p)
}
pub fn plain(p: &Path) -> bool {
    p.is_absolute()
        && p.ancestors()
            .all(|a| fs::symlink_metadata(a).is_ok_and(|m| m.file_attributes() & 0x400 == 0))
}
pub fn eligible(meta: &fs::Metadata) -> bool {
    meta.is_file() && meta.file_attributes() & (0x400 | 0x4 | 0x1000 | 0x400000) == 0
}
pub fn snapshot(path: PathBuf, meta: &fs::Metadata, selected: bool) -> Item {
    Item {
        path,
        size: meta.len(),
        stamp: meta.last_write_time(),
        created: meta.creation_time(),
        days: meta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .unwrap_or_default()
            .as_secs()
            / 86400,
        selected,
        bin: None,
        group: 0,
    }
}
pub fn bin_size(t: &trash::TrashItem) -> Option<u64> {
    match trash::os_limited::metadata(t).ok()?.size {
        trash::TrashItemSize::Bytes(n) => Some(n),
        _ => None,
    }
}
pub fn run(m: Mode, drive: &Path, value: u64, g: &Progress) -> Result<Vec<Item>, String> {
    let mut out = vec![];
    if m == Mode::Bin {
        for t in trash::os_limited::list().map_err(|e| e.to_string())? {
            if g.stopped() {
                break;
            }
            if !t.original_parent.starts_with(drive) {
                continue;
            }
            g.count.fetch_add(1, Relaxed);
            if let Some(size) = bin_size(&t) {
                out.push(Item {
                    path: t.original_parent.join(&t.name),
                    size,
                    stamp: 0,
                    created: 0,
                    days: 0,
                    selected: false,
                    group: 0,
                    bin: Some(t),
                })
            } else {
                g.skip()
            }
        }
    } else {
        let dir = root(m, drive)?;
        if !plain(&dir) {
            return Err("Folder inaccessible or linked".into());
        }
        let now = SystemTime::now();
        let skipped = std::sync::Arc::new(AtomicUsize::new(0));
        let err = skipped.clone();
        let walk = jwalk::WalkDir::new(dir)
            .skip_hidden(false)
            .follow_links(false)
            .process_read_dir(move |_, _, _, entries| {
                entries.retain(|r| {
                    let Ok(e) = r else {
                        err.fetch_add(1, Relaxed);
                        return false;
                    };
                    let Ok(md) = fs::symlink_metadata(e.path()) else {
                        err.fetch_add(1, Relaxed);
                        return false;
                    };
                    md.file_attributes() & 0x400 == 0
                        && !(md.is_dir() && m.personal() && protected(&e.path()))
                })
            });
        for r in walk {
            if g.stopped() {
                return Ok(vec![]);
            }
            let Ok(e) = r else {
                g.skip();
                continue;
            };
            if !e.file_type().is_file() {
                continue;
            }
            g.count.fetch_add(1, Relaxed);
            let p = e.path();
            let Ok(md) = fs::symlink_metadata(&p) else {
                g.skip();
                continue;
            };
            let age = md
                .modified()
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .unwrap_or_default()
                .as_secs();
            if eligible(&md) && matches_file(m, &p, md.len(), age, value) {
                out.push(snapshot(p, &md, m.temp()))
            }
        }
        g.skipped.fetch_add(skipped.load(Relaxed), Relaxed);
        if m == Mode::Duplicates {
            out = duplicates(out, g)
        }
    }
    out.sort_unstable_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then(a.group.cmp(&b.group))
            .then(a.path.cmp(&b.path))
    });
    Ok(out)
}
fn digest(i: &Item, g: &Progress) -> Option<blake3::Hash> {
    if !plain(&i.path) {
        return None;
    }
    let mut f = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x200000)
        .open(&i.path)
        .ok()?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0; 262144];
    while !g.stopped() {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            return Some(h.finalize());
        }
        h.update(&buf[..n]);
    }
    None
}
fn duplicates(items: Vec<Item>, g: &Progress) -> Vec<Item> {
    g.hashing.store(true, Relaxed);
    g.count.store(0, Relaxed);
    let mut counts = HashMap::new();
    for i in &items {
        *counts.entry(i.size).or_insert(0usize) += 1
    }
    let hashes: Vec<_> = items
        .into_par_iter()
        .filter(|i| counts[&i.size] > 1 && !g.stopped())
        .filter_map(|i| {
            let h = digest(&i, g);
            g.count.fetch_add(1, Relaxed);
            if h.is_none() {
                g.skip()
            }
            h.map(|k| (k, i))
        })
        .collect();
    let mut groups = HashMap::new();
    for (k, i) in hashes {
        groups.entry(k).or_insert_with(Vec::new).push(i)
    }
    let mut out = vec![];
    for (n, v) in groups.into_values().filter(|v| v.len() > 1).enumerate() {
        for mut i in v {
            i.group = n + 1;
            out.push(i)
        }
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixture_scan() {
        let d = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let p = d.path();
        for (name, data) in [
            ("a.mp4", "abc"),
            ("b.MOV", "abc"),
            ("c.mp4", "xyz"),
            ("big.mkv", "1234567"),
            ("x.lnk", "abc"),
        ] {
            fs::write(p.join(name), data).unwrap();
        }
        fs::create_dir(p.join("Windows")).unwrap();
        fs::write(p.join("Windows/hidden.mp4"), "abc").unwrap();
        let g = Progress::default();
        let v = run(Mode::Videos, p, 0, &g).unwrap();
        assert_eq!(v.len(), 4);
        assert_eq!(v[0].size, 7);
        assert!(v.iter().all(|i| !i.selected));
        let dup = run(Mode::Duplicates, p, 0, &g).unwrap();
        assert_eq!(dup.len(), 2);
        assert_eq!(dup[0].group, dup[1].group);
        assert!(run(Mode::Videos, p, 1, &g).unwrap().is_empty());
        g.stop.store(true, Relaxed);
        assert!(run(Mode::Videos, p, 0, &g).unwrap().is_empty());
    }
}
