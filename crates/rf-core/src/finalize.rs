//! After the debate: compare the original manuscript with the final version,
//! and copy the final version back into the user's paper folder.

use crate::session::{Session, SessionMeta};
use crate::text::msg;
use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Build products and editor clutter never written back to the paper folder.
const SKIP_EXT: &[&str] = &[
    "aux", "log", "out", "toc", "fls", "fdb_latexmk", "synctex.gz", "bbl", "blg", "nav", "snm",
    "xdv", "run.xml", "bcf",
];

/// The user's paper folder (where the manuscript was picked from).
pub fn original_root(meta: &SessionMeta) -> Option<PathBuf> {
    let draft = meta.config.draft.canonicalize().unwrap_or_else(|_| meta.config.draft.clone());
    draft.parent().map(Path::to_path_buf)
}

/// Whether the final comparison is a PDF (LaTeX) or an HTML page.
pub fn is_latex(meta: &SessionMeta) -> bool {
    meta.main_file.ends_with(".tex")
}

// ───────────────────────────── comparison ─────────────────────────────

/// Create the comparison between v0 and the latest version and return the file
/// to open: `compare/<main>-diff.pdf` for LaTeX (latexdiff + latexmk), or
/// `compare/diff.html` for Markdown / text (word-level, rendered).
pub fn build_comparison(dir: &Path, meta: &SessionMeta) -> Result<PathBuf> {
    let s = Session { dir: dir.to_path_buf() };
    let last = meta.latest_version;
    if last == 0 {
        bail!("{}", msg("作者还没有提交修订", &[]));
    }
    let (v0, vn) = (s.version_dir(0), s.version_dir(last));
    let out = dir.join("compare");
    if is_latex(meta) {
        latex_comparison(&v0, &vn, &meta.main_file, &out)
    } else {
        let old = fs::read_to_string(v0.join(&meta.main_file))?;
        let new = fs::read_to_string(vn.join(&meta.main_file))?;
        fs::create_dir_all(&out)?;
        let markdown = !meta.main_file.ends_with(".txt");
        let base = file_url(&vn);
        let html = diff_html(&old, &new, markdown, &meta.config.title, last, Some(&base));
        let path = out.join("diff.html");
        fs::write(&path, html)?;
        Ok(path)
    }
}

fn latex_comparison(v0: &Path, vn: &Path, main: &str, out: &Path) -> Result<PathBuf> {
    for tool in ["latexdiff", "latexmk"] {
        if crate::util::which(tool).is_none() {
            bail!("{}", msg("需要安装 {} 才能生成 LaTeX 对比 PDF", &[&tool]));
        }
    }
    // Compile inside a copy of the final project so figures and .bib resolve.
    if out.exists() {
        crate::util::remove_dir_force(out)?;
    }
    crate::util::copy_tree(vn, out)?;
    let stem = main.trim_end_matches(".tex");
    let diff_tex = format!("{stem}-diff.tex");
    // UNDERLINE (wavy underline / strike-out) needs ulem.sty; minimal TeX
    // installs lack it, so fall back to colour-and-font markup.
    let has_ulem = Command::new("kpsewhich")
        .arg("ulem.sty")
        .output()
        .map(|o| o.status.success() && !o.stdout.is_empty())
        .unwrap_or(false);
    let markup = if has_ulem { "--type=UNDERLINE" } else { "--type=CFONT" };
    let o = Command::new("latexdiff")
        .args(["--flatten", markup])
        .arg(v0.join(main))
        .arg(vn.join(main))
        .current_dir(vn)
        .stdin(Stdio::null())
        .output()
        .context("latexdiff")?;
    if !o.status.success() || o.stdout.is_empty() {
        bail!("latexdiff: {}", crate::util::clip(&String::from_utf8_lossy(&o.stderr), 600));
    }
    fs::write(out.join(&diff_tex), &o.stdout)?;

    let src = String::from_utf8_lossy(&o.stdout);
    let engine = if ["fontspec", "xeCJK", "ctex", "unicode-math"].iter().any(|p| src.contains(p)) {
        "-xelatex"
    } else {
        "-pdf"
    };
    let mut child = Command::new("latexmk")
        .args([engine, "-interaction=nonstopmode", "-halt-on-error", "-f", &diff_tex])
        .current_dir(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("latexmk")?;
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() > Duration::from_secs(300) {
            let _ = child.kill();
            bail!("{}", msg("LaTeX 编译超时", &[]));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let pdf = out.join(format!("{stem}-diff.pdf"));
    if !pdf.is_file() {
        let log = fs::read_to_string(out.join(format!("{stem}-diff.log"))).unwrap_or_default();
        let errors: Vec<&str> = log.lines().filter(|l| l.starts_with('!')).take(5).collect();
        bail!(
            "{}",
            msg("对比 PDF 编译失败：{}（日志见 {}）", &[&errors.join(" / "), &out.join(format!("{stem}-diff.log")).display()])
        );
    }
    Ok(pdf)
}

/// Word-level diff of two documents as a standalone HTML page. Markdown is
/// rendered, with deletions struck through and insertions highlighted.
/// `base` is the folder relative links and images resolve against (the
/// final version), given as a `file://` URL.
pub fn diff_html(old: &str, new: &str, markdown: bool, title: &str, version: u32, base: Option<&str>) -> String {
    let marked = mark_changes(old, new, markdown);
    let body = if markdown {
        let mut html = String::new();
        let opts = pulldown_cmark::Options::ENABLE_TABLES
            | pulldown_cmark::Options::ENABLE_FOOTNOTES
            | pulldown_cmark::Options::ENABLE_STRIKETHROUGH
            | pulldown_cmark::Options::ENABLE_MATH;
        pulldown_cmark::html::push_html(&mut html, pulldown_cmark::Parser::new_ext(&marked, opts));
        math_for_mathjax(&html)
    } else {
        format!("<div class=\"plain\">{marked}</div>")
    };
    let base_tag = base.map(|b| format!("<base href=\"{b}\">")).unwrap_or_default();
    format!(
        r#"<!doctype html>
<html><head><meta charset="utf-8">{base_tag}<title>{title} · v0 → v{version}</title>
<script>window.MathJax={{tex:{{inlineMath:[['\\(','\\)']],displayMath:[['\\[','\\]']]}}}};</script>
<script async src="https://cdn.jsdelivr.net/npm/mathjax@3/es5/tex-chtml.js"></script>
<style>
body{{max-width:900px;margin:2rem auto;padding:0 1.5rem;font:16px/1.65 system-ui,sans-serif;color:#222}}
header{{border-bottom:1px solid #ddd;margin-bottom:1.5rem;padding-bottom:.6rem;color:#666;font-size:14px}}
del{{background:#fde8e8;color:#b42318;text-decoration:line-through}}
ins{{background:#e3f6e8;color:#1a7f37;text-decoration:none;border-bottom:1px solid #1a7f37}}
.plain{{white-space:pre-wrap}}
table{{border-collapse:collapse;margin:1rem 0}} td,th{{border:1px solid #ccc;padding:.3rem .6rem}} th{{background:#f6f6f6}}
code,pre{{background:#f5f5f5}} pre{{padding:.6rem;overflow-x:auto}} img{{max-width:100%}}
.math-display{{display:block;overflow-x:auto}}
</style></head><body>
<header><b>{title}</b> — v0 → v{version} &nbsp; <del>deleted</del> <ins>inserted</ins></header>
{body}
</body></html>"#,
        title = html_escape(title),
    )
}

/// `file://` URL of a directory, with a trailing slash (for `<base href>`).
pub fn file_url(dir: &Path) -> String {
    // Windows: C:\\a\\b → /C:/a/b
    let mut path = dir.to_string_lossy().replace('\\', "/");
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    let mut url = String::from("file://");
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => url.push(b as char),
            _ => url.push_str(&format!("%{b:02X}")),
        }
    }
    if !url.ends_with('/') {
        url.push('/');
    }
    url
}

/// pulldown-cmark renders `$…$` / `$$…$$` as `<span class="math …">` with the
/// TeX inside; give MathJax its delimiters, and drop change marks that ended
/// up inside a formula (deleted parts removed, inserted parts kept), so each
/// formula shows the final version.
fn math_for_mathjax(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(i) = rest.find("<span class=\"math math-") {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let Some(open_end) = after.find('>') else { break };
        let Some(close) = after[open_end..].find("</span>") else { break };
        let display = after[..open_end].contains("math-display");
        let tex = clean_math(&after[open_end + 1..open_end + close]);
        let (l, r) = if display { ("\\[", "\\]") } else { ("\\(", "\\)") };
        out.push_str(&after[..=open_end]);
        out.push_str(&format!("{l}{tex}{r}</span>"));
        rest = &after[open_end + close + "</span>".len()..];
    }
    out.push_str(rest);
    out
}

/// Remove `<del>…</del>` and the `<ins>` wrappers (escaped, as they appear in
/// math) from TeX source.
fn clean_math(tex: &str) -> String {
    let mut s = tex.to_string();
    while let Some(a) = s.find("&lt;del&gt;") {
        match s[a..].find("&lt;/del&gt;") {
            Some(b) => s.replace_range(a..a + b + "&lt;/del&gt;".len(), ""),
            None => s.replace_range(a..a + "&lt;del&gt;".len(), ""),
        }
    }
    s.replace("&lt;ins&gt;", "").replace("&lt;/ins&gt;", "")
}

/// The new text with `<del>`/`<ins>` around changed words. Unchanged lines are
/// kept verbatim; whole changed lines keep their Markdown block markers
/// (headings, list items, quotes, table pipes) outside the tags.
fn mark_changes(old: &str, new: &str, markdown: bool) -> String {
    use similar::{DiffTag, TextDiff};
    let esc = |s: &str| if markdown { s.to_string() } else { html_escape(s) };
    let lines = TextDiff::from_lines(old, new);
    let mut out = String::new();
    for op in lines.ops() {
        let old_lines = &lines.old_slices()[op.old_range()];
        let new_lines = &lines.new_slices()[op.new_range()];
        let has_table = markdown && old_lines.iter().chain(new_lines.iter()).any(|l| is_table_row(l));
        match op.tag() {
            DiffTag::Equal => out.push_str(&esc(&new_lines.concat())),
            // Whole lines, or anything touching a table: line by line.
            DiffTag::Delete | DiffTag::Insert | DiffTag::Replace
                if op.tag() != DiffTag::Replace || has_table =>
            {
                for l in old_lines {
                    out.push_str(&mark_line("del", l, markdown));
                }
                for l in new_lines {
                    out.push_str(&mark_line("ins", l, markdown));
                }
            }
            _ => {
                let (old_part, new_part) = (old_lines.concat(), new_lines.concat());
                let (old_tok, new_tok) = (tokens(&old_part, markdown), tokens(&new_part, markdown));
                let words = TextDiff::from_slices(&old_tok, &new_tok);
                for wop in words.ops() {
                    let old_text: String = words.old_slices()[wop.old_range()].concat();
                    let new_text: String = words.new_slices()[wop.new_range()].concat();
                    match wop.tag() {
                        DiffTag::Equal => out.push_str(&esc(&new_text)),
                        DiffTag::Delete => wrap(&mut out, "del", &html_escape(&old_text), false, markdown),
                        DiffTag::Insert => wrap(&mut out, "ins", &esc(&new_text), true, markdown),
                        DiffTag::Replace => {
                            wrap(&mut out, "del", &html_escape(&old_text), false, markdown);
                            wrap(&mut out, "ins", &esc(&new_text), true, markdown);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Words and whitespace runs; in Markdown a `$…$` / `$$…$$` formula is one
/// token, so a change never splits it.
fn tokens(text: &str, markdown: bool) -> Vec<&str> {
    let mut out = vec![];
    let b = text.as_bytes();
    let (mut i, mut start) = (0, 0);
    while i < b.len() {
        if markdown && b[i] == b'$' {
            let delim = if text[i..].starts_with("$$") { "$$" } else { "$" };
            if let Some(end) = text[i + delim.len()..].find(delim) {
                if start < i {
                    out.push(&text[start..i]);
                }
                let stop = i + delim.len() + end + delim.len();
                out.push(&text[i..stop]);
                i = stop;
                start = i;
                continue;
            }
        }
        // Split at whitespace / non-whitespace boundaries.
        let ws = (b[i] as char).is_ascii_whitespace();
        if i > start && ws != (b[i - 1] as char).is_ascii_whitespace() && b[i - 1] != b'$' {
            out.push(&text[start..i]);
            start = i;
        }
        i += 1;
    }
    if start < b.len() {
        out.push(&text[start..]);
    }
    out
}

fn is_table_row(line: &str) -> bool {
    line.trim_start().starts_with('|')
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// Length of a Markdown block marker at the start of `line`: indentation,
/// `#…# `, `> `, `- `/`* `/`+ `, `1. `/`1) `.
fn block_prefix_len(line: &str) -> usize {
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    let hashes = rest.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && rest[hashes..].starts_with(' ') {
        return indent + hashes + 1;
    }
    for m in ["> ", "- ", "* ", "+ "] {
        if rest.starts_with(m) {
            return indent + m.len();
        }
    }
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") ")) {
        return indent + digits + 2;
    }
    indent
}

/// One whole added / deleted line, marked without breaking its block.
fn mark_line(tag: &str, line: &str, markdown: bool) -> String {
    let (body, nl) = match line.strip_suffix('\n') {
        Some(b) => (b, "\n"),
        None => (line, ""),
    };
    let text = |s: &str| if tag == "del" || !markdown { html_escape(s) } else { s.to_string() };
    if body.trim().is_empty() {
        return line.to_string();
    }
    if markdown && is_table_separator(body) {
        // Keep the separator of a new table; drop a deleted one.
        return if tag == "ins" { line.to_string() } else { String::new() };
    }
    if markdown && is_table_row(body) {
        let cells: Vec<String> = body
            .split('|')
            .map(|c| {
                let t = c.trim();
                if t.is_empty() { c.to_string() } else { format!(" <{tag}>{}</{tag}> ", text(t)) }
            })
            .collect();
        return format!("{}{nl}", cells.join("|"));
    }
    let p = if markdown { block_prefix_len(body) } else { 0 };
    format!("{}<{tag}>{}</{tag}>{nl}", &body[..p], text(body[p..].trim_end()))
}

/// Wrap a changed run in `<tag>`, one wrapper per line so Markdown block
/// structure (paragraphs, list items) is kept. Whitespace and block markers at
/// a line start stay outside the tags; line breaks of deleted text are dropped.
fn wrap(out: &mut String, tag: &str, text: &str, keep_breaks: bool, markdown: bool) {
    let lines: Vec<&str> = text.split('\n').collect();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 && keep_breaks {
            out.push('\n');
        } else if i > 0 {
            out.push(' ');
        }
        if line.trim().is_empty() {
            continue;
        }
        let at_line_start = out.is_empty() || out.ends_with('\n');
        let p = if markdown && at_line_start { block_prefix_len(line) } else { 0 };
        let (prefix, rest) = line.split_at(p);
        let core = rest.trim();
        let lead = &rest[..rest.len() - rest.trim_start().len()];
        let trail = &rest[rest.trim_end().len()..];
        out.push_str(prefix);
        out.push_str(lead);
        if !core.is_empty() {
            out.push_str(&format!("<{tag}>{core}</{tag}>"));
        }
        out.push_str(trail);
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

// ───────────────────────────── apply to original ─────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum ChangeKind {
    /// Exists in the original and was changed.
    Modified,
    /// New file written by the author (figure, script, …).
    Added,
}

#[derive(Debug, Clone)]
pub struct FileChange {
    /// Path relative to the paper folder.
    pub rel: PathBuf,
    pub kind: ChangeKind,
    /// The file in the paper folder differs from the snapshot taken when the
    /// debate started (edited by the user meanwhile), or an "added" file
    /// already exists there. Its current content is still backed up.
    pub conflict: bool,
}

#[derive(Debug, Clone)]
pub struct ApplyPlan {
    pub root: PathBuf,
    pub version: u32,
    pub changes: Vec<FileChange>,
}

/// Files that differ between the original snapshot (v0) and the final version.
pub fn plan_apply(dir: &Path, meta: &SessionMeta) -> Result<ApplyPlan> {
    let s = Session { dir: dir.to_path_buf() };
    let root = original_root(meta).context("paper folder unknown")?;
    if !root.is_dir() {
        bail!("{}", msg("找不到原稿所在目录 {}", &[&root.display()]));
    }
    let (v0, vn) = (s.version_dir(0), s.version_dir(meta.latest_version));
    let mut changes = vec![];
    for rel in list_files(&vn) {
        let (new, old, orig) = (vn.join(&rel), v0.join(&rel), root.join(&rel));
        let new_bytes = fs::read(&new)?;
        if old.is_file() {
            let old_bytes = fs::read(&old)?;
            let current = fs::read(&orig).ok();
            if old_bytes == new_bytes || current.as_deref() == Some(new_bytes.as_slice()) {
                continue; // unchanged, or already applied
            }
            let conflict = current.is_some_and(|b| b != old_bytes);
            changes.push(FileChange { rel, kind: ChangeKind::Modified, conflict });
        } else {
            let conflict = orig.exists() && fs::read(&orig).map(|b| b != new_bytes).unwrap_or(true);
            if orig.exists() && !conflict {
                continue; // identical file already there
            }
            changes.push(FileChange { rel, kind: ChangeKind::Added, conflict });
        }
    }
    Ok(ApplyPlan { root, version: meta.latest_version, changes })
}

#[derive(Debug, Clone, Default)]
pub struct ApplyReport {
    pub written: usize,
    /// (original file, its backup), relative to the paper folder.
    pub backups: Vec<(PathBuf, PathBuf)>,
}

/// Write the final version into the paper folder. Every file that is
/// replaced is first renamed to `<name>.bak` (`.bak2`, … if taken).
pub fn apply(dir: &Path, plan: &ApplyPlan) -> Result<ApplyReport> {
    let vn = Session { dir: dir.to_path_buf() }.version_dir(plan.version);
    let mut report = ApplyReport::default();
    for c in &plan.changes {
        let (src, dst) = (vn.join(&c.rel), plan.root.join(&c.rel));
        if dst.exists() {
            let bak = backup_name(&dst);
            fs::rename(&dst, &bak).with_context(|| format!("backup {}", dst.display()))?;
            let rel_bak = bak.strip_prefix(&plan.root).unwrap_or(&bak).to_path_buf();
            report.backups.push((c.rel.clone(), rel_bak));
        } else if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dst).with_context(|| format!("write {}", dst.display()))?;
        // Snapshots may be read-only; the paper folder should not be.
        if let Ok(m) = fs::metadata(&dst) {
            let mut p = m.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            let _ = fs::set_permissions(&dst, p);
        }
        report.written += 1;
    }
    Ok(report)
}

fn backup_name(p: &Path) -> PathBuf {
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut bak = p.with_file_name(format!("{name}.bak"));
    let mut n = 2;
    while bak.exists() {
        bak = p.with_file_name(format!("{name}.bak{n}"));
        n += 1;
    }
    bak
}

/// Relative paths of the regular files under `root`, without build products.
fn list_files(root: &Path) -> BTreeSet<PathBuf> {
    fn walk(base: &Path, d: &Path, out: &mut BTreeSet<PathBuf>) {
        let Ok(rd) = fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !name.starts_with('.') {
                    walk(base, &p, out);
                }
            } else if p.is_file()
                && !SKIP_EXT.iter().any(|x| name.ends_with(&format!(".{x}")))
                && !name.ends_with('~')
            {
                out.insert(p.strip_prefix(base).unwrap().to_path_buf());
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, root, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_diff_keeps_markdown() {
        let old = "# Title\n\nSleep is strongly correlated with scores.\n\n- a\n";
        let new = "# Title\n\nSleep is moderately correlated with scores.\n\n- a\n- b\n";
        let m = mark_changes(old, new, true);
        assert!(m.contains("<del>strongly</del>"));
        let runs = mark_changes("Sleep is widely believed. Rest.\n", "Rest.\n", true);
        assert!(runs.contains("<del>Sleep is widely believed.</del>"), "{runs}");
        assert!(m.contains("<ins>moderately</ins>"));
        assert!(m.starts_with("# Title\n"));
        let html = diff_html(old, new, true, "T", 1, None);
        assert!(html.contains("<h1>Title</h1>"));
        assert!(html.contains("<li>"));
        assert!(mark_changes("a < b", "a < c", false).contains("&lt;"));
    }

    #[test]
    fn tables_math_and_images() {
        let old = "| a | b |\n|---|---|\n| 1 | 2 |\n\nWe find $r = 0.71$ here.\n\n![fig](fig.png)\n";
        let new = "| a | b |\n|---|---|\n| 1 | 3 |\n| 4 | 5 |\n\nWe find $r = 0.43$ here.\n\n![fig](fig.png)\n";
        let html = diff_html(old, new, true, "T", 1, Some("file:///tmp/v1/"));
        // Still a table, with the changed rows marked cell by cell.
        assert!(html.contains("<table>"), "{html}");
        assert!(html.contains("<td><del>2</del></td>") || html.contains("<del>2</del>"), "{html}");
        assert!(html.contains("<ins>5</ins>"), "{html}");
        // Whole formulas marked, delimited for MathJax.
        assert!(html.contains("<del><span class=\"math math-inline\">\\(r = 0.71\\)</span></del>"), "{html}");
        assert!(html.contains("<ins><span class=\"math math-inline\">\\(r = 0.43\\)</span></ins>"), "{html}");
        assert!(!html.contains("&lt;del&gt;"), "{html}");
        assert_eq!(tokens("a $x + y$ b", true), ["a", " ", "$x + y$", " ", "b"]);
        // Images resolve against the final version.
        assert!(html.contains("<base href=\"file:///tmp/v1/\">"));
        assert!(html.contains("<img src=\"fig.png\""));
        // Headings and list items keep their markers outside the tags.
        let m = mark_changes("# Old\n- x\n", "# Old\n- x\n- new item\n", true);
        assert!(m.contains("- <ins>new item</ins>"), "{m}");
        assert_eq!(file_url(Path::new("/a b/v1")), "file:///a%20b/v1/");
        assert_eq!(file_url(Path::new("C:\\Users\\x y\\v1")), "file:///C:/Users/x%20y/v1/");
    }

    #[test]
    fn apply_backs_up_and_writes() {
        let base = std::env::temp_dir().join(format!("rf-apply-{}", std::process::id()));
        let orig = base.join("paper");
        let sess = base.join("session");
        let (v0, v1) = (sess.join("versions/v0"), sess.join("versions/v1"));
        for d in [&orig, &v0, &v1.join("analysis")] {
            fs::create_dir_all(d).unwrap();
        }
        for d in [&orig, &v0] {
            fs::write(d.join("main.md"), "old").unwrap();
            fs::write(d.join("same.txt"), "x").unwrap();
        }
        fs::write(v1.join("main.md"), "new").unwrap();
        fs::write(v1.join("same.txt"), "x").unwrap();
        fs::write(v1.join("analysis/check.py"), "print(1)").unwrap();
        fs::write(v1.join("main.aux"), "junk").unwrap();
        fs::write(orig.join("main.md.bak"), "older backup").unwrap();

        let mut meta: SessionMeta = serde_json::from_value(serde_json::json!({
            "id": "x", "main_file": "main.md", "has_data": false,
            "created": "2026-01-01T00:00:00+00:00", "status": {"state": "created"},
            "rounds": [], "latest_version": 1,
            "config": serde_json::to_value(crate::config::SessionConfig::new(orig.join("main.md"))).unwrap()
        }))
        .unwrap();
        meta.latest_version = 1;
        let plan = plan_apply(&sess, &meta).unwrap();
        let rels: Vec<_> = plan.changes.iter().map(|c| c.rel.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(rels, ["analysis/check.py", "main.md"]);
        assert!(plan.changes.iter().all(|c| !c.conflict));
        let r = apply(&sess, &plan).unwrap();
        assert_eq!(r.written, 2);
        assert_eq!(fs::read_to_string(orig.join("main.md")).unwrap(), "new");
        assert_eq!(fs::read_to_string(orig.join("main.md.bak2")).unwrap(), "old");
        assert!(orig.join("analysis/check.py").is_file());
        // Applying again: nothing left to change.
        assert!(plan_apply(&sess, &meta).unwrap().changes.is_empty());
        crate::util::remove_dir_force(&base).unwrap();
    }
}

#[cfg(test)]
mod latex_tests {
    use super::*;

    /// Needs latexdiff + latexmk + pdflatex; skipped where they're missing (CI).
    #[test]
    fn latex_diff_pdf() {
        if ["latexdiff", "latexmk", "pdflatex"].iter().any(|t| crate::util::which(t).is_none()) {
            return;
        }
        let base = std::env::temp_dir().join(format!("rf-latex-{}", std::process::id()));
        let (v0, v1, out) = (base.join("v0"), base.join("v1"), base.join("compare"));
        let doc = |body: &str| format!("\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}\n");
        for (d, body) in [(&v0, "Sleep is strongly correlated with scores."), (&v1, "Sleep is moderately correlated with scores.")] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("main.tex"), doc(body)).unwrap();
        }
        let pdf = latex_comparison(&v0, &v1, "main.tex", &out).unwrap();
        assert!(pdf.ends_with("main-diff.pdf") && pdf.is_file());
        let tex = fs::read_to_string(out.join("main-diff.tex")).unwrap();
        assert!(tex.contains("\\DIFdel") && tex.contains("\\DIFadd"));
        crate::util::remove_dir_force(&base).unwrap();
    }
}
