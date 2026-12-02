use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// Locate an executable on PATH. On Windows also tries the `PATHEXT`
/// extensions (`claude` → `claude.exe` / `claude.cmd`).
pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        let pe = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
        std::iter::once(String::new())
            .chain(pe.split(';').filter(|e| !e.is_empty()).map(|e| e.to_ascii_lowercase()))
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path).find_map(|dir| {
        exts.iter()
            .map(|e| dir.join(format!("{bin}{e}")))
            .find(|p| p.is_file())
    })
}

/// Make agent CLIs findable when the app is started from a desktop launcher or
/// file manager (e.g. a double-clicked AppImage). Such processes inherit the
/// desktop session's PATH, which usually lacks `~/.local/bin`, nvm/npm/bun
/// dirs and whatever the user's shell rc files add — so `claude`, `codex` etc.
/// looked "not installed" even though they work in a terminal.
///
/// Appends the login shell's PATH and common per-user bin dirs to `PATH`.
/// Children (the agents themselves, `node` for npm-installed CLIs) inherit it.
/// Call once at startup, before any other thread is spawned.
pub fn augment_path() {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut entries: Vec<PathBuf> = std::env::split_paths(&current).collect();
    let mut add = |d: PathBuf| {
        if d.is_absolute() && d.is_dir() && !entries.contains(&d) {
            entries.push(d);
        }
    };
    if let Some(p) = login_shell_path() {
        std::env::split_paths(&p).for_each(&mut add);
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [
            ".local/bin",
            "bin",
            ".claude/local",
            ".npm-global/bin",
            ".bun/bin",
            ".volta/bin",
            ".deno/bin",
            ".cargo/bin",
            ".local/share/pnpm",
            // Windows: npm global installs, Scoop.
            "AppData/Roaming/npm",
            "scoop/shims",
        ] {
            add(home.join(rel));
        }
        // nvm: every installed node version's bin dir, newest first.
        if let Ok(rd) = fs::read_dir(home.join(".nvm/versions/node")) {
            let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("bin")).collect();
            v.sort_by(|a, b| b.cmp(a));
            v.into_iter().for_each(&mut add);
        }
    }
    for d in ["/usr/local/bin", "/usr/bin", "/bin", "/snap/bin"] {
        add(PathBuf::from(d));
    }
    if let Ok(joined) = std::env::join_paths(&entries) {
        if joined != current {
            std::env::set_var("PATH", joined);
        }
    }
}

/// Windows: no login shell to ask; the per-user bin dirs above cover the
/// usual installers.
#[cfg(not(unix))]
fn login_shell_path() -> Option<std::ffi::OsString> {
    None
}

/// PATH as the user's interactive login shell sets it, or `None` if that
/// fails or takes more than a few seconds.
#[cfg(unix)]
fn login_shell_path() -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::OsStringExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let shell = std::env::var_os("SHELL").filter(|s| !s.is_empty())?;
    const MARK: &str = "__RF_PATH__";
    let mut child = Command::new(shell)
        .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stdout, &mut buf);
        buf
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = reader.join().ok()?;
    let mark = MARK.as_bytes();
    let pos = |hay: &[u8]| hay.windows(mark.len()).position(|w| w == mark);
    let a = pos(&out)? + mark.len();
    let b = a + pos(&out[a..])?;
    Some(std::ffi::OsString::from_vec(out[a..b].to_vec()))
}

/// Directory names never copied into a paper / data snapshot.
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "__pycache__",
    ".ipynb_checkpoints",
    "paper_rf_runs",
    ".venv",
    "venv",
];

/// LaTeX build products not worth copying.
const SKIP_EXT: &[&str] = &[
    "aux", "log", "out", "toc", "fls", "fdb_latexmk", "synctex.gz", "bbl", "blg", "nav", "snm",
];

const MAX_FILE: u64 = 100 * 1024 * 1024;
const MAX_TOTAL: u64 = 2 * 1024 * 1024 * 1024;

/// Copy a directory tree, skipping VCS folders, build products and huge files.
/// Returns the number of bytes copied.
pub fn copy_tree(src: &Path, dst: &Path) -> Result<u64> {
    let mut total = 0u64;
    copy_tree_inner(src, dst, &mut total)?;
    Ok(total)
}

fn copy_tree_inner(src: &Path, dst: &Path, total: &mut u64) -> Result<()> {
    fs::create_dir_all(dst).with_context(|| format!("create {}", dst.display()))?;
    for entry in fs::read_dir(src).with_context(|| format!("read {}", src.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        let ft = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(&name);
        if ft.is_dir() {
            if SKIP_DIRS.contains(&name_s.as_ref()) {
                continue;
            }
            copy_tree_inner(&from, &to, total)?;
        } else if ft.is_file() || ft.is_symlink() {
            if SKIP_EXT.iter().any(|e| name_s.ends_with(&format!(".{e}"))) {
                continue;
            }
            let meta = fs::metadata(&from);
            let Ok(meta) = meta else { continue };
            if !meta.is_file() || meta.len() > MAX_FILE {
                continue;
            }
            *total += meta.len();
            if *total > MAX_TOTAL {
                bail!(
                    "{} is larger than 2 GB; point the draft at a dedicated paper folder",
                    src.display()
                );
            }
            fs::copy(&from, &to)
                .with_context(|| format!("copy {} -> {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

/// Make every file under `dir` read-only (best effort).
pub fn make_read_only(dir: &Path) {
    fn walk(p: &Path) {
        if let Ok(rd) = fs::read_dir(p) {
            for e in rd.flatten() {
                let path = e.path();
                if path.is_dir() {
                    walk(&path);
                } else if let Ok(meta) = fs::metadata(&path) {
                    let mut perm = meta.permissions();
                    perm.set_readonly(true);
                    let _ = fs::set_permissions(&path, perm);
                }
            }
        }
    }
    walk(dir);
}

/// Shorten text for log lines, respecting char boundaries.
pub fn clip(s: &str, max_chars: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// First line of `s`, clipped.
pub fn first_line(s: &str, max_chars: usize) -> String {
    clip(s.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), max_chars)
}

pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    let out: String = out.chars().take(40).collect();
    if out.is_empty() {
        "paper".into()
    } else {
        out
    }
}

pub fn read_to_string_lossy(p: &Path) -> Option<String> {
    fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Extract the first JSON object from free text: a ```json fenced block, or the
/// outermost {...} span.
pub fn extract_json_object(text: &str) -> Option<serde_json::Value> {
    if let Some(start) = text.find("```json") {
        let rest = &text[start + 7..];
        if let Some(end) = rest.find("```") {
            if let Ok(v) = serde_json::from_str(rest[..end].trim()) {
                return Some(v);
            }
        }
    }
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&text[start..=end]).ok()
}

/// Undo [`make_read_only`] for everything under `dir`.
pub fn make_writable(dir: &Path) {
    fn walk(p: &Path) {
        if let Ok(rd) = fs::read_dir(p) {
            for e in rd.flatten() {
                let path = e.path();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    walk(&path);
                } else if ft.is_file() {
                    if let Ok(meta) = fs::metadata(&path) {
                        let mut perm = meta.permissions();
                        #[allow(clippy::permissions_set_readonly_false)]
                        perm.set_readonly(false);
                        let _ = fs::set_permissions(&path, perm);
                    }
                }
            }
        }
    }
    walk(dir);
}

/// `fs::remove_dir_all` that also works on Windows, where read-only files
/// (the data snapshot) cannot be deleted.
pub fn remove_dir_force(dir: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        make_writable(dir);
    }
    fs::remove_dir_all(dir)
}
