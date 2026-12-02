//! On-disk session layout and persisted state.
//!
//! ```text
//! <root>/<timestamp>-<slug>/
//!   session.json            config + state (this module)
//!   events.jsonl            every engine event, for replay in the UI
//!   data/                   read-only copy of the data
//!   versions/v0/            the manuscript project as submitted
//!   versions/vN/            after the author's round-N revision
//!   rounds/rN/              review.{md,json}, response.{md,json}, changes.diff, diff.tex, logs,
//!             reviewer/     reviewer's workspace
//!             author/       author's workspace
//!   editor/                 editor's workspace
//!   decision.md             editor's final summary
//! ```

use crate::agent::Role;
use crate::config::SessionConfig;
use crate::review::{AuthorResponse, Review};
use crate::util;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", tag = "state", content = "detail")]
pub enum SessionStatus {
    #[default]
    Created,
    Running,
    /// Waiting for the user before the given round.
    Paused(u32),
    Finished(String),
    Failed(String),
    Cancelled,
}

impl SessionStatus {
    pub fn label_zh(&self) -> String {
        match self {
            SessionStatus::Created => "未开始".into(),
            SessionStatus::Running => "进行中".into(),
            SessionStatus::Paused(r) => format!("等待确认（第 {r} 轮前）"),
            SessionStatus::Finished(_) => "已完成".into(),
            SessionStatus::Failed(_) => "出错".into(),
            SessionStatus::Cancelled => "已停止".into(),
        }
    }
    pub fn is_active(&self) -> bool {
        matches!(self, SessionStatus::Running | SessionStatus::Paused(_))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RoundRecord {
    pub round: u32,
    pub review: Option<Review>,
    pub response: Option<AuthorResponse>,
    /// `git diff --stat` of this round's revision.
    pub diff_stat: String,
    pub reviewer_cost: Option<f64>,
    pub author_cost: Option<f64>,
    /// True when this round is the final review-only check.
    #[serde(default)]
    pub final_check: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub config: SessionConfig,
    /// Main manuscript path relative to the paper project root.
    pub main_file: String,
    pub has_data: bool,
    pub created: DateTime<Local>,
    pub status: SessionStatus,
    pub rounds: Vec<RoundRecord>,
    /// Latest manuscript version number (versions/vN).
    pub latest_version: u32,
    #[serde(default)]
    pub decision: Option<String>,
}

impl SessionMeta {
    pub fn total_cost(&self) -> f64 {
        self.rounds
            .iter()
            .map(|r| r.reviewer_cost.unwrap_or(0.0) + r.author_cost.unwrap_or(0.0))
            .sum()
    }

    pub fn round(&self, n: u32) -> Option<&RoundRecord> {
        self.rounds.iter().find(|r| r.round == n)
    }

    pub fn round_mut(&mut self, n: u32) -> &mut RoundRecord {
        if let Some(i) = self.rounds.iter().position(|r| r.round == n) {
            return &mut self.rounds[i];
        }
        self.rounds.push(RoundRecord {
            round: n,
            ..Default::default()
        });
        self.rounds.sort_by_key(|r| r.round);
        let i = self.rounds.iter().position(|r| r.round == n).unwrap();
        &mut self.rounds[i]
    }

    pub fn last_review(&self) -> Option<&Review> {
        self.rounds.iter().rev().find_map(|r| r.review.as_ref())
    }
}

/// Handle to a session directory.
#[derive(Debug, Clone)]
pub struct Session {
    pub dir: PathBuf,
}

impl Session {
    pub fn open(dir: impl Into<PathBuf>) -> Result<(Self, SessionMeta)> {
        let s = Session { dir: dir.into() };
        let meta = s.load()?;
        Ok((s, meta))
    }

    /// Create a new session: snapshot the manuscript project and the data.
    pub fn create(cfg: SessionConfig, root: &Path) -> Result<(Self, SessionMeta)> {
        let draft = cfg
            .draft
            .canonicalize()
            .with_context(|| format!("manuscript not found: {}", cfg.draft.display()))?;
        if !draft.is_file() {
            bail!("{} is not a file", draft.display());
        }
        let paper_root = draft.parent().unwrap().to_path_buf();
        let main_file = draft.file_name().unwrap().to_string_lossy().into_owned();

        let created = Local::now();
        let id = format!("{}-{}", created.format("%Y%m%d-%H%M%S"), util::slug(&cfg.title));
        let dir = root.join(&id);
        fs::create_dir_all(&dir)?;
        let s = Session { dir };

        // Manuscript project: copy the folder unless it looks like a general-purpose
        // folder (Downloads, home, ...), in which case copy only the file.
        let v0 = s.version_dir(0);
        if looks_like_project(&paper_root) {
            util::copy_tree(&paper_root, &v0)?;
        } else {
            fs::create_dir_all(&v0)?;
        }
        if !v0.join(&main_file).exists() {
            fs::copy(&draft, v0.join(&main_file))?;
        }

        // Data snapshot (read-only).
        let mut has_data = false;
        if let Some(data) = cfg.data.as_ref().filter(|d| !d.as_os_str().is_empty()) {
            let data = data
                .canonicalize()
                .with_context(|| format!("data not found: {}", data.display()))?;
            let dst = s.dir.join("data");
            if data.is_dir() {
                util::copy_tree(&data, &dst)?;
            } else {
                fs::create_dir_all(&dst)?;
                fs::copy(&data, dst.join(data.file_name().unwrap()))?;
            }
            util::make_read_only(&dst);
            has_data = true;
        }

        let meta = SessionMeta {
            id,
            config: cfg,
            main_file,
            has_data,
            created,
            status: SessionStatus::Created,
            rounds: vec![],
            latest_version: 0,
            decision: None,
        };
        s.save(&meta)?;
        Ok((s, meta))
    }

    pub fn load(&self) -> Result<SessionMeta> {
        let p = self.dir.join("session.json");
        let text = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn save(&self, meta: &SessionMeta) -> Result<()> {
        let tmp = self.dir.join("session.json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(meta)?)?;
        fs::rename(tmp, self.dir.join("session.json"))?;
        Ok(())
    }

    pub fn version_dir(&self, v: u32) -> PathBuf {
        self.dir.join("versions").join(format!("v{v}"))
    }
    pub fn round_dir(&self, r: u32) -> PathBuf {
        self.dir.join("rounds").join(format!("r{r}"))
    }
    pub fn workdir(&self, r: u32, role: Role) -> PathBuf {
        match role {
            Role::Editor => self.dir.join("editor"),
            Role::Reviewer => self.round_dir(r).join("reviewer"),
            Role::Author => self.round_dir(r).join("author"),
        }
    }
    pub fn data_dir(&self) -> PathBuf {
        self.dir.join("data")
    }
    pub fn events_path(&self) -> PathBuf {
        self.dir.join("events.jsonl")
    }
}

/// Heuristic: is this folder a paper project (safe to copy whole)?
fn looks_like_project(dir: &Path) -> bool {
    if Some(dir) == dirs::home_dir().as_deref() {
        return false;
    }
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if ["downloads", "下载", "desktop", "桌面", "documents", "文档", "tmp"].contains(&name.as_str()) {
        return false;
    }
    // Bail out on folders with very many files.
    let mut count = 0usize;
    fn walk(d: &Path, count: &mut usize, depth: usize) {
        if *count > 3000 || depth > 4 {
            return;
        }
        if let Ok(rd) = fs::read_dir(d) {
            for e in rd.flatten() {
                *count += 1;
                if e.path().is_dir() {
                    walk(&e.path(), count, depth + 1);
                }
            }
        }
    }
    walk(dir, &mut count, 0);
    count <= 3000
}

/// List sessions under `root`, newest first.
pub fn list_sessions(root: &Path) -> Vec<(PathBuf, SessionMeta)> {
    let mut out = vec![];
    if let Ok(rd) = fs::read_dir(root) {
        for e in rd.flatten() {
            let p = e.path();
            if let Ok((_, meta)) = Session::open(&p) {
                out.push((p, meta));
            }
        }
    }
    out.sort_by(|a, b| b.1.created.cmp(&a.1.created));
    out
}

/// Result of copying the sessions of one database into another.
#[derive(Debug, Clone, Default)]
pub struct Migration {
    /// Session folder names copied from the old database.
    pub copied: Vec<String>,
    /// Sessions whose name was taken in the new database: (old name, new name).
    pub renamed: Vec<(String, String)>,
}

/// Copy every session folder (one with a `session.json`) from `old` into
/// `new`. Nothing in `old` is changed; a name already used in `new` gets a
/// numbered suffix. Fails without copying when `new` is inside `old`.
pub fn migrate_database(old: &Path, new: &Path) -> Result<Migration> {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    fs::create_dir_all(new).with_context(|| format!("create {}", new.display()))?;
    let (old_c, new_c) = (canon(old), canon(new));
    if old_c == new_c {
        return Ok(Migration::default());
    }
    if new_c.starts_with(&old_c) {
        bail!("{}", crate::text::msg("新位置不能在旧数据库目录里面", &[]));
    }
    let mut m = Migration::default();
    if !old.is_dir() {
        return Ok(m);
    }
    let mut names: Vec<String> = fs::read_dir(old)?
        .flatten()
        .filter(|e| e.path().join("session.json").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for name in names {
        let mut target = name.clone();
        let mut n = 2;
        while new.join(&target).exists() {
            target = format!("{name}-{n}");
            n += 1;
        }
        copy_dir_all(&old.join(&name), &new.join(&target))
            .with_context(|| format!("copy {name}"))?;
        if target != name {
            m.renamed.push((name.clone(), target));
        }
        m.copied.push(name);
    }
    Ok(m)
}

/// Delete the migrated session folders from the old database, and the folder
/// itself when nothing else is left in it. Returns whether the folder is gone.
pub fn remove_migrated(old: &Path, names: &[String]) -> Result<bool> {
    for name in names {
        let p = old.join(name);
        if p.join("session.json").is_file() {
            util::remove_dir_force(&p).with_context(|| format!("remove {}", p.display()))?;
        }
    }
    let empty = fs::read_dir(old).map(|mut d| d.next().is_none()).unwrap_or(false);
    if empty {
        fs::remove_dir(old)?;
    }
    Ok(empty || !old.exists())
}

/// Recursive copy keeping file permissions and symlinks.
fn copy_dir_all(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            crate::platform::copy_symlink(&src, &dst)?;
        } else if ty.is_dir() {
            copy_dir_all(&src, &dst)?;
        } else {
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod migrate_tests {
    use super::*;

    #[test]
    fn copies_sessions_and_removes_old() {
        let base = std::env::temp_dir().join(format!("rf-migrate-{}", std::process::id()));
        let (old, new) = (base.join("old"), base.join("new"));
        for name in ["a", "b"] {
            fs::create_dir_all(old.join(name).join("data")).unwrap();
            fs::write(old.join(name).join("session.json"), "{}").unwrap();
            let f = old.join(name).join("data/x.csv");
            fs::write(&f, "1").unwrap();
            crate::util::make_read_only(&old.join(name).join("data"));
        }
        fs::create_dir_all(old.join("not-a-session")).unwrap();
        fs::create_dir_all(new.join("b")).unwrap(); // name clash
        let m = migrate_database(&old, &new).unwrap();
        assert_eq!(m.copied, ["a", "b"]);
        assert_eq!(m.renamed, [("b".to_string(), "b-2".to_string())]);
        assert!(new.join("a/data/x.csv").is_file() && new.join("b-2/session.json").is_file());
        assert!(migrate_database(&old, &old.join("inner")).is_err());
        // "not-a-session" stays, so the old folder is kept.
        assert!(!remove_migrated(&old, &m.copied).unwrap());
        assert!(!old.join("a").exists() && old.join("not-a-session").exists());
        util::remove_dir_force(&base).unwrap();
    }
}
