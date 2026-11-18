use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const PLIST_FILENAME: &str = "com.macmon.tray.plist";
pub const LAUNCH_AGENT_LABEL: &str = "com.macmon.tray";

/// Returns the path to the user's LaunchAgents directory (~/Library/LaunchAgents).
pub fn launch_agents_dir() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    Some(PathBuf::from(home).join("Library").join("LaunchAgents"))
}

/// Returns the expected path to the LaunchAgent plist file (~/Library/LaunchAgents/com.macmon.tray.plist).
pub fn plist_path() -> Option<PathBuf> {
    launch_agents_dir().map(|dir| dir.join(PLIST_FILENAME))
}

/// Checks whether auto-start at login is currently enabled (i.e. the plist file exists).
pub fn is_enabled() -> bool {
    plist_path().map_or(false, |p| p.exists())
}

/// Resolves a target path: if it's an existing .app bundle, points to its inner executable.
pub fn resolve_target_path(path: &Path) -> PathBuf {
    if path.extension().and_then(|s| s.to_str()) == Some("app") {
        let binary = path.join("Contents").join("MacOS").join("macmon");
        if binary.exists() {
            return binary;
        }
    }
    path.to_path_buf()
}

/// Finds the enclosing .app bundle if the given path is inside one.
pub fn find_bundle_path(exe: &Path) -> Option<PathBuf> {
    let mut current = exe;
    while let Some(parent) = current.parent() {
        if parent.extension().and_then(|s| s.to_str()) == Some("app") {
            return Some(parent.to_path_buf());
        }
        current = parent;
    }
    None
}

/// Returns the path to the current executable.
pub fn current_exe_path() -> Result<PathBuf, io::Error> {
    let exe = std::env::current_exe()?;
    let canonical = exe.canonicalize().unwrap_or(exe);
    Ok(canonical)
}

/// Returns the path to the current application (bundle or binary).
pub fn current_app_path() -> Result<PathBuf, io::Error> {
    let exe = current_exe_path()?;
    if let Some(bundle) = find_bundle_path(&exe) {
        Ok(bundle)
    } else {
        Ok(exe)
    }
}

/// Escapes XML special characters for safety.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Generates the plist XML string for the specified target binary or bundle.
pub fn generate_plist_content(target_path: &Path) -> String {
    let target = resolve_target_path(target_path);
    let target_str = xml_escape(&target.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#,
        LAUNCH_AGENT_LABEL, target_str
    )
}

/// Writes the plist content for a target path to a specific plist file destination.
pub fn write_plist_to(plist_file: &Path, target_path: &Path) -> Result<(), io::Error> {
    if let Some(parent) = plist_file.parent() {
        fs::create_dir_all(parent)?;
    }
    let content = generate_plist_content(target_path);
    fs::write(plist_file, content)?;
    Ok(())
}

/// Enables auto-start at login by writing the plist file for a specific target path.
pub fn enable_for_path(target_path: &Path) -> Result<(), io::Error> {
    let plist_file = plist_path().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Could not determine user HOME directory",
        )
    })?;
    write_plist_to(&plist_file, target_path)
}

/// Enables auto-start at login for the currently running app binary or bundle.
pub fn enable() -> Result<(), io::Error> {
    let target = current_app_path()?;
    enable_for_path(&target)
}

/// Disables auto-start at login by removing ~/Library/LaunchAgents/com.macmon.tray.plist.
pub fn disable() -> Result<(), io::Error> {
    if let Some(path) = plist_path() {
        if path.exists() {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Toggles auto-start at login state. Returns the new enabled state (true if enabled, false if disabled).
pub fn toggle() -> Result<bool, io::Error> {
    if is_enabled() {
        disable()?;
        Ok(false)
    } else {
        enable()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plist_path_format() {
        if let Some(path) = plist_path() {
            assert!(path.ends_with("Library/LaunchAgents/com.macmon.tray.plist"));
        }
    }

    #[test]
    fn test_generate_plist_content() {
        let path = Path::new("/Applications/MacMon.app");
        let plist = generate_plist_content(path);
        assert!(plist.contains("<key>Label</key>"));
        assert!(plist.contains("<string>com.macmon.tray</string>"));
        assert!(plist.contains("<key>ProgramArguments</key>"));
        assert!(plist.contains("<string>/Applications/MacMon.app</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<true/>"));
    }

    #[test]
    fn test_generate_plist_escaping() {
        let path = Path::new("/Applications/Test & App <1>/macmon");
        let plist = generate_plist_content(path);
        assert!(plist.contains("/Applications/Test &amp; App &lt;1&gt;/macmon"));
    }

    #[test]
    fn test_find_bundle_path() {
        let nested = Path::new("/Applications/MacMon.app/Contents/MacOS/macmon");
        let bundle = find_bundle_path(nested);
        assert_eq!(bundle, Some(PathBuf::from("/Applications/MacMon.app")));

        let standalone = Path::new("/usr/local/bin/macmon");
        assert_eq!(find_bundle_path(standalone), None);
    }

    #[test]
    fn test_write_plist_to() {
        let temp_dir = std::env::temp_dir().join(format!("macmon_test_{}", std::process::id()));
        let plist_dest = temp_dir.join("com.macmon.tray.plist");
        let target = Path::new("/usr/local/bin/macmon");

        let res = write_plist_to(&plist_dest, target);
        assert!(res.is_ok());
        assert!(plist_dest.exists());

        let read_back = fs::read_to_string(&plist_dest).unwrap();
        assert!(read_back.contains("<string>/usr/local/bin/macmon</string>"));

        let _ = fs::remove_file(&plist_dest);
        let _ = fs::remove_dir(&temp_dir);
    }
}
