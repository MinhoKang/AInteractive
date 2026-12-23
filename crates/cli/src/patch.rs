use crate::{
    run,
    task::{canonical, create, exists, private_text, read_file},
};
use anyhow::{Result, ensure};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::Permissions,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const MAX: u64 = 1024 * 1024;

pub fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    path: String,
    sha256: String,
    before: String,
    after: String,
}

fn installation() -> Result<PathBuf> {
    let executable = env::current_exe()?.canonicalize()?;
    // Queue argv only carries AINTERACTIVE_HOME. A copied installation must work without an override.
    let installed = executable.ancestors().nth(3).filter(|base| {
        ["debug", "release"]
            .iter()
            .any(|profile| executable == base.join("target").join(profile).join("ai"))
    });
    if let Some(value) = env::var_os("AINTERACTIVE_ROOT") {
        ensure!(installed.is_some_and(|root| root.as_os_str() == value));
    }
    match installed {
        Some(base) => Ok(base.to_owned()),
        None => Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?),
    }
}

fn baseline(root: &Path, path: &str, text: &str) -> Result<()> {
    let base = installation()?;
    let fixtures = base.join("fixtures");
    if ["project-a", "project-b"]
        .iter()
        .any(|name| root == fixtures.join(name))
        && !exists(&base.join(".git"))?
        && !exists(&fixtures.join(".git"))?
        && !exists(&root.join(".git"))?
    {
        return Ok(());
    }
    for revision in ["HEAD", ""] {
        let output = run(Command::new("git")
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap_or_default())
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args(["--no-pager", "-C"])
            .arg(root)
            .args(["show", "--no-textconv", &format!("{revision}:./{path}")]))?;
        ensure!(output == text);
    }
    Ok(())
}

pub fn apply(root: &Path, raw: &str, reviewed: &str, receipt: &Path) -> Result<String> {
    ensure!(digest(raw) == reviewed);
    let Proposal {
        path,
        sha256,
        before,
        after,
    } = serde_json::from_str(raw)?;
    ensure!(path.len() <= 512
        && Regex::new(r"^src/(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*\.(?:tsx?|jsx?|css|vue|svelte)$")?.is_match(&path)
        && !Regex::new(r"(?i)(^|/)(node_modules|env|secrets?|credentials?)([./]|$)")?.is_match(&path));
    let hash = Regex::new(r"^[a-f0-9]{64}$")?;
    ensure!(hash.is_match(&sha256));
    ensure!(
        [&before, &after]
            .iter()
            .all(|s| (1..=16384).contains(&s.encode_utf16().count()))
    );
    canonical(root)?;
    let file = root.join(&path);
    let original = |expected: &str| -> Result<(String, u32)> {
        let (text, mode) = read_file(&file, MAX, false)?;
        ensure!(!text.contains(['\0', '\u{fffd}']) && digest(&text) == expected);
        Ok((text, mode))
    };

    // A retry only acknowledges the recorded postimage. Never reapply to a reverted file.
    if exists(receipt)? {
        let record: Value = serde_json::from_str(&private_text(receipt)?)?;
        let post = record["after"].as_str().unwrap_or_default();
        ensure!(
            record["digest"] == reviewed
                && record["path"] == path
                && record["before"] == sha256
                && hash.is_match(post)
                && post != sha256
        );
        original(post)?;
        return Ok(path);
    }

    let (text, mode) = original(&sha256)?;
    ensure!(before != after && !after.contains(['\0', '\u{fffd}']));
    let start = text.find(&before);
    ensure!(start.is_some() && start == text.rfind(&before));
    let updated = text.replacen(&before, &after, 1);
    ensure!(updated.len() as u64 <= MAX);
    baseline(root, &path, &text)?;

    canonical(&file)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".ai-")
        .tempfile_in(file.parent().unwrap())?;
    tmp.write_all(updated.as_bytes())?;
    tmp.as_file()
        .set_permissions(Permissions::from_mode(mode))?;
    let record = json!({"digest":reviewed, "path":path, "before":sha256, "after":digest(&updated)});
    create(receipt, &record.to_string())?.sync_all()?;
    ensure!(original(&sha256)?.1 == mode);
    tmp.persist(&file)?;
    Ok(path)
}
