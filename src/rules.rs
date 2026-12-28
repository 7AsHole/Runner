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
    Recover,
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
            Recover => "Recover",
            Apps => "App optimizer",
        }
    }
    pub fn temp(self) -> bool {
        matches!(self, Temp | Windows)
    }
    pub fn personal(self) -> bool {
        !self.temp() && !matches!(self, Bin | Recover | Apps)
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
// Tool-managed trees contain intentionally identical files at different paths.
pub fn managed_dir(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let n = name
            .to_string_lossy()
            .trim_end_matches([' ', '.'])
            .to_ascii_lowercase();
        n.starts_with('.')
            || matches!(
                n.as_str(),
                "node_modules"
                    | "venv"
                    | "site-packages"
                    | "__pycache__"
                    | "vendor"
                    | "target"
                    | "build"
                    | "flutter"
                    | "android sdk"
                    | "laragon"
                    | "drivers"
                    | "systemfile"
                    | "gns3"
                    | "virtualbox vms"
                    | "smartpls_workspace"
                    | "adobe"
                    | "premiere pro audio previews"
                    | "adobe premiere pro auto-save"
                    | "image-line"
                    | "rockstar games"
                    | "saved games"
                    | "steam"
                    | "steamapps"
                    | "my games"
                    | "extensions"
                    | "mysql"
                    | "postgresql"
                    | "anaconda3"
                    | "miniconda3"
                    | "gradle"
                    | "sdk"
                    | "plugins"
            )
    })
}
pub fn project_marker(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_string_lossy().to_ascii_lowercase().as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | "cargo.toml"
            | "package.json"
            | "pyproject.toml"
            | "pubspec.yaml"
            | "build.gradle"
            | "build.gradle.kts"
            | "pom.xml"
            | "composer.json"
            | "go.mod"
            | "cmakelists.txt"
    )
}
pub fn duplicate_type(p: &Path) -> bool {
    !p.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        && matches!(
            ext(p).as_str(),
            "jpg"
                | "jpeg"
                | "png"
                | "heic"
                | "heif"
                | "avif"
                | "gif"
                | "bmp"
                | "webp"
                | "tiff"
                | "tif"
                | "dng"
                | "cr2"
                | "nef"
                | "arw"
                | "mp4"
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
                | "mp3"
                | "flac"
                | "wav"
                | "aac"
                | "ogg"
                | "opus"
                | "m4a"
                | "wma"
                | "pdf"
                | "doc"
                | "docx"
                | "ppt"
                | "pptx"
                | "xls"
                | "xlsx"
                | "odt"
                | "ods"
                | "epub"
                | "rtf"
                | "txt"
                | "zip"
                | "rar"
                | "7z"
                | "tar"
                | "gz"
                | "xz"
                | "bz2"
        )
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
        Duplicates => size > 0 && size >= value.saturating_mul(1048576) && duplicate_type(p),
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
