mod apps;
mod clean;
mod guide;
mod recover;
pub mod rules;
pub mod scan;
pub mod ui;
pub fn size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.;
    for u in ["KiB", "MiB", "GiB", "TiB"] {
        if v < 1024.0 || u == "TiB" {
            return format!("{v:.1} {u}");
        }
        v /= 1024.0
    }
    unreachable!()
}
