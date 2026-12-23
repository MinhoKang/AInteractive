mod daemon;
mod sources;

use anyhow::{Context, Result, ensure};
use rustix::fs::{Mode, OFlags, open, openat};
use std::{
    env,
    fs::{File, Metadata},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::ExitCode,
};

fn canonical(path: &Path) -> bool {
    path.canonicalize()
        .is_ok_and(|p| p.as_os_str() == path.as_os_str())
}

fn private(info: &Metadata) -> bool {
    info.uid() == rustix::process::getuid().as_raw() && info.mode() & 0o077 == 0
}

fn directory(path: &Path) -> Result<File> {
    ensure!(canonical(path), "워커 경로 불일치");
    let dir = File::from(open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let info = dir.metadata()?;
    let current = path.symlink_metadata()?;
    ensure!(
        canonical(path) && info.dev() == current.dev() && info.ino() == current.ino(),
        "워커 경로 불일치"
    );
    Ok(dir)
}

const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

fn write_once(dir: &File, name: &str, text: &str) -> Result<()> {
    let fd = openat(
        dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    File::from(fd).write_all(text.as_bytes())?;
    Ok(())
}

fn run(dir: &File, root: &Path) -> Result<()> {
    ensure!(
        env::current_dir()?.as_os_str() == root.as_os_str() && canonical(root),
        "워커 경로 불일치"
    );
    let mut request = File::from(openat(dir, "request.txt", READ, Mode::empty())?);
    let info = request.metadata()?;
    ensure!(
        info.is_file() && info.nlink() == 1 && private(&info),
        "잘못된 작업 요청 파일"
    );
    let mut prompt = String::new();
    request.read_to_string(&mut prompt)?;
    let answer = daemon::propose(root, &prompt)?;
    write_once(dir, "result.json", &answer)
}

fn diagnostic(error: &anyhow::Error, fallback: &str) -> String {
    match error.downcast_ref::<daemon::IncompatibleVersion>() {
        Some(version) => version.to_string(),
        None => fallback.to_owned(),
    }
}

fn worker() -> Result<()> {
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let dir = directory(&args.next().context("작업 경로 누락")?)?;
    let result = args
        .next()
        .context("프로젝트 경로 누락")
        .and_then(|root| run(&dir, &root));
    if let Err(error) = &result {
        let _ = write_once(&dir, "failed", &diagnostic(error, "데몬 작업 실패"));
    }
    result
}

fn main() -> ExitCode {
    if let Err(error) = worker() {
        let fallback = "격리된 데몬 작업 실패. 연결과 원본, 격리 조건을 확인하세요.";
        eprintln!("{}", diagnostic(&error, fallback));
        return ExitCode::FAILURE;
    }
    println!("제안을 받았습니다.");
    ExitCode::SUCCESS
}
