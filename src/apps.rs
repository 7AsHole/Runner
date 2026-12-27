use std::{path::PathBuf, thread, time::Duration};
use sysinfo::{Pid, ProcessesToUpdate, System};
use windows::{
    core::PWSTR,
    Win32::{Foundation::*, System::Threading::*, UI::WindowsAndMessaging::*},
};
#[derive(Clone, Debug)]
pub struct App {
    pub name: String,
    pub pid: u32,
    pub ram: u64,
    pub cpu: f32,
    pub path: String,
    pub start: u64,
    pub status: &'static str,
}
fn policy(path: &str) -> &'static str {
    let path = path.to_ascii_lowercase();
    if path.is_empty()
        || [
            "\\windows\\",
            "antivirus",
            "defender",
            "security",
            "kaspersky",
            "malwarebytes",
            "avast",
            "mcafee",
            "eset",
            "bitdefender",
            "sophos",
            "norton",
            "crowdstrike",
            "sentinel",
        ]
        .iter()
        .any(|s| path.contains(s))
    {
        return "Protected";
    }
    for folder in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(dir) = std::env::var(folder) {
            for exe in [
                r"VideoLAN\VLC\vlc.exe",
                r"Mozilla Firefox\firefox.exe",
                r"Google\Chrome\Application\chrome.exe",
                r"Microsoft\Edge\Application\msedge.exe",
                r"Notepad++\notepad++.exe",
                r"7-Zip\7zFM.exe",
            ] {
                if path.eq_ignore_ascii_case(&format!("{dir}\\{exe}")) {
                    return if exe.ends_with("7zFM.exe") {
                        "Safe to close"
                    } else {
                        "Ask • verified path"
                    };
                }
            }
        }
    }
    "Ask"
}
impl App {
    pub fn allowed(&self) -> bool {
        matches!(self.status, "Safe to close" | "Ask • verified path")
    }
}
pub fn list() -> Vec<App> {
    let mut s = System::new();
    s.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::new()
            .with_memory()
            .with_cpu()
            .with_exe(sysinfo::UpdateKind::OnlyIfNotSet)
            .with_user(sysinfo::UpdateKind::OnlyIfNotSet),
    );
    thread::sleep(Duration::from_millis(450));
    s.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::new()
            .with_memory()
            .with_cpu()
            .with_exe(sysinfo::UpdateKind::OnlyIfNotSet)
            .with_user(sysinfo::UpdateKind::OnlyIfNotSet),
    );
    let me = s
        .process(Pid::from_u32(std::process::id()))
        .and_then(|p| p.user_id());
    let mut rows = vec![];
    for (&pid, p) in s.processes() {
        let path = p.exe().map(|p| p.display().to_string()).unwrap_or_default();
        let status = if me.is_none() || me != p.user_id() || pid.as_u32() == std::process::id() {
            "Protected"
        } else {
            policy(&path)
        };
        rows.push(App {
            name: p.name().to_string_lossy().into(),
            pid: pid.as_u32(),
            ram: p.memory(),
            cpu: p.cpu_usage() / std::thread::available_parallelism().map_or(1, usize::from) as f32,
            path,
            start: p.start_time(),
            status,
        });
    }
    rows.sort_by_key(|a| std::cmp::Reverse(a.ram));
    rows
}
struct Process(HANDLE);
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
unsafe extern "system" fn request(hwnd: HWND, data: LPARAM) -> BOOL {
    let pid = data.0 as u32;
    let mut owner = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut owner));
    if owner == pid && IsWindowVisible(hwnd).as_bool() {
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    BOOL(1)
}
pub fn close(a: &App, force: bool, keep: &[String]) -> Result<bool, String> {
    if !a.allowed() || keep.contains(&a.name.to_lowercase()) || a.start == 0 {
        return Err("Protected".into());
    }
    let mut flags = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    if force {
        flags |= PROCESS_TERMINATE
    }
    unsafe {
        let h = Process(OpenProcess(flags, false, a.pid).map_err(|e| e.to_string())?);
        let mut critical = BOOL(1);
        IsProcessCritical(h.0, &mut critical).map_err(|e| e.to_string())?;
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .map_err(|e| e.to_string())?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        if critical.as_bool()
            || path != a.path
            || !crate::scan::plain(&PathBuf::from(&path))
            || !list()
                .iter()
                .any(|b| b.pid == a.pid && b.path == path && b.start == a.start && b.allowed())
        {
            return Err("Process changed or protected".into());
        }
        if force {
            TerminateProcess(h.0, 1).map_err(|e| e.to_string())?
        } else {
            EnumWindows(Some(request), LPARAM(a.pid as isize)).map_err(|e| e.to_string())?
        }
        match WaitForSingleObject(h.0, 4000) {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT if !force => Ok(false),
            _ => Err("Could not verify exit".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protection() {
        assert_eq!(policy(r"C:\Windows\system32\chrome.exe"), "Protected");
        assert_eq!(policy(r"D:\Security\AV.exe"), "Protected");
        assert_eq!(policy(r"D:\Other\chrome.exe"), "Ask");
        assert_eq!(
            policy(&format!(
                r"{}\VideoLAN\VLC\vlc.exe",
                std::env::var("ProgramFiles").unwrap()
            )),
            "Ask • verified path"
        );
        let rows = list();
        assert!(rows
            .iter()
            .any(|a| a.pid == std::process::id() && !a.allowed()));
        assert!(rows.iter().any(|a| a.status != "Protected"));
    }
}
