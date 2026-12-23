use crate::{READ, canonical};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use rustix::fs::{Mode, open};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
};

#[derive(Debug, Clone, Serialize)]
pub struct Source {
    pub path: String,
    pub text: String,
    pub sha256: String,
}

const MISSING: &str = "대상 UI 컴포넌트의 정확한 이름을 확인하세요.";

fn collect_components(target: &Value, names: &mut HashSet<String>) -> Result<()> {
    let Some(components) = target.get("components") else {
        return Ok(());
    };
    let components = components.as_array().context(MISSING)?;
    ensure!(components.len() <= 12, MISSING);
    for component in components {
        let s = component.as_str().context(MISSING)?;
        if s.len() <= 64
            && s.starts_with(|c: char| c.is_ascii_uppercase())
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            names.insert(s.to_owned());
        }
    }
    Ok(())
}

fn hints_from_target(first: &Value) -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    collect_components(first, &mut names)?;
    if let Some(extra) = first.get("additionalTargets") {
        let extra = extra.as_array().context(MISSING)?;
        ensure!((1..=19).contains(&extra.len()), MISSING);
        for target in extra {
            ensure!(
                target.is_object()
                    && target["path"] == first["path"]
                    && target.get("additionalTargets").is_none(),
                MISSING
            );
            collect_components(target, &mut names)?;
        }
    }
    Ok(names)
}

fn hints(prompt: &str) -> Result<HashSet<String>> {
    let line = prompt.trim_end().rsplit('\n').next().unwrap_or_default();
    if !line.starts_with('{') {
        return Ok(HashSet::new());
    }
    let data: Value = serde_json::from_str(line)?;
    hints_from_target(&data["target"])
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn valid_dotted_stem(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(valid_name)
}

fn sensitive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "secret",
        "credential",
        "token",
        "auth",
        "password",
        "config",
        "env",
        "key",
        "node_modules",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

fn normalized_style_key(s: &str) -> String {
    s.bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| b.to_ascii_lowercase() as char)
        .collect()
}

#[derive(Default)]
struct Search {
    v2: bool,
    names: HashSet<String>,
    prior: HashSet<String>,
    entries: usize,
    directories: usize,
    non_file: bool,
    flat: Vec<String>,
    matches: Vec<String>,
    matched_dirs: HashSet<(String, String)>,
    style_candidates: Vec<(String, String, String)>,
    prior_matches: Vec<String>,
}

impl Search {
    fn visit(&mut self, root: &Path, dir: &str, depth: usize) -> Result<()> {
        let folder = root.join(dir);
        self.directories += 1;
        ensure!(
            self.directories <= 2000 && depth <= 12 && canonical(&folder),
            "UI 원본 탐색 범위를 초과했거나 경로가 변경됐습니다."
        );
        for entry in fs::read_dir(folder)? {
            self.entries += 1;
            ensure!(self.entries <= 12000, "UI 원본 탐색 범위를 초과했습니다.");
            let entry = entry?;
            let kind = entry.file_type()?;
            self.non_file |= !kind.is_file();
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if sensitive_name(&name) {
                continue;
            }
            let path = format!("{dir}/{name}");
            if kind.is_dir() && valid_name(&name) {
                ensure!(
                    !self.names.is_empty() || (self.v2 && !self.prior.is_empty()),
                    MISSING
                );
                self.visit(root, &path, depth + 1)?;
                continue;
            }
            if !kind.is_file() || path.len() > 512 {
                continue;
            }
            let Some((stem, ext)) = name.rsplit_once('.') else {
                continue;
            };
            let allowed_ext = if self.v2 {
                valid_dotted_stem(stem)
                    && matches!(ext, "tsx" | "jsx" | "ts" | "js" | "vue" | "svelte" | "css")
            } else {
                valid_name(stem) && matches!(ext, "tsx" | "jsx" | "vue" | "svelte" | "css")
            };
            if !allowed_ext {
                continue;
            }
            if depth == 0 && self.flat.len() < 16 {
                self.flat.push(path.clone());
            }
            if self.v2 && self.prior.contains(&path) {
                self.prior_matches.push(path.clone());
            }
            if matches!(ext, "tsx" | "jsx" | "vue" | "svelte") && self.names.contains(stem) {
                ensure!(
                    !self
                        .matches
                        .iter()
                        .any(|p| Path::new(p).file_stem() == Some(stem.as_ref())),
                    "같은 이름의 UI 원본이 여러 곳에 있습니다."
                );
                if self.v2 {
                    self.matched_dirs
                        .insert((dir.to_owned(), normalized_style_key(stem)));
                }
                self.matches.push(path);
                continue;
            }
            if self.v2 && ext == "css" {
                let base_stem = stem.strip_suffix(".module").unwrap_or(stem);
                if valid_name(base_stem) {
                    self.style_candidates.push((
                        dir.to_owned(),
                        normalized_style_key(base_stem),
                        path,
                    ));
                }
            }
        }
        Ok(())
    }
}

fn read_sources(root: &Path, paths: Vec<String>) -> Result<Vec<Source>> {
    ensure!(
        (1..=16).contains(&paths.len()),
        "제공 가능한 UI 원본을 확인하세요."
    );
    let confidential = Regex::new(
        r"(?i)[\x00\uFFFD]|PRIVATE KEY|Bearer[\s\uFEFF]|(?:password|api[_-]?key|secret|token)[\s\uFEFF]*[:=]",
    )?;
    let mut remaining = 64_000;
    let mut files = Vec::new();
    for path in paths {
        let file = root.join(&path);
        let original = file.symlink_metadata()?;
        ensure!(
            canonical(&file) && original.is_file() && original.nlink() == 1,
            "잘못된 원본 경로"
        );
        let fd = File::from(open(&file, READ, Mode::empty())?);
        let info = fd.metadata()?;
        ensure!(
            info.is_file()
                && info.nlink() == 1
                && info.len() <= remaining
                && info.dev() == original.dev()
                && info.ino() == original.ino()
                && canonical(&file),
            "잘못된 원본 파일"
        );
        let mut text = String::new();
        fd.take(remaining + 1).read_to_string(&mut text)?;
        ensure!(
            text.len() as u64 <= remaining && !confidential.is_match(&text),
            "원본을 제공할 수 없습니다."
        );
        remaining -= text.len() as u64;
        let sha256 = format!("{:x}", Sha256::digest(text.as_bytes()));
        files.push(Source { path, text, sha256 });
    }
    Ok(files)
}

pub fn snapshot(root: &Path, prompt: &str) -> Result<Vec<Source>> {
    let mut search = Search {
        names: hints(prompt)?,
        ..Search::default()
    };
    search.visit(root, "src", 0)?;
    let paths = if !search.non_file && search.entries <= 16 {
        search.flat
    } else {
        ensure!(!search.matches.is_empty(), MISSING);
        search.matches
    };
    read_sources(root, paths)
}

pub fn snapshot_v2(
    root: &Path,
    target: &Value,
    prior_files: &HashSet<String>,
) -> Result<Vec<Source>> {
    let mut search = Search {
        v2: true,
        names: hints_from_target(target)?,
        prior: prior_files.clone(),
        ..Search::default()
    };
    search.visit(root, "src", 0)?;
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    let mut push_unique = |p: String| {
        if seen.insert(p.clone()) {
            paths.push(p);
        }
    };
    if !search.non_file && search.entries <= 16 {
        for p in search.flat {
            push_unique(p);
        }
        for p in search.prior_matches {
            push_unique(p);
        }
    } else {
        for p in search.matches {
            push_unique(p);
        }
        for (dir, style_key, p) in search.style_candidates {
            if search.matched_dirs.contains(&(dir, style_key)) {
                push_unique(p);
            }
        }
        for p in search.prior_matches {
            push_unique(p);
        }
        ensure!(!paths.is_empty(), MISSING);
    }
    paths.sort();
    read_sources(root, paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        root
    }

    const HINT: &str = r#"{"target":{"components":["Panel"]}}"#;

    #[test]
    fn rejects_unsafe_or_ambiguous_nested_sources() {
        for kind in [
            "duplicate",
            "hardlink",
            "file_link",
            "dir_link",
            "sensitive",
            "depth",
            "size",
        ] {
            let root = fixture();
            let src = root.path().join("src");
            let dir = src.join(if matches!(kind, "sensitive" | "dir_link") {
                "Secrets"
            } else {
                "views"
            });
            fs::create_dir(&dir).unwrap();
            let file = dir.join("Panel.tsx");
            fs::write(&file, "내용").unwrap();
            match kind {
                "duplicate" => fs::write(src.join("Panel.vue"), "다른 원본").unwrap(),
                "hardlink" => fs::hard_link(&file, src.join("other.tsx")).unwrap(),
                "file_link" => {
                    fs::rename(&file, dir.join("other.tsx")).unwrap();
                    symlink(dir.join("other.tsx"), &file).unwrap();
                }
                "dir_link" => symlink(&dir, src.join("alias")).unwrap(),
                "depth" => fs::create_dir_all(src.join("a/".repeat(13))).unwrap(),
                "size" => fs::write(&file, "a".repeat(64001)).unwrap(),
                "sensitive" => {}
                _ => unreachable!(),
            }
            assert!(snapshot(root.path(), HINT).is_err(), "{kind}");
        }
    }

    #[test]
    fn never_resolves_hints_as_paths_or_selects_from_body() {
        let root = fixture();
        let dir = root.path().join("src/widgets");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Panel.svelte"), "내용").unwrap();
        for hint in [
            "",
            "panel",
            "Panel.svelte",
            "../Panel",
            "src/widgets/Panel",
            "Pane",
        ] {
            let prompt = serde_json::json!({"body":"Panel", "target":{"components":[hint]}});
            assert!(snapshot(root.path(), &prompt.to_string()).is_err());
        }
        assert!(hints(&json!({"target":{"components":vec!["Panel";13]}}).to_string()).is_err());
        assert!(hints(r#"{"target":{"components":[1]}}"#).is_err());
        assert_eq!(
            snapshot(root.path(), HINT).unwrap()[0].path,
            "src/widgets/Panel.svelte"
        );
    }

    #[test]
    fn merges_all_component_hints_before_applying_the_source_limit() {
        let root = fixture();
        let dir = root.path().join("src/widgets");
        fs::create_dir(&dir).unwrap();
        let mut targets: Vec<_> = (0..20)
            .map(|i| json!({"path":"/","components":vec![format!("Panel{i}");12]}))
            .collect();
        let mut first = targets.remove(0);
        targets[0]["components"] = json!(["Panel2", "Panel1", "../Other", "Other.tsx", "other"]);
        first["additionalTargets"] = json!(targets);
        let prompt = json!({"body":"Other","target":first}).to_string();
        assert_eq!(hints(&prompt).unwrap().len(), 20);
        fs::write(dir.join("Other.tsx"), "").unwrap();
        for i in 4..20 {
            fs::write(dir.join(format!("Panel{i}.tsx")), "").unwrap();
        }
        let files = snapshot(root.path(), &prompt).unwrap();
        assert_eq!(files.len(), 16);
        assert!(files.iter().any(|f| f.path == "src/widgets/Panel19.tsx"));
        fs::write(dir.join("Panel0.tsx"), "").unwrap();
        assert!(snapshot(root.path(), &prompt).is_err());
    }

    #[test]
    fn rejects_malformed_groups_and_overlong_component_lists_before_deduplication() {
        let next = json!({"path":"/","components":["Panel"]});
        for extra in [
            Value::Null,
            json!([]),
            json!(vec![next.clone(); 20]),
            json!([{"path":"/elsewhere","components":["Panel"]}]),
            json!([{"path":"/","additionalTargets":[next]}]),
            json!([{"path":"/","components":[1]}]),
            json!([{"path":"/","components":vec!["Panel";13]}]),
        ] {
            let prompt =
                json!({"target":{"path":"/","components":["Panel"],"additionalTargets":extra}});
            assert!(hints(&prompt.to_string()).is_err(), "{prompt}");
        }
    }

    #[test]
    fn flat_fallback_respects_limits_and_sensitive_content() {
        let root = fixture();
        let src = root.path().join("src");
        let css = src.join("main.css");
        fs::write(src.join("Panel.jsx"), "가").unwrap();
        fs::write(src.join("auth.tsx"), "인증").unwrap();
        fs::write(&css, "a".repeat(63997)).unwrap();
        assert_eq!(snapshot(root.path(), "").unwrap().len(), 2);
        fs::write(&css, "a".repeat(63998)).unwrap();
        assert!(snapshot(root.path(), "").is_err());
        for text in [
            "\0",
            "\u{fffd}",
            "PRIVATE KEY",
            "bearer abc",
            "api_Key = 'x'",
            "TOKEN: 1",
            "secret =",
            "password:",
        ] {
            fs::write(&css, text).unwrap();
            assert!(snapshot(root.path(), "").is_err(), "{text}");
        }
        fs::write(&css, "ok").unwrap();
        for i in 0..14 {
            fs::write(src.join(format!("Other{i}.tsx")), "").unwrap();
        }
        assert!(snapshot(root.path(), "").is_err());
        assert_eq!(
            snapshot(root.path(), HINT).unwrap()[0].path,
            "src/Panel.jsx"
        );
    }

    #[test]
    fn snapshot_v2_includes_bounded_sibling_styles_and_prior_rework_files() {
        let root = fixture();
        let dir = root.path().join("src/features/modal");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("ForwardPanel.tsx"),
            "export const ForwardPanel = () => null;",
        )
        .unwrap();
        fs::write(dir.join("forward-panel.css"), ".panel { color: red; }").unwrap();
        fs::write(
            dir.join("ForwardPanel.module.css"),
            ".note { color: gray; }",
        )
        .unwrap();
        fs::write(dir.join("Other.css"), ".other { color: black; }").unwrap();
        fs::write(root.path().join("src/unrelated.css"), "body {}").unwrap();
        let helper = dir.join("theme.css");
        fs::write(&helper, ":root { --a: 1; }").unwrap();

        let target = json!({"components": ["ForwardPanel"]});
        let files = snapshot_v2(root.path(), &target, &HashSet::new()).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "src/features/modal/ForwardPanel.module.css",
                "src/features/modal/ForwardPanel.tsx",
                "src/features/modal/forward-panel.css",
            ]
        );

        let prior = HashSet::from(["src/features/modal/theme.css".to_owned()]);
        let files_rework = snapshot_v2(root.path(), &target, &prior).unwrap();
        let rework_paths: Vec<&str> = files_rework.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            rework_paths,
            vec![
                "src/features/modal/ForwardPanel.module.css",
                "src/features/modal/ForwardPanel.tsx",
                "src/features/modal/forward-panel.css",
                "src/features/modal/theme.css",
            ]
        );
    }
}
