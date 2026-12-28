use crate::rules::*;
use rayon::prelude::*;
use std::{
    collections::HashMap,
    fs,
    io::{Read, Seek, SeekFrom},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    time::SystemTime,
};
#[derive(Default)]
pub struct Progress {
    pub stop: AtomicBool,
    pub count: AtomicUsize,
    pub skipped: AtomicUsize,
    pub hashing: AtomicBool,
    pub sampling: AtomicBool,
    pub total: AtomicUsize,
    pub bytes_read: AtomicU64,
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
    pub verified: Option<Box<blake3::Hash>>,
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
        verified: None,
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
                    verified: None,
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
                if m.personal()
                    && entries
                        .iter()
                        .flatten()
                        .any(|e| project_marker(e.file_name()))
                {
                    entries.clear();
                    return;
                }
                entries.retain(|r| {
                    let Ok(e) = r else {
                        err.fetch_add(1, Relaxed);
                        return false;
                    };
                    // Files get their one metadata lookup below. Only directories
                    // need checking here, before the walker queues their children.
                    if !e.file_type().is_dir() {
                        return e.file_type().is_file()
                            && (!m.personal() || personal_type(Path::new(e.file_name())));
                    }
                    let path = e.path();
                    if m.personal() && managed_dir(&path) {
                        return false;
                    }
                    let Ok(md) = fs::symlink_metadata(&path) else {
                        err.fetch_add(1, Relaxed);
                        return false;
                    };
                    md.file_attributes() & 0x400 == 0 && !(m.personal() && protected(&path))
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
            out = duplicates(out, g)?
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

const SAMPLE_THRESHOLD: u64 = 1024 * 1024;
const BLOCK: usize = 8192;
const BUFFER: usize = 256 * 1024;

fn open_candidate(i: &Item) -> Option<fs::File> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};
    if !plain(&i.path) {
        return None;
    }
    let f = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(&i.path)
        .ok()?;
    // The shared-read handle prevents writes while reading. Use the same handle
    // for identity checks and skip hard links, which share one allocation.
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info).ok()?;
    }
    let time = |t: windows::Win32::Foundation::FILETIME| {
        (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
    };
    if info.nNumberOfLinks != 1
        || info.dwFileAttributes & (0x400 | 0x4 | 0x1000 | 0x400000 | 0x10) != 0
        || time(info.ftCreationTime) != i.created
        || time(info.ftLastWriteTime) != i.stamp
        || (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow) != i.size
    {
        return None;
    }
    Some(f)
}

fn digest(i: &Item, g: &Progress, buf: &mut [u8], sample: bool) -> Option<blake3::Hash> {
    let mut file = open_candidate(i)?;
    let mut hash = blake3::Hasher::new();
    if sample {
        // Samples are a rejection filter only. Full verification reopens and
        // revalidates each candidate, then hashes the entire file from byte 0.
        let block = &mut buf[..BLOCK];
        for offset in [
            0,
            (i.size / 2 / BLOCK as u64) * BLOCK as u64,
            i.size - BLOCK as u64,
        ] {
            if g.stopped() {
                return None;
            }
            file.seek(SeekFrom::Start(offset)).ok()?;
            file.read_exact(block).ok()?;
            g.bytes_read.fetch_add(BLOCK as u64, Relaxed);
            hash.update(block);
        }
    } else {
        let mut left = i.size;
        while left > 0 {
            if g.stopped() {
                return None;
            }
            let len = left.min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..len]).ok()?;
            g.bytes_read.fetch_add(len as u64, Relaxed);
            hash.update(&buf[..len]);
            left -= len as u64;
        }
    }
    Some(hash.finalize())
}

fn hash_pass(items: Vec<Item>, g: &Progress, sample: bool) -> Vec<Vec<Item>> {
    g.count.store(0, Relaxed);
    g.total.store(items.len(), Relaxed);
    g.sampling.store(sample, Relaxed);
    let hashes: Vec<_> = items
        .into_par_iter()
        .map_init(
            || vec![0; if sample { BLOCK } else { BUFFER }],
            |buf, i| {
                if g.stopped() {
                    return None;
                }
                let digest = digest(&i, g, buf, sample);
                g.count.fetch_add(1, Relaxed);
                if digest.is_none() && !g.stopped() {
                    g.skip()
                }
                digest.map(|h| ((i.size, h), i))
            },
        )
        .flatten()
        .collect();
    let mut groups = HashMap::new();
    for (key, i) in hashes {
        groups.entry(key).or_insert_with(Vec::new).push(i)
    }
    groups.into_values().filter(|v| v.len() > 1).collect()
}

fn duplicates(items: Vec<Item>, g: &Progress) -> Result<Vec<Item>, String> {
    let mut counts = HashMap::new();
    for i in &items {
        *counts.entry(i.size).or_insert(0usize) += 1
    }
    let (large, mut verify): (Vec<_>, Vec<_>) = items
        .into_iter()
        .filter(|i| counts[&i.size] > 1)
        .partition(|i| i.size >= SAMPLE_THRESHOLD);
    drop(counts);
    if g.stopped() {
        return Ok(vec![]);
    }
    // Bound concurrent file reads independently of the CPU's logical core count.
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .map_err(|e| e.to_string())?;
    g.hashing.store(true, Relaxed);
    pool.install(move || {
        if !large.is_empty() {
            verify.extend(hash_pass(large, g, true).into_iter().flatten());
        }
        if g.stopped() {
            return Ok(vec![]);
        }
        let groups = hash_pass(verify, g, false);
        let mut out = vec![];
        for (n, group) in groups.into_iter().enumerate() {
            for mut item in group {
                item.group = n + 1;
                out.push(item)
            }
        }
        Ok(out)
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn samples_only_reject_mismatches() {
        let d = tempfile::Builder::new()
            .prefix("runner-fixture-")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap();
        let mut data = vec![0u8; SAMPLE_THRESHOLD as usize];
        // Eight unique candidates, followed by a pair and a sample collision.
        for n in 1..=8u8 {
            data[0] = n;
            fs::write(d.path().join(format!("{n}.mp4")), &data).unwrap();
        }
        let g = Progress::default();
        let first = run(Mode::Duplicates, d.path(), 0, &g).unwrap();
        assert!(first.is_empty());
        let bytes = g.bytes_read.load(Relaxed);
        eprintln!(
            "8 distinct files: {bytes} bytes read vs {} full",
            8 * SAMPLE_THRESHOLD
        );
        assert_eq!(bytes, 8 * 3 * BLOCK as u64);
        fs::write(d.path().join("copy.mp4"), &data).unwrap();
        data[BLOCK + 10] = 42;
        fs::write(d.path().join("sample_collision.mp4"), &data).unwrap();
        let g = Progress::default();
        let results = run(Mode::Duplicates, d.path(), 0, &g).unwrap();
        assert_eq!(results.len(), 2);
        assert!(results[0].path.ends_with("8.mp4"));
        assert!(results[1].path.ends_with("copy.mp4"));
        assert_eq!(
            g.bytes_read.load(Relaxed),
            10 * 3 * BLOCK as u64 + 3 * SAMPLE_THRESHOLD
        );
        let g = Progress::default();
        assert!(run(Mode::Duplicates, d.path(), 2, &g).unwrap().is_empty());
        assert_eq!(g.bytes_read.load(Relaxed), 0);
    }
    #[test]
    fn skip_managed_trees_and_stale_candidates() {
        let d = tempfile::Builder::new()
            .prefix("runner-fixture-")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap();
        let path = d.path().join("original.mp4");
        for name in [
            ".gitignore",
            "cargo.exe",
            "model.bin",
            "project.prproj",
            "data.db",
            "VM.vbox",
            "settings.json",
            "lib.dll",
            "python.py",
            "x.rs",
        ] {
            fs::write(d.path().join(name), b"abc").unwrap();
        }
        let repo = d.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join("tracked.mp4"), b"abc").unwrap();
        let project = d.path().join("project");
        fs::create_dir_all(project.join("assets")).unwrap();
        fs::write(project.join("package.json"), b"{}").unwrap();
        fs::write(project.join("assets/photo.jpg"), b"abc").unwrap();
        fs::write(&path, b"abc").unwrap();
        for name in [
            ".cargo",
            ".rustup",
            ".codex",
            "node_modules",
            ".venv",
            "Premiere Pro Audio Previews",
            "Adobe",
            "VirtualBox VMs",
            "GNS3",
            "Drivers",
            "flutter",
            "laragon",
            ".vscode",
            ".gradle",
            ".antigravity",
            "Image-Line",
            "systemfile",
        ] {
            let dir = d.path().join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("copy.mp4"), b"abc").unwrap();
        }
        let g = Progress::default();
        assert!(run(Mode::Duplicates, d.path(), 0, &g).unwrap().is_empty());
        assert_eq!(g.bytes_read.load(Relaxed), 0);
        assert_eq!(g.total.load(Relaxed), 0);
        fs::write(d.path().join("allowed.jpg"), b"abc").unwrap();
        assert_eq!(
            run(Mode::Duplicates, d.path(), 0, &Progress::default())
                .unwrap()
                .len(),
            2
        );
        let item = snapshot(path.clone(), &fs::metadata(&path).unwrap(), false);
        fs::write(&path, b"changed").unwrap();
        assert!(open_candidate(&item).is_none());
    }
    #[test]
    fn hard_links_are_not_extra_copies() {
        // The checkout may be on exFAT. Use the user's system temp volume.
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("file");
        fs::write(&path, b"abc").unwrap();
        let item = snapshot(path.clone(), &fs::metadata(&path).unwrap(), false);
        assert!(open_candidate(&item).is_some());
        if let Err(err) = fs::hard_link(&path, d.path().join("link")) {
            if matches!(err.raw_os_error(), Some(1 | 50)) {
                return;
            }
            panic!("{err}");
        }
        assert!(open_candidate(&item).is_none());
    }
    #[test]
    fn all_find_tabs_prune_managed_trees() {
        let d = tempfile::Builder::new()
            .prefix("runner-fixture-")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap();
        for folder in ["games", "App", "creative projects", "project", "vacation"] {
            let dir = d.path().join(folder);
            fs::create_dir(&dir).unwrap();
            if folder == "project" {
                fs::write(dir.join("Cargo.toml"), "").unwrap();
            }
            for f in ["shot.mov", "Screenshot.png"] {
                fs::write(dir.join(f), "abc").unwrap()
            }
        }
        for (mode, count) in [
            (Mode::Large, 2),
            (Mode::Videos, 1),
            (Mode::Screenshots, 1),
            (Mode::Duplicates, 2),
        ] {
            let files = run(mode, d.path(), 0, &Progress::default()).unwrap();
            assert_eq!(files.len(), count);
            assert!(files
                .iter()
                .all(|i| i.path.starts_with(d.path().join("vacation"))));
        }
    }
    #[test]
    fn fixture_scan() {
        let d = tempfile::Builder::new()
            .prefix("runner-fixture-")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap();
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
