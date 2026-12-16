//! `CH-1257`: text that reaches the end user must never cite the plan, a
//! change id, or source paths.
//!
//! A user of the GUI saw `... (issued before CH-1249) ...` in an error box.
//! `CH-1249` is a plan id: it means nothing outside this repo. The same class
//! of leak can come from three places, so all three are scanned here:
//!
//! 1. `LOCATES/*.json` - the i18n bundles served to the browser (values only).
//! 2. `src/webui/*` - the page, script and stylesheet served verbatim to the
//!    browser, so they are scanned **including comments** (view-source shows
//!    them).
//! 3. `src/**/*.rs` - any **non-comment** line (comments may keep `OD-*`/`CH-*`
//!    for traceability; that source is never shipped to the user).
//!
//! Failing here means: move the reference into a comment, or reword the
//! message so a person who never read the plan still understands it.

use std::fs;
use std::path::{Path, PathBuf};

/// Plan/change identifiers. A message must not contain any of these.
const ID_PREFIXES: &[&str] = &["CH-", "OD-", "REV-", "GAP-"];

/// Extra jargon that must stay out of the browser-visible bundles.
const WEB_JARGON: &[&str] = &[".rs", ".py", ".php", "commit", "ledger"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// `D-<three digits>` (owner decision ids), e.g. `D-041`.
fn has_decision_id(s: &str) -> bool {
    let b = s.as_bytes();
    for i in 0..b.len().saturating_sub(4) {
        let boundary = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        if boundary
            && b[i] == b'D'
            && b[i + 1] == b'-'
            && b[i + 2].is_ascii_digit()
            && b[i + 3].is_ascii_digit()
            && b[i + 4].is_ascii_digit()
        {
            return true;
        }
    }
    false
}

fn id_hit(s: &str) -> bool {
    ID_PREFIXES.iter().any(|p| s.contains(p)) || has_decision_id(s)
}

fn is_comment(line: &str) -> bool {
    let s = line.trim_start();
    s.starts_with("//") || s.starts_with("*") || s.starts_with("/*") || s.starts_with("<!--")
}

/// Bo comment cuoi dong (`code(); // OD-...`) de chi con phan ma nguon.
fn strip_trailing_comment(line: &str) -> &str {
    let b = line.as_bytes();
    let mut in_str = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'/' if !in_str && i + 1 < b.len() && b[i + 1] == b'/' => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

fn collect(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, ext, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some(ext) {
            out.push(p);
        }
    }
}

fn scan_lines(path: &Path, extra: &[&str], skip_comments: bool) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let mut bad = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let code = if skip_comments {
            if is_comment(line) {
                continue;
            }
            strip_trailing_comment(line)
        } else {
            line
        };
        let jargon = extra.iter().any(|j| code.contains(j));
        if id_hit(code) || jargon {
            bad.push(format!("{}:{}: {}", path.display(), n + 1, code.trim()));
        }
    }
    bad
}

#[test]
fn rust_sources_do_not_leak_plan_ids_outside_comments() {
    let mut files = Vec::new();
    collect(&root().join("src"), "rs", &mut files);
    assert!(!files.is_empty(), "khong tim thay src/**/*.rs");

    let mut bad = Vec::new();
    for f in &files {
        // Nguon Rust: chi can chan id ke hoach; `.rs`/`commit` la tu khoa
        // binh thuong trong code (vi du `#[path = "win.rs"]`).
        bad.extend(scan_lines(f, &[], true));
    }
    assert!(
        bad.is_empty(),
        "chuoi nguoi dung thay khong duoc nhac ma ke hoach / ma quyet dinh:\n{}",
        bad.join("\n")
    );
}

#[test]
fn i18n_bundles_do_not_leak_plan_ids_or_source_paths() {
    let mut files = Vec::new();
    collect(&root().join("LOCATES"), "json", &mut files);
    assert!(!files.is_empty(), "khong tim thay LOCATES/*.json");

    let mut bad = Vec::new();
    for f in &files {
        bad.extend(scan_lines(f, WEB_JARGON, false));
    }
    assert!(
        bad.is_empty(),
        "ban dich gui ra trinh duyet khong duoc nhac ma ke hoach / duong dan ma nguon:\n{}",
        bad.join("\n")
    );
}

#[test]
fn served_web_assets_do_not_leak_plan_ids_or_source_paths() {
    let dir = root().join("src").join("webui");
    let mut bad = Vec::new();
    for name in ["index.html", "app.js", "app.css"] {
        let p = dir.join(name);
        if p.is_file() {
            // Trang/ma/stylesheet duoc gui NGUYEN VAN cho trinh duyet, ke ca
            // comment (view-source thay duoc) => quet ca file, khong bo comment.
            bad.extend(scan_lines(&p, WEB_JARGON, false));
        }
    }
    assert!(
        bad.is_empty(),
        "trang gui ra trinh duyet khong duoc nhac ma ke hoach / duong dan ma nguon:\n{}",
        bad.join("\n")
    );
}

#[test]
fn known_error_text_is_plain() {
    // Ca hoi quy cu the: nguoi dung gap cau nay khi chon child token cu.
    let en = fs::read_to_string(root().join("LOCATES").join("en.json")).unwrap();
    let key = "err_child_token_unavailable";
    let line = en
        .lines()
        .find(|l| l.contains(key))
        .unwrap_or_else(|| panic!("thieu khoa {key} trong en.json"));
    assert!(line.contains("cannot be reused"), "{line}");
    assert!(!id_hit(line), "{line}");
    assert!(!line.contains("secret (issued"), "{line}");
}

#[test]
fn decision_id_detector_is_precise() {
    assert!(has_decision_id("xem D-041 muc 5"));
    assert!(has_decision_id("D-123"));
    assert!(!has_decision_id("D-12"));
    assert!(!has_decision_id("AD-041"));
    assert!(!has_decision_id("0xD-041"));
}