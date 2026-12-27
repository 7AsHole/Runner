use std::path::Path;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Temp,
    Windows,
    Bin,
    Videos,
    Screenshots,
    Large,
    Duplicates,
    Apps,
}
use Mode::*;
impl Mode {
    pub fn title(self) -> &'static str {
        match self {
            Temp => "User temp",
            Windows => "Windows temp",
            Bin => "Recycle Bin",
            Videos => "Videos",
            Screenshots => "Screenshots",
            Large => "Large files",
            Duplicates => "Duplicates",
            Apps => "App optimizer",
        }
    }
    pub fn temp(self) -> bool {
        matches!(self, Temp | Windows)
    }
    pub fn personal(self) -> bool {
        !self.temp() && !matches!(self, Bin | Apps)
    }
}
pub fn protected(p: &Path) -> bool {
    p.components().any(|c| {
        matches!(
            c.as_os_str()
                .to_string_lossy()
                .trim_end_matches([' ', '.'])
                .to_ascii_lowercase()
                .as_str(),
            "windows"
                | "windows.old"
                | "program files"
                | "program files (x86)"
                | "programdata"
                | "system volume information"
                | "$recycle.bin"
                | "recovery"
                | "windowsapps"
                | "appdata"
        )
    })
}
pub fn ext(p: &Path) -> String {
    p.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
pub fn matches_file(m: Mode, p: &Path, size: u64, age: u64, value: u64) -> bool {
    let e = ext(p);
    if matches!(
        e.as_str(),
        "lnk" | "url" | "scf" | "pif" | "website" | "library-ms" | "search-ms"
    ) {
        return false;
    }
    match m {
        Temp | Windows => age >= 86400 && matches!(e.as_str(), "tmp" | "temp" | "etl" | "dmp"),
        Videos => {
            age >= value * 86400
                && matches!(
                    e.as_str(),
                    "mp4"
                        | "webm"
                        | "mkv"
                        | "mov"
                        | "avi"
                        | "m4v"
                        | "wmv"
                        | "flv"
                        | "mpg"
                        | "mpeg"
                        | "3gp"
                        | "mts"
                )
        }
        Screenshots => {
            age >= value * 86400
                && matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp")
                && (p
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_lowercase()
                    .replace([' ', '_', '-'], "")
                    .starts_with("screenshot")
                    || p.ancestors().skip(1).any(|a| {
                        a.file_name()
                            .is_some_and(|n| n.eq_ignore_ascii_case("Screenshots"))
                    }))
        }
        Large => size >= value * 1048576,
        Duplicates => size > 0,
        _ => false,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundaries() {
        assert!(protected(Path::new(r"D:\PROGRAM FILES (x86)\test")));
        assert!(!matches_file(Temp, Path::new("draft.docx"), 50, 999999, 0));
        assert!(!matches_file(Temp, Path::new("a.tmp"), 50, 86399, 0));
        assert!(matches_file(
            Screenshots,
            Path::new("Screen Shot 2.PNG"),
            50,
            86400,
            1
        ));
        assert!(!matches_file(Videos, Path::new("a.mp4.lnk"), 50, 86400, 0));
    }
}
