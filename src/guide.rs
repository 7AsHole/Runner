//! Local hints are informational. Only apps::App::allowed controls access.
use crate::apps::App;
use windows::{core::HSTRING, Win32::Storage::FileSystem::*};

pub fn hint(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name.to_ascii_lowercase().as_str(){
 "conhost.exe" => ("Windows Console Host handles input and output for command-line programs.","Leave it running. Closing it can interrupt commands or scripts."),
 "svchost.exe"=>("Windows Service Host runs background services. Different instances can host different services.","Leave it running. Stopping services can disrupt networking, audio or updates."),
 "explorer.exe"=>("Windows desktop, taskbar and File Explorer.","Closing it can interrupt file operations and hide the desktop."),
 "dwm.exe"=>("Desktop Window Manager draws windows and desktop effects.","Leave it running to avoid disrupting the display."),
 "lsass.exe"|"winlogon.exe"|"csrss.exe"|"wininit.exe"|"services.exe"|"smss.exe"|"system"|"registry"|"secure system"=>("Core Windows component supporting system services or sign-in.","Stopping it may end your session or destabilize Windows."),
 "msmpeng.exe"|"securityhealthservice.exe"|"nissrv.exe"|"securityhealthsystray.exe"=>("Windows security or antivirus component.","Keep it running to preserve security monitoring and alerts."),
 "audiodg.exe"=>("Windows audio processing.","Closing it can interrupt sound."),
 "searchindexer.exe"|"searchhost.exe"|"searchprotocolhost.exe"=>("Helps Windows index or search files and apps.","Closing it can interrupt search or indexing."),
 "runtimebroker.exe"=>("Helps Windows manage permissions for apps.","Leave it running so apps can access permitted features."),
 "taskmgr.exe"=>("Task Manager shows processes and resource usage.","Closing it ends the monitoring view."),
 "dllhost.exe"=>("COM Surrogate hosts components for other applications.","A component may be handling files. Leave it running."),
 "msedgewebview2.exe"=>("WebView2 displays web content inside other desktop apps.","Closing it can blank or disrupt another app."),
 "chrome.exe"|"firefox.exe"|"msedge.exe"|"brave.exe"|"opera.exe"=>("Web browser. Separate processes can handle tabs, extensions or rendering.","Usually OK after saving forms and finishing downloads or calls. Close the browser window first if possible."),
 "vlc.exe"=>("VLC plays, streams and converts media.","Usually OK when idle. Check for recordings, streams or conversions first."),
 "7zfm.exe"=>("7-Zip File Manager browses and extracts archives.","Usually OK when idle. Wait for compression or extraction to finish."),
 "notepad++.exe"|"notepad.exe"|"code.exe"|"devenv.exe"|"cursor.exe"=>("Text or code editor.","Save changes and stop any builds, terminals or debugging sessions first."),
 "winword.exe"|"excel.exe"|"powerpnt.exe"=>("Microsoft Office document editor.","Save open documents before closing."),
 "cmd.exe"|"powershell.exe"|"pwsh.exe"|"windowsterminal.exe"=>("Command shell or terminal for running commands and scripts.","Closing it may stop running jobs. Check the terminal first."),
 "python.exe"|"pythonw.exe"|"node.exe"|"java.exe"|"javaw.exe"|"dotnet.exe"=>("Runtime that runs scripts, programs or background services.","The name alone cannot identify the workload. Check what launched it first."),
 "onedrive.exe"|"dropbox.exe"|"googledrivefs.exe"=>("Synchronizes files with cloud storage.","Wait for uploads and downloads to finish. Sync pauses when closed."),
 "steam.exe"|"steamwebhelper.exe"|"epicgameslauncher.exe"=>("Game launcher or helper for the game library, store and downloads.","Finish downloads and cloud saves, then exit through the launcher."),
 "discord.exe"|"teams.exe"|"ms-teams.exe"|"slack.exe"|"zoom.exe"|"whatsapp.exe"=>("Messaging or calling app and its background helpers.","Finish calls and uploads first. Closing can stop notifications."),
 "spotify.exe"=>("Music player and streaming client.","Usually OK if you want to stop playback."),
 "obs64.exe"=>("OBS Studio captures video and streams or records it.","Stop recording or streaming first."),
 "runner.exe"=>("Runner scans storage and manages running apps.","Use the window close button after all tasks finish."),
 _=>return None
 })
}

pub fn advice(rows: &[App], kept: bool) -> &'static str {
    if kept {
        return "Always keep - closing disabled";
    }
    let allowed = rows.iter().filter(|a| a.allowed()).count();
    if allowed > 0 && allowed < rows.len() {
        return "Mixed permissions - check each PID";
    }
    if rows.iter().any(|a| a.status == "Protected") {
        return "Leave running - protected by Runner";
    }
    if allowed == 0 {
        return "Safety unknown - closing disabled";
    }
    "Check active work before closing"
}

// Read only the local version resource, never load the program as code.
pub fn description(path: &str) -> Option<String> {
    if !matches!(path.as_bytes(), [_, b':', b'\\', ..]) {
        return None;
    }
    let path = HSTRING::from(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if !(1..=1_048_576).contains(&size) {
            return None;
        }
        let mut data = vec![0u32; size.div_ceil(4) as usize];
        GetFileVersionInfoW(&path, 0, size, data.as_mut_ptr().cast()).ok()?;
        let query = |key: &str| {
            let mut ptr = std::ptr::null_mut();
            let mut len = 0;
            if !VerQueryValueW(
                data.as_ptr().cast(),
                &HSTRING::from(key),
                &mut ptr,
                &mut len,
            )
            .as_bool()
            {
                return None;
            }
            let offset = (ptr as usize).checked_sub(data.as_ptr() as usize)?;
            if offset % 2 != 0 || offset >= size as usize {
                return None;
            }
            Some((offset, len as usize))
        };
        let (pos, len) = query(r"\VarFileInfo\Translation")?;
        if len < 4 || pos + 4 > size as usize {
            return None;
        }
        // Translation length is in bytes, string lengths are in UTF-16 code units.
        let words = std::slice::from_raw_parts(data.as_ptr().cast::<u16>(), size as usize / 2);
        let key = format!(
            r"\StringFileInfo\{:04x}{:04x}\FileDescription",
            words[pos / 2],
            words[pos / 2 + 1]
        );
        let (pos, len) = query(&key)?;
        let text = String::from_utf16_lossy(words.get(pos / 2..pos / 2 + len.min(120))?);
        let text = text
            .trim_matches('\0')
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        (!text.is_empty()).then_some(text)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conservative() {
        let mut a = App {
            name: "Chrome.exe".into(),
            pid: 1,
            path: String::new(),
            ram: 0,
            cpu: 0.,
            start: 1,
            status: "Ask",
        };
        assert!(hint(&a.name).is_some());
        assert!(advice(std::slice::from_ref(&a), false).contains("unknown"));
        a.status = "Protected";
        assert!(advice(std::slice::from_ref(&a), false).contains("protected"));
        assert!(advice(&[a], true).contains("Always keep"));
        assert!(hint("unrecognized.exe").is_none());
        assert!(description("").is_none());
        assert!(description(&format!(
            r"{}\System32\cmd.exe",
            std::env::var("SystemRoot").unwrap()
        ))
        .is_some());
    }
}
