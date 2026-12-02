//! The few things that differ between Unix and Windows: process groups,
//! linking the data folder, opening files, finding Python.

use anyhow::Result;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Start `cmd` in its own process group (Unix) / without a console window
/// (Windows), so cancelling can stop everything the agent started.
pub fn detach_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

/// Stop a process started with [`detach_group`] and everything it started.
pub fn kill_tree(pid: u32) {
    use std::process::Stdio;
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-TERM", &format!("-{pid}")]).status();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Make `dir` visible at `link`: a symlink on Unix; on Windows (where
/// symlinks need extra rights) a copy.
pub fn link_dir(dir: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir, link)?;
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(dir, link).is_err() {
            crate::util::copy_tree(dir, link)?;
            crate::util::make_read_only(link);
        }
    }
    Ok(())
}

/// Recreate the symlink `src` at `dst` (Unix); on Windows copy what it
/// points to.
pub fn copy_symlink(src: &Path, dst: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(std::fs::read_link(src)?, dst)?;
    }
    #[cfg(windows)]
    {
        if src.is_dir() {
            crate::util::copy_tree(src, dst)?;
        } else if src.is_file() {
            std::fs::copy(src, dst)?;
        }
    }
    Ok(())
}

/// Open a file or folder with the desktop's default application.
pub fn open_path(p: &Path) {
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(windows)]
    let mut cmd = Command::new("explorer");
    let _ = cmd.arg(p).spawn();
}

/// The Python interpreter: `python3` on Unix; on Windows `python` (the
/// `python3` there is often the Microsoft Store placeholder) or `py`.
pub fn python() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["python", "py", "python3"] } else { &["python3", "python"] };
    names.iter().find_map(|n| crate::util::which(n))
}

/// Whether the bubblewrap sandbox exists here (Linux only).
pub fn bwrap() -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        crate::util::which("bwrap")
    } else {
        None
    }
}
