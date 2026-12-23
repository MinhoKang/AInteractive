use crate::{Problem, require};
use anyhow::{Result, ensure};
use regex::Regex;
use reqwest::{blocking::Client, redirect::Policy};
use serde::Deserialize;
use serde_json::Value;
use std::{
    env,
    fs::{DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credentials {
    pub root: String,
    project_id: String,
    id: String,
    attempt: u64,
    pub token: String,
    api_url: String,
}

pub fn canonical(path: &Path) -> Result<()> {
    ensure!(path.canonicalize()?.as_os_str() == path.as_os_str());
    Ok(())
}

pub fn private_dir(path: &Path) -> Result<()> {
    canonical(path)?;
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir() && meta.uid() == unsafe { libc::getuid() } && meta.mode() & 0o077 == 0);
    Ok(())
}

pub fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub fn read_file(path: &Path, limit: u64, private: bool) -> Result<(String, u32)> {
    canonical(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && meta.nlink() == 1 && meta.len() <= limit);
    let mode = meta.mode() & 0o777;
    if private {
        ensure!(mode == 0o600 && meta.uid() == unsafe { libc::getuid() });
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= limit);
    Ok((text, mode))
}

pub fn private_text(path: &Path) -> Result<String> {
    Ok(read_file(path, 1024 * 1024, true)?.0)
}

pub fn create(path: &Path, body: &str) -> std::io::Result<File> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(body.as_bytes())?;
    Ok(file)
}

pub fn credentials(reference: &str) -> Result<(PathBuf, Credentials)> {
    ensure!(
        Regex::new(r"^(?i:[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12})\.[1-9][0-9]*$")?
            .is_match(reference)
    );
    let home = match env::var_os("AINTERACTIVE_HOME").filter(|h| !h.is_empty()) {
        Some(h) => std::path::absolute(h)?,
        None => env::home_dir()
            .ok_or_else(|| anyhow::anyhow!("HOME"))?
            .join(".ainteractive"),
    };
    let tasks = home.join("tasks");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&tasks)?;
    private_dir(&tasks)?;
    let dir = tasks.join(reference);
    private_dir(&dir)?;
    let c: Credentials = serde_json::from_str(&private_text(&dir.join("auth.json"))?)?;
    ensure!(reference == format!("{}.{}", c.id, c.attempt));
    ensure!(Regex::new(r"^http://127\.0\.0\.1:[0-9]+$")?.is_match(&c.api_url));
    ensure!(
        !c.token.is_empty()
            && c.token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    );
    canonical(Path::new(&c.root))?;
    ensure!(Path::new(&c.root).is_dir());
    Ok((dir, c))
}

impl Credentials {
    pub fn detail(&self) -> Result<Value> {
        let d = self.api(None)?;
        let a = &d["annotation"];
        require(
            d["project"]["root"] == self.root
                && d["project"]["id"] == self.project_id
                && a["projectId"] == self.project_id
                && a["id"] == self.id
                && d["attempt"] == self.attempt,
        )?;
        Ok(d)
    }

    pub fn api(&self, post: Option<(&str, &Value)>) -> Result<Value> {
        const LIMIT: u64 = 4 * 1024 * 1024;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .build()?;
        let url = format!("{}/internal/tasks/{}", self.api_url, self.id);
        let request = match post {
            None => client.get(url),
            Some((action, body)) => client
                .post(format!("{url}/{action}"))
                .body(body.to_string()),
        };
        let response = request
            .timeout(Duration::from_secs(10))
            .bearer_auth(&self.token)
            .header("content-type", "application/json")
            .send()?;
        if !response.status().is_success() {
            return Err(Problem(format!(
                "작업 서버 요청 실패 ({}). 상태와 인증을 확인하세요.",
                response.status().as_u16()
            ))
            .into());
        }
        let mut body = Vec::new();
        response.take(LIMIT + 1).read_to_end(&mut body)?;
        ensure!(body.len() as u64 <= LIMIT);
        Ok(serde_json::from_slice(&body)?)
    }
}
