//! Keeps a freedesktop menu entry pointing at the newest MeowProvider build.
//!
//! Every launch (and `--register-desktop`) writes `~/.local/share/applications/meow-provider.desktop`
//! with `Exec` set to the running AppImage (or release binary). An entry already pointing at a
//! *newer* build is left alone, and a hand-written entry without our marker is never touched.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

const FILE_NAME: &str = "meow-provider.desktop";
const MARKER: &str = "X-MeowProvider-Managed=true";
const ICON_PNG: &[u8] = include_bytes!("../packaging/meow-provider.png");
const ICON_SVG: &[u8] = include_bytes!("../packaging/meow-provider.svg");

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Installed(PathBuf),
    Unchanged,
    /// The entry points at a build newer than this one.
    KeptNewer(PathBuf),
    /// The entry exists but was not written by us.
    Foreign,
    /// Debug builds are never registered.
    Skipped,
}

/// The file a launcher should execute to start this build.
pub fn launch_target() -> Option<PathBuf> {
    // Set by the AppImage runtime to the .AppImage itself (not the temporary mount).
    if let Some(p) = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if cfg!(debug_assertions) {
        return None;
    }
    std::env::current_exe().ok()
}

/// Desktop Entry spec quoting for one Exec argument.
fn exec_arg(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.chars().any(|c| c.is_whitespace() || "\"'\\`$<>~|&;*?#()".contains(c)) {
        let mut out = String::from("\"");
        for c in s.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        // Backslashes are escaped once more at the key-value level.
        out.replace('\\', "\\\\")
    } else {
        s.into_owned()
    }
}

fn parse_exec(text: &str) -> Option<PathBuf> {
    let value = text.lines().find_map(|l| l.strip_prefix("Exec="))?.trim();
    let value = value.replace("\\\\", "\\");
    let path = if let Some(rest) = value.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => out.extend(chars.next()),
                '"' => break,
                c => out.push(c),
            }
        }
        out
    } else {
        value.split_whitespace().next()?.to_string()
    };
    Some(PathBuf::from(path))
}

pub fn render_entry(target: &Path) -> String {
    let exec = exec_arg(target);
    // TryExec is a plain string (no Exec quoting) so the entry hides itself if the build is deleted.
    let try_exec = target.to_string_lossy().replace('\\', "\\\\");
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=MeowProvider\n\
         GenericName=Inference Engine Manager\n\
         Comment=Launch local inference engines behind one API key, one port and one request log\n\
         TryExec={try_exec}\n\
         Exec={exec}\n\
         Icon=meow-provider\n\
         Terminal=false\n\
         Categories=Development;\n\
         Keywords=llm;llama.cpp;strata;vllm;ollama;gateway;proxy;\n\
         StartupWMClass=meow-provider\n\
         {MARKER}\n"
    )
}

fn modified(p: &Path) -> Option<SystemTime> {
    fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// `current` is another build that still exists and is newer than `target`.
pub fn is_newer_build(current: &Path, target: &Path) -> bool {
    current != target
        && current.is_file()
        && matches!((modified(current), modified(target)), (Some(theirs), Some(ours)) if theirs > ours)
}

pub fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(true)
}

/// Writes the entry under `data_dir/applications` and icons under `data_dir/icons`.
pub fn register(data_dir: &Path, target: &Path) -> io::Result<Outcome> {
    let entry_path = data_dir.join("applications").join(FILE_NAME);
    if let Ok(existing) = fs::read_to_string(&entry_path) {
        if !existing.contains(MARKER) {
            return Ok(Outcome::Foreign);
        }
        if let Some(current) = parse_exec(&existing).filter(|p| is_newer_build(p, target)) {
            return Ok(Outcome::KeptNewer(current));
        }
    }
    let icons = data_dir.join("icons/hicolor");
    write_if_changed(&icons.join("256x256/apps/meow-provider.png"), ICON_PNG)?;
    write_if_changed(&icons.join("scalable/apps/meow-provider.svg"), ICON_SVG)?;
    if write_if_changed(&entry_path, render_entry(target).as_bytes())? {
        Ok(Outcome::Installed(entry_path))
    } else {
        Ok(Outcome::Unchanged)
    }
}

/// Registers the running build; safe to call on every start.
pub fn register_current() -> Outcome {
    let Some(target) = launch_target() else {
        return Outcome::Skipped;
    };
    let Some(data_dir) = dirs::data_dir() else {
        return Outcome::Skipped;
    };
    match register(&data_dir, &target) {
        Ok(outcome) => {
            if matches!(outcome, Outcome::Installed(_)) {
                // Refresh the menu cache where the tool exists; desktops also watch the folder.
                let _ = std::process::Command::new("update-desktop-database")
                    .arg(data_dir.join("applications"))
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            outcome
        }
        Err(err) => {
            eprintln!("meow-provider: desktop entry not updated: {err}");
            Outcome::Skipped
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("meow-desktop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path, age_secs: u64) {
        fs::write(path, b"bin").unwrap();
        let t = SystemTime::now() - Duration::from_secs(age_secs);
        fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn installs_then_is_idempotent() {
        let dir = scratch("install");
        let bin = dir.join("MeowProvider.AppImage");
        touch(&bin, 0);
        let data = dir.join("data");
        let out = register(&data, &bin).unwrap();
        assert_eq!(out, Outcome::Installed(data.join("applications").join(FILE_NAME)));
        let text = fs::read_to_string(data.join("applications").join(FILE_NAME)).unwrap();
        assert!(text.contains(&format!("Exec={}", bin.display())));
        assert!(data.join("icons/hicolor/256x256/apps/meow-provider.png").is_file());
        assert_eq!(register(&data, &bin).unwrap(), Outcome::Unchanged);
    }

    #[test]
    fn newest_build_wins() {
        let dir = scratch("newest");
        let (old, new) = (dir.join("old.AppImage"), dir.join("new.AppImage"));
        touch(&old, 3600);
        touch(&new, 0);
        let data = dir.join("data");
        register(&data, &new).unwrap();
        assert_eq!(register(&data, &old).unwrap(), Outcome::KeptNewer(new.clone()));
        // A missing target no longer blocks an older build.
        fs::remove_file(&new).unwrap();
        assert!(matches!(register(&data, &old).unwrap(), Outcome::Installed(_)));
    }

    #[test]
    fn leaves_foreign_entries_alone() {
        let dir = scratch("foreign");
        let data = dir.join("data");
        fs::create_dir_all(data.join("applications")).unwrap();
        fs::write(data.join("applications").join(FILE_NAME), "[Desktop Entry]\nExec=custom\n").unwrap();
        let bin = dir.join("bin");
        touch(&bin, 0);
        assert_eq!(register(&data, &bin).unwrap(), Outcome::Foreign);
    }

    #[test]
    fn quotes_paths_with_spaces() {
        let p = Path::new("/home/me/My Apps/Meow \"Provider\".AppImage");
        let entry = render_entry(p);
        let exec_line = entry.lines().find(|l| l.starts_with("Exec=")).unwrap();
        assert_eq!(exec_line, r#"Exec="/home/me/My Apps/Meow \\"Provider\\".AppImage""#);
        assert_eq!(parse_exec(&entry).unwrap(), p);
    }
}
