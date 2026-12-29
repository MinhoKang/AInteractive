use super::*;
use crate::store::Job;
use std::{io::Read, path::PathBuf};

fn jobs_dir(home: &Path, task: &str, attempt: i64, id: &str) -> Result<PathBuf> {
    if !valid_uuid(task) || !valid_uuid(id) || attempt < 1 {
        return Err(INTERNAL);
    }
    let tasks = home.join("tasks");
    private_dir(&tasks)?;
    let task = tasks.join(format!("{task}.{attempt}"));
    private_dir(&task)?;
    Ok(task.join("jobs"))
}

fn job_dir(home: &Path, task: &str, attempt: i64, id: &str) -> Result<PathBuf> {
    let jobs = jobs_dir(home, task, attempt, id)?;
    private_dir(&jobs)?;
    let dir = jobs.join(id);
    private_dir(&dir)?;
    Ok(dir)
}

pub fn selected(home: &Path, task: &str, attempt: i64, id: &str) -> Result<Value> {
    let dir = job_dir(home, task, attempt, id)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("agent.json"))?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::getuid() }
        || meta.mode() & 0o077 != 0
    {
        return Err(INTERNAL);
    }
    let mut bytes = Vec::new();
    if file.take(4097).read_to_end(&mut bytes)? > 4096 {
        return Err(INTERNAL);
    }
    let agent = serde_json::from_slice(&bytes).map_err(|_| INTERNAL)?;
    crate::validation::agent(&agent)?;
    Ok(agent)
}

pub(crate) fn prepare_job(config: &Config, job: &Job) -> Result<PathBuf> {
    let jobs = jobs_dir(&config.home, &job.task, job.attempt, &job.id)?;
    match DirBuilder::new().mode(0o700).create(&jobs) {
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => (),
        result => result?,
    }
    private_dir(&jobs)?;
    let dir = jobs.join(&job.id);
    DirBuilder::new().mode(0o700).create(&dir)?;
    private_dir(&dir)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join("request.txt"))?;
    file.write_all(job.request.to_string().as_bytes())?;
    file.sync_all()?;
    Ok(dir)
}

// Only errors before spawning hc are known failures. A lost acknowledgement
// must keep the reservation until a terminal marker arrives.
pub async fn launch_job(config: &Config, job: &Job) -> Result<bool> {
    let dir = prepare_job(config, job)?;
    let worker = config.cli.with_file_name("ai-worker");
    if !worker.is_absolute()
        || !worker.is_file()
        || Path::new(&job.root).canonicalize()? != Path::new(&job.root)
    {
        return Err(INTERNAL);
    }
    let mut child = Command::new("hc")
        .args([
            "run",
            "--bg",
            "--outlive-parent",
            "--no-notify",
            "--name",
            &job.name(),
            "--cwd",
            &job.root,
            "--",
        ])
        .arg(worker)
        .arg(dir)
        .arg(&job.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    Ok(
        matches!(timeout(Duration::from_secs(15),child.wait()).await,Ok(Ok(status)) if status.success()),
    )
}

pub(crate) fn exited(job: &Job, record: &Value) -> bool {
    record["name"] == job.name()
        && record["cwd"] == job.root
        && record["state"] == "finished"
        && (record["exit_code"].is_i64() || record["signal"].is_i64())
}

async fn terminal(action: &str, target: &str) -> Result<Value> {
    let bytes = timeout(
        Duration::from_secs(3),
        run("hc", &[action, target, "--json"], true),
    )
    .await
    .map_err(|_| INTERNAL)??;
    serde_json::from_slice(&bytes).map_err(|_| INTERNAL)
}

// Mark every sibling before waiting on any terminal, even when hc is unavailable.
pub fn mark_cancel(config: &Config, job: &Job) -> Result<()> {
    let dir = job_dir(&config.home, &job.task, job.attempt, &job.id)?;
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join(".cancel"))
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub async fn stopped(config: &Config, job: &Job) -> Result<bool> {
    let record = terminal("get", &job.name()).await?;
    if !job.cancelling || record["state"] != "live" {
        return Ok(exited(job, &record));
    }
    let dir = job_dir(&config.home, &job.task, job.attempt, &job.id)?;
    let worker = config.cli.with_file_name("ai-worker");
    if record["name"] != job.name()
        || record["cwd"] != job.root
        || record["argv"] != json!([worker, dir, job.root])
    {
        return Ok(false);
    }
    // Never interrupt a worker once it has started applying a patch.
    if job.kind == "worker"
        && (!dir.join(".cancel").try_exists()?
            || dir.join(".applying").try_exists()?
            || dir.join("edits.json").try_exists()?)
    {
        return Ok(false);
    }
    let address = record["address"].as_str().ok_or(INTERNAL)?;
    let result = terminal("kill", address).await?;
    Ok(exited(job, &result))
}

pub fn read_result(config: &Config, job: &Job) -> Result<Option<Result<Value>>> {
    let dir = job_dir(&config.home, &job.task, job.attempt, &job.id)?;
    match dir.join("failed").symlink_metadata() {
        Ok(meta)
            if meta.is_file()
                && meta.nlink() == 1
                && meta.mode() & 0o077 == 0
                && meta.uid() == unsafe { libc::getuid() } =>
        {
            return Ok(Some(Err(INTERNAL)));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
        _ => return Err(INTERNAL),
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("result.json"))
    {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::getuid() }
        || meta.mode() & 0o077 != 0
    {
        return Err(INTERNAL);
    }
    let mut bytes = Vec::new();
    if file.take(LIMIT + 1).read_to_end(&mut bytes)? > LIMIT as usize {
        return Ok(Some(Err(INTERNAL)));
    }
    Ok(Some(serde_json::from_slice(&bytes).map_err(|_| INTERNAL)))
}
