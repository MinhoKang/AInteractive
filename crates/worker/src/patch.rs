use crate::{READ, canonical, private, sources::Source};
use anyhow::{Context, Result, anyhow, bail, ensure};
use regex::Regex;
use rustix::fs::{Mode, OFlags, open, openat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env,
    fs::{self, File, Permissions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_EDITS: usize = 32;
const MAX_FILES: usize = 16;
const GIT_TIMEOUT: Duration = Duration::from_secs(15);

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

macro_rules! matches_pattern {
    ($pattern:literal, $value:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
        RE.is_match($value)
    }};
}

pub fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

pub fn sensitive(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
        || matches_pattern!(
            r"(?i)<[/!a-z][^>]*>|[a-z0-9_-]{43}|data:image|bearer\s+|(?:cookie|authorization|password|secret|token|api[_-]?key)\s*[:=]|(?:sk-|ghp_)[a-z0-9_-]{16,}|eyJ[a-z0-9_-]+\.[a-z0-9_-]+\.",
            s
        )
}

pub fn safe_string(s: &str, max_utf16: usize) -> bool {
    let trimmed = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    !trimmed.is_empty() && s.encode_utf16().count() <= max_utf16 && !sensitive(s)
}

pub fn valid_model_id(s: &str) -> bool {
    let trimmed = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    !trimmed.is_empty()
        && trimmed == s
        && s.encode_utf16().count() <= 128
        && !sensitive(s)
        && matches_pattern!(r"^[a-zA-Z0-9][a-zA-Z0-9._-]*$", s)
}

pub fn valid_gemini_model(s: &str) -> bool {
    valid_model_id(s) && s.to_ascii_lowercase().starts_with("gemini")
}

pub fn valid_codex_model(s: &str) -> bool {
    valid_model_id(s) && !s.to_ascii_lowercase().starts_with("gemini")
}

pub fn valid_effort(s: &str) -> bool {
    matches!(s, "none" | "minimal" | "low" | "medium" | "high" | "xhigh")
}

pub fn valid_ui_path(path: &str) -> bool {
    path.len() <= 512
        && matches_pattern!(
            r"^src/(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*\.(?:tsx?|jsx?|css|vue|svelte)$",
            path
        )
        && !matches_pattern!(
            r"(?i)(^|/)(node_modules|\.git|env|secrets?|credentials?|token|auth|password|config|key)([./]|$)",
            path
        )
}

pub fn valid_sha256(s: &str) -> bool {
    matches_pattern!(r"^[a-f0-9]{64}$", s)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditSpec {
    pub path: String,
    pub sha256: String,
    pub before: String,
    pub after: String,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum ProposalV2 {
    Structured {
        #[serde(default)]
        question: Option<String>,
        #[serde(default)]
        edits: Option<Vec<EditSpec>>,
        #[serde(default)]
        summary: Option<String>,
    },
    Single {
        path: String,
        sha256: String,
        before: String,
        after: String,
        #[serde(default)]
        summary: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct PlannedFile {
    pub path: String,
    pub before_hash: String,
    pub after_hash: String,
    pub updated: String,
}

#[derive(Debug)]
pub enum ValidatedProposal {
    Question(String),
    Edits {
        plans: Vec<PlannedFile>,
        summary: Option<String>,
    },
}

pub fn validate_v2(raw: &str, files: &[Source]) -> Result<ValidatedProposal> {
    let parsed: ProposalV2 = serde_json::from_str(raw.trim()).context("제안 JSON 형식 오류")?;
    match parsed {
        ProposalV2::Structured {
            question,
            edits,
            summary,
        } => {
            let question_clean = question.as_deref().map(|q| {
                q.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                    .to_owned()
            });
            let has_question = question_clean.as_ref().is_some_and(|q| !q.is_empty());
            let has_edits = edits.as_ref().is_some_and(|e| !e.is_empty());
            match (has_question, has_edits) {
                (true, false) => {
                    let clean = question_clean.unwrap();
                    ensure!(
                        (1..=2048).contains(&clean.encode_utf16().count()) && !sensitive(&clean),
                        "질문 형식 오류"
                    );
                    Ok(ValidatedProposal::Question(clean))
                }
                (false, true) => Ok(ValidatedProposal::Edits {
                    plans: build_plans(edits.as_deref().unwrap(), files)?,
                    summary,
                }),
                _ => bail!("제안 JSON 형식 오류"),
            }
        }
        ProposalV2::Single {
            path,
            sha256,
            before,
            after,
            summary,
        } => Ok(ValidatedProposal::Edits {
            plans: build_plans(
                &[EditSpec {
                    path,
                    sha256,
                    before,
                    after,
                }],
                files,
            )?,
            summary,
        }),
    }
}

fn build_plans(edits: &[EditSpec], files: &[Source]) -> Result<Vec<PlannedFile>> {
    ensure!(
        (1..=MAX_EDITS).contains(&edits.len()),
        "수정 항목 개수 오류"
    );
    let source_map: HashMap<&str, &Source> = files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut grouped: BTreeMap<&str, Vec<(&EditSpec, usize, usize)>> = BTreeMap::new();

    for edit in edits {
        ensure!(
            valid_ui_path(&edit.path) && valid_sha256(&edit.sha256),
            "허용되지 않는 수정 대상"
        );
        let source = source_map
            .get(edit.path.as_str())
            .copied()
            .filter(|f| f.sha256 == edit.sha256)
            .context("제안 원본 불일치")?;
        ensure!(
            [&edit.before, &edit.after]
                .iter()
                .all(|s| (1..=16384).contains(&s.encode_utf16().count()))
                && edit.before != edit.after
                && !edit.after.contains(['\0', '\u{fffd}']),
            "제안 원본 불일치"
        );
        let first = source.text.find(&edit.before).context("제안 원본 불일치")?;
        ensure!(
            source.text.rfind(&edit.before) == Some(first),
            "제안 원본 불일치"
        );
        grouped.entry(source.path.as_str()).or_default().push((
            edit,
            first,
            first + edit.before.len(),
        ));
    }

    ensure!(
        (1..=MAX_FILES).contains(&grouped.len()),
        "수정 파일 개수 초과"
    );

    let mut plans = Vec::with_capacity(grouped.len());
    for (path, mut spans) in grouped {
        let source = source_map[path];
        spans.sort_by_key(|&(_, start, end)| (start, end));
        for pair in spans.windows(2) {
            ensure!(pair[0].2 <= pair[1].1, "동일 파일 내 중복 또는 중첩 수정");
        }
        let mut updated = source.text.clone();
        for &(edit, start, end) in spans.iter().rev() {
            updated.replace_range(start..end, &edit.after);
        }
        ensure!(
            updated.len() as u64 <= MAX_FILE_BYTES && updated != source.text,
            "변경 결과 검증 실패"
        );
        let after_hash = digest(&updated);
        ensure!(after_hash != source.sha256, "변경 결과 검증 실패");
        plans.push(PlannedFile {
            path: path.to_owned(),
            before_hash: source.sha256.clone(),
            after_hash,
            updated,
        });
    }
    Ok(plans)
}

pub fn safe_summary(model_summary: Option<&str>, files: &[String]) -> String {
    if let Some(raw) = model_summary {
        let trimmed = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if safe_string(trimmed, 4000) {
            return trimmed.to_owned();
        }
    }
    if files.len() == 1 {
        let candidate = format!("{} 파일을 수정했습니다.", files[0]);
        if safe_string(&candidate, 4000) {
            return candidate;
        }
    }
    format!("선택한 UI 원본 {}개 파일을 수정했습니다.", files.len())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReceipt {
    pub path: String,
    pub before: String,
    pub after: String,
    #[serde(default)]
    pub written: bool,
    #[serde(default)]
    pub rolled_back: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub version: u8,
    pub root: String,
    pub status: String,
    pub files: Vec<FileReceipt>,
}

const RECEIPT_NAME: &str = "edits.json";

pub(super) fn exists_nofollow(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn read_private_file(path: &Path, max_bytes: u64) -> Result<String> {
    ensure!(canonical(path), "비공개 상태 경로 불일치");
    let file = File::from(open(path, READ, Mode::empty())?);
    let info = file.metadata()?;
    ensure!(
        info.is_file() && info.nlink() == 1 && info.len() <= max_bytes && private(&info),
        "잘못된 비공개 상태 파일"
    );
    let mut text = String::new();
    file.take(max_bytes + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= max_bytes, "비공개 상태 파일 크기 초과");
    Ok(text)
}

fn read_target_file(root: &Path, rel: &str) -> Result<(String, u32, u64, u64)> {
    ensure!(
        valid_ui_path(rel) && canonical(root),
        "허용되지 않는 대상 경로"
    );
    let mut walk = root.to_path_buf();
    for part in rel.split('/') {
        ensure!(
            !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"),
            "허용되지 않는 대상 경로"
        );
        walk.push(part);
        ensure!(
            !walk.symlink_metadata()?.is_symlink(),
            "심볼릭 링크 대상 거부"
        );
    }
    ensure!(canonical(&walk) && walk.starts_with(root), "경로 이탈 거부");
    let original = walk.symlink_metadata()?;
    ensure!(
        original.is_file() && original.nlink() == 1,
        "잘못된 대상 파일"
    );
    let file = File::from(open(&walk, READ, Mode::empty())?);
    let info = file.metadata()?;
    ensure!(
        info.is_file()
            && info.nlink() == 1
            && info.len() <= MAX_FILE_BYTES
            && info.dev() == original.dev()
            && info.ino() == original.ino()
            && canonical(&walk),
        "잘못된 대상 파일"
    );
    let (mode, dev, ino) = (info.mode() & 0o777, info.dev(), info.ino());
    let mut text = String::new();
    file.take(MAX_FILE_BYTES + 1).read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= MAX_FILE_BYTES && !text.contains(['\0', '\u{fffd}']),
        "대상 파일 내용 오류"
    );
    Ok((text, mode, dev, ino))
}

fn parse_round_number(dir_path: &Path) -> Option<usize> {
    let rest = dir_path.file_name()?.to_str()?.strip_prefix("round-")?;
    if rest.is_empty()
        || (rest.len() > 1 && rest.starts_with('0'))
        || !rest.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let n = rest.parse::<usize>().ok()?;
    (1..=100).contains(&n).then_some(n)
}

pub(super) fn check_private_dir(path: &Path) -> Result<()> {
    ensure!(canonical(path), "회차 디렉터리 경로 불일치");
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir() && private(&meta), "비공개 디렉터리 확인 실패");
    Ok(())
}

/// 이전 회차에서 이 작업이 직접 수정한 파일의 최신 사후 해시(post-hash)를 수집한다.
pub fn prior_edits(worker_dir: &Path, root: &Path) -> Result<HashMap<String, String>> {
    ensure!(canonical(worker_dir) && canonical(root), "경로 확인 실패");
    ensure!(
        !exists_nofollow(&worker_dir.join(RECEIPT_NAME))?,
        "이미 실행 기록이 존재합니다"
    );

    let Some(round) = parse_round_number(worker_dir) else {
        return Ok(HashMap::new());
    };
    let Some(task_dir) = worker_dir.parent() else {
        return Ok(HashMap::new());
    };

    let mut prior_dirs = Vec::with_capacity(round);
    prior_dirs.push(task_dir.to_path_buf());
    for k in 1..round {
        prior_dirs.push(task_dir.join(format!("round-{k}")));
    }

    let root_str = root.to_str().context("프로젝트 경로 인코딩 오류")?;
    let mut post_hashes = HashMap::new();
    let mut parent_checked = false;

    for dir in prior_dirs {
        let receipt_path = dir.join(RECEIPT_NAME);
        if !exists_nofollow(&receipt_path)? {
            continue;
        }
        if !parent_checked {
            check_private_dir(task_dir)?;
            parent_checked = true;
        }
        check_private_dir(&dir)?;
        let raw = read_private_file(&receipt_path, MAX_FILE_BYTES)?;
        let receipt: Receipt = serde_json::from_str(&raw).context("이전 수정 기록 형식 오류")?;
        ensure!(
            receipt.version == 1 && receipt.root == root_str,
            "이전 수정 기록 경로 불일치"
        );
        match receipt.status.as_str() {
            "completed" => {
                for entry in receipt.files {
                    ensure!(
                        entry.written
                            && valid_ui_path(&entry.path)
                            && valid_sha256(&entry.before)
                            && valid_sha256(&entry.after)
                            && entry.before != entry.after,
                        "이전 수정 기록 항목 오류"
                    );
                    post_hashes.insert(entry.path, entry.after);
                }
            }
            "rolled_back" => {}
            _ => bail!("미복구 부분 실패 기록이 남아 있어 재작업을 중단합니다"),
        }
    }
    Ok(post_hashes)
}

fn installation() -> Result<PathBuf> {
    let executable = env::current_exe()?.canonicalize()?;
    let installed = executable.ancestors().nth(3).filter(|base| {
        ["debug", "release"]
            .iter()
            .any(|profile| executable == base.join("target").join(profile).join("ai-worker"))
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

pub(super) fn is_nongit_fixture(root: &Path) -> Result<bool> {
    let base = installation()?;
    let fixtures = base.join("fixtures");
    Ok(["project-a", "project-b"]
        .iter()
        .any(|name| root == fixtures.join(name))
        && !exists_nofollow(&base.join(".git"))?
        && !exists_nofollow(&fixtures.join(".git"))?
        && !exists_nofollow(&root.join(".git"))?)
}

pub(super) fn run_git_cmd(root: &Path, args: &[&str]) -> Result<(bool, String)> {
    let deadline = Instant::now() + GIT_TIMEOUT;
    let path_env = env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    let mut child = Command::new("git")
        .env_clear()
        .env("PATH", path_env)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["--no-pager", "-C"])
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().context("git stdout")?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let res = stdout
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = tx.send(res);
    });
    let outcome = (|| -> Result<(bool, String)> {
        let bytes = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))??;
        ensure!(bytes.len() as u64 <= MAX_FILE_BYTES, "git 출력 초과");
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Ok((status.success(), String::from_utf8(bytes)?));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(anyhow!("git 시간 초과"))
    })();
    if outcome.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    outcome
}

fn baseline(root: &Path, path: &str, text: &str) -> Result<()> {
    if is_nongit_fixture(root)? {
        return Ok(());
    }
    for revision in ["HEAD", ""] {
        let spec = format!("{revision}:./{path}");
        let (ok, output) = run_git_cmd(root, &["show", "--no-textconv", &spec])?;
        ensure!(
            ok && output == text,
            "기존 미커밋 변경이 있는 대상 파일입니다"
        );
    }
    Ok(())
}

pub(super) fn diff_check(root: &Path, files: &[String]) -> Value {
    if is_nongit_fixture(root).unwrap_or(false) {
        return json!({
            "status": "skipped",
            "name": "변경 diff 검사 | Git 저장소가 아니어 생략"
        });
    }
    let mut args = vec!["diff", "--check", "--"];
    args.extend(files.iter().map(String::as_str));
    match run_git_cmd(root, &args) {
        Ok((true, _)) => json!({
            "status": "passed",
            "name": "변경 diff 검사 | git diff --check 통과"
        }),
        Ok((false, _)) => json!({
            "status": "failed",
            "name": "변경 diff 검사 | git diff --check 오류 감지"
        }),
        Err(_) => json!({
            "status": "skipped",
            "name": "변경 diff 검사 | Git 실행 불가로 생략"
        }),
    }
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn create(dir: &Path, prefix: &str, bytes: &[u8], mode: u32) -> Result<Self> {
        ensure!(canonical(dir), "임시 파일 디렉터리 경로 불일치");
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for _ in 0..32 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("{prefix}{pid}-{nanos}-{seq}.tmp"));
            match open(
                &path,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            ) {
                Ok(fd) => {
                    let guard = Self { path, armed: true };
                    let mut file = File::from(fd);
                    file.write_all(bytes)?;
                    file.set_permissions(Permissions::from_mode(mode))?;
                    file.sync_all()?;
                    return Ok(guard);
                }
                Err(e) if e == rustix::io::Errno::EXIST => continue,
                Err(e) => return Err(e.into()),
            }
        }
        bail!("임시 파일 생성 실패")
    }

    fn persist(mut self, target: &Path) -> Result<()> {
        fs::rename(&self.path, target)?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn write_receipt_initial(worker_dir: &Path, receipt: &Receipt) -> Result<()> {
    let dir_fd = File::from(open(
        worker_dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let fd = openat(
        &dir_fd,
        RECEIPT_NAME,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    let mut file = File::from(fd);
    file.write_all(serde_json::to_string(receipt)?.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

fn update_receipt_atomic(worker_dir: &Path, receipt: &Receipt) -> Result<()> {
    let bytes = serde_json::to_string(receipt)?.into_bytes();
    TempFileGuard::create(worker_dir, ".edits-", &bytes, 0o600)?
        .persist(&worker_dir.join(RECEIPT_NAME))
}

struct StagedFile {
    plan: PlannedFile,
    target_path: PathBuf,
    original_text: String,
    mode: u32,
    dev: u64,
    ino: u64,
    tmp: Option<TempFileGuard>,
}

pub struct Applied {
    pub files: Vec<String>,
    pub checks: Vec<Value>,
}

fn rollback_written(root: &Path, staged: &[StagedFile], receipt: &mut Receipt) -> bool {
    let mut all_restored = true;
    for (idx, item) in staged.iter().enumerate() {
        if !receipt.files[idx].written {
            continue;
        }
        let restored = (|| -> Result<()> {
            let (cur_text, cur_mode, _, _) = read_target_file(root, &item.plan.path)?;
            ensure!(
                digest(&cur_text) == item.plan.after_hash && cur_mode == item.mode,
                "롤백 전 외부 변경 감지"
            );
            let parent = item.target_path.parent().context("상위 경로 없음")?;
            TempFileGuard::create(
                parent,
                ".ai-rollback-",
                item.original_text.as_bytes(),
                item.mode,
            )?
            .persist(&item.target_path)?;
            let (restored_text, _, _, _) = read_target_file(root, &item.plan.path)?;
            ensure!(
                digest(&restored_text) == item.plan.before_hash,
                "롤백 사후 해시 불일치"
            );
            Ok(())
        })();
        if restored.is_ok() {
            receipt.files[idx].rolled_back = true;
        } else {
            all_restored = false;
        }
    }
    all_restored
}

pub fn apply_v2(
    worker_dir: &Path,
    root: &Path,
    prior: &HashMap<String, String>,
    plans: Vec<PlannedFile>,
) -> Result<Applied> {
    apply_v2_inner(worker_dir, root, prior, plans, |_, _| Ok(()))
}

fn apply_v2_inner<F>(
    worker_dir: &Path,
    root: &Path,
    prior: &HashMap<String, String>,
    plans: Vec<PlannedFile>,
    mut before_persist: F,
) -> Result<Applied>
where
    F: FnMut(usize, &PlannedFile) -> Result<()>,
{
    ensure!(
        canonical(worker_dir) && canonical(root) && !plans.is_empty(),
        "적용 조건 불일치"
    );
    let root_str = root
        .to_str()
        .context("프로젝트 경로 인코딩 오류")?
        .to_owned();
    ensure!(
        !exists_nofollow(&worker_dir.join(RECEIPT_NAME))?,
        "이미 실행 기록이 존재합니다"
    );

    let mut staged = Vec::with_capacity(plans.len());
    let mut seen_paths = HashSet::with_capacity(plans.len());

    for plan in plans {
        ensure!(seen_paths.insert(plan.path.clone()), "중복 대상 경로");
        let (live_text, mode, dev, ino) = read_target_file(root, &plan.path)?;
        let live_hash = digest(&live_text);
        ensure!(live_hash == plan.before_hash, "동시 변경 감지");
        if let Some(expected_post) = prior.get(&plan.path) {
            ensure!(
                live_hash == *expected_post,
                "이전 수정 파일의 외부 변경이 감지됐습니다"
            );
        } else {
            baseline(root, &plan.path, &live_text)?;
        }
        let target_path = root.join(&plan.path);
        let parent = target_path.parent().context("상위 경로 없음")?;
        let tmp = TempFileGuard::create(parent, ".ai-worker-", plan.updated.as_bytes(), mode)?;
        staged.push(StagedFile {
            plan,
            target_path,
            original_text: live_text,
            mode,
            dev,
            ino,
            tmp: Some(tmp),
        });
    }

    let mut receipt = Receipt {
        version: 1,
        root: root_str,
        status: "applying".to_owned(),
        files: staged
            .iter()
            .map(|s| FileReceipt {
                path: s.plan.path.clone(),
                before: s.plan.before_hash.clone(),
                after: s.plan.after_hash.clone(),
                written: false,
                rolled_back: false,
            })
            .collect(),
    };
    write_receipt_initial(worker_dir, &receipt)?;

    let persist_result: Result<()> = (|| {
        for (idx, item) in staged.iter_mut().enumerate() {
            before_persist(idx, &item.plan)?;
            let (live_text, cur_mode, cur_dev, cur_ino) = read_target_file(root, &item.plan.path)?;
            ensure!(
                cur_mode == item.mode
                    && cur_dev == item.dev
                    && cur_ino == item.ino
                    && digest(&live_text) == item.plan.before_hash,
                "적용 직전 동시 변경 감지"
            );
            item.tmp
                .take()
                .context("스테이징 파일 누락")?
                .persist(&item.target_path)?;
            receipt.files[idx].written = true;
        }
        for item in &staged {
            let (disk_text, disk_mode, _, _) = read_target_file(root, &item.plan.path)?;
            ensure!(
                disk_mode == item.mode && digest(&disk_text) == item.plan.after_hash,
                "적용 후 해시 검증 실패"
            );
        }
        Ok(())
    })();

    if let Err(err) = persist_result {
        for item in &mut staged {
            item.tmp.take();
        }
        let any_written = receipt.files.iter().any(|f| f.written);
        let restored = !any_written || rollback_written(root, &staged, &mut receipt);
        receipt.status = if restored {
            "rolled_back".to_owned()
        } else {
            "partial_failed".to_owned()
        };
        let _ = update_receipt_atomic(worker_dir, &receipt);
        return Err(err);
    }

    receipt.status = "completed".to_owned();
    update_receipt_atomic(worker_dir, &receipt)?;

    let files: Vec<String> = staged.into_iter().map(|s| s.plan.path).collect();
    let count = files.len();
    let checks = vec![
        json!({
            "status": "passed",
            "name": format!("원본 해시·격리 검증 | 대상 {count}개 파일 일치")
        }),
        json!({
            "status": "passed",
            "name": format!("적용 후 해시 검증 | 변경 {count}개 파일 검증 완료")
        }),
        diff_check(root, &files),
    ];
    Ok(Applied { files, checks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn git_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src/ui")).unwrap();
        fs::write(
            root.join("src/ui/Panel.tsx"),
            "const a = 1;\nconst b = 2;\n",
        )
        .unwrap();
        fs::write(root.join("src/ui/Panel.css"), ".panel { color: red; }\n").unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test"],
            vec!["add", "."],
            vec!["commit", "-q", "-m", "init"],
        ] {
            assert!(
                Command::new("git")
                    .current_dir(root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        dir
    }

    fn make_private_dir(path: &Path) {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn validates_multi_file_and_multi_edit_proposals_and_rejects_overlaps() {
        let tsx = "const a = 1;\nconst b = 2;\n";
        let css = ".panel { color: red; }\n";
        let sources = vec![
            Source {
                path: "src/ui/Panel.tsx".into(),
                text: tsx.into(),
                sha256: digest(tsx),
            },
            Source {
                path: "src/ui/Panel.css".into(),
                text: css.into(),
                sha256: digest(css),
            },
        ];

        let ok = json!({
            "edits": [
                {"path": "src/ui/Panel.tsx", "sha256": digest(tsx), "before": "const a = 1;", "after": "const a = 10;"},
                {"path": "src/ui/Panel.tsx", "sha256": digest(tsx), "before": "const b = 2;", "after": "const b = 20;"},
                {"path": "src/ui/Panel.css", "sha256": digest(css), "before": "red", "after": "blue"}
            ],
            "summary": "패널 값과 색상을 수정했습니다."
        });
        let ValidatedProposal::Edits { plans, summary } =
            validate_v2(&ok.to_string(), &sources).unwrap()
        else {
            panic!("expected edits");
        };
        assert_eq!(plans.len(), 2);
        assert_eq!(summary.as_deref(), Some("패널 값과 색상을 수정했습니다."));
        assert_eq!(plans[0].updated, ".panel { color: blue; }\n");
        assert_eq!(plans[1].updated, "const a = 10;\nconst b = 20;\n");

        let overlap = json!({
            "edits": [
                {"path": "src/ui/Panel.tsx", "sha256": digest(tsx), "before": "const a = 1;", "after": "const a = 3;"},
                {"path": "src/ui/Panel.tsx", "sha256": digest(tsx), "before": "a = 1", "after": "a = 4"}
            ]
        });
        assert!(validate_v2(&overlap.to_string(), &sources).is_err());

        // structured_output에서 질문과 함께 summary가 포함되는 경우 허용, 질문+수정 동시 포함 거부
        let q_with_summary = json!({
            "question": "어느 색상을 원하시나요?",
            "summary": "추가 확인이 필요합니다."
        });
        assert!(matches!(
            validate_v2(&q_with_summary.to_string(), &sources).unwrap(),
            ValidatedProposal::Question(q) if q == "어느 색상을 원하시나요?"
        ));
        let ambiguous = json!({
            "question": "확인?",
            "edits": [{"path": "src/ui/Panel.css", "sha256": digest(css), "before": "red", "after": "blue"}]
        });
        assert!(validate_v2(&ambiguous.to_string(), &sources).is_err());

        for bad_path in [
            "../outside.tsx",
            "package.json",
            "src/secrets.tsx",
            "src/ui/Panel.rs",
        ] {
            assert!(!valid_ui_path(bad_path), "{bad_path}");
        }
        assert!(valid_gemini_model("gemini-4-neon-high"));
        assert!(!valid_gemini_model("gpt-5.3-codex"));
        assert!(valid_codex_model("gpt-5.3-codex"));
        assert!(!valid_codex_model("gemini-4-neon-high"));
    }

    #[test]
    fn partial_failure_records_rollback_and_blocks_rework_when_unrecovered() {
        let repo = git_repo();
        let root = repo.path().canonicalize().unwrap();
        let task = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let task_dir = task.path().canonicalize().unwrap();
        fs::set_permissions(&task_dir, Permissions::from_mode(0o700)).unwrap();

        let css_orig = fs::read_to_string(root.join("src/ui/Panel.css")).unwrap();
        let tsx_orig = fs::read_to_string(root.join("src/ui/Panel.tsx")).unwrap();
        let plans = vec![
            PlannedFile {
                path: "src/ui/Panel.css".into(),
                before_hash: digest(&css_orig),
                after_hash: digest(".panel { color: green; }\n"),
                updated: ".panel { color: green; }\n".into(),
            },
            PlannedFile {
                path: "src/ui/Panel.tsx".into(),
                before_hash: digest(&tsx_orig),
                after_hash: digest("const a = 9;\nconst b = 2;\n"),
                updated: "const a = 9;\nconst b = 2;\n".into(),
            },
        ];

        let r0 = task_dir.join("case-rollback");
        make_private_dir(&r0);
        assert!(
            apply_v2_inner(&r0, &root, &HashMap::new(), plans.clone(), |idx, _| {
                if idx == 1 {
                    bail!("simulated second file failure");
                }
                Ok(())
            })
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(root.join("src/ui/Panel.css")).unwrap(),
            css_orig
        );
        assert_eq!(
            fs::read_to_string(root.join("src/ui/Panel.tsx")).unwrap(),
            tsx_orig
        );
        let rec: Receipt =
            serde_json::from_str(&fs::read_to_string(r0.join(RECEIPT_NAME)).unwrap()).unwrap();
        assert_eq!(rec.status, "rolled_back");
        assert!(rec.files[0].written && rec.files[0].rolled_back);
        assert!(!rec.files[1].written);

        let r_partial = task_dir.join("case-partial");
        make_private_dir(&r_partial);
        assert!(
            apply_v2_inner(&r_partial, &root, &HashMap::new(), plans, |idx, _| {
                if idx == 1 {
                    fs::write(root.join("src/ui/Panel.css"), "external edit\n").unwrap();
                    bail!("simulated failure after external change");
                }
                Ok(())
            })
            .is_err()
        );
        let rec: Receipt =
            serde_json::from_str(&fs::read_to_string(r_partial.join(RECEIPT_NAME)).unwrap())
                .unwrap();
        assert_eq!(rec.status, "partial_failed");
        assert!(rec.files[0].written && !rec.files[0].rolled_back);

        let next_round = r_partial.join("round-1");
        make_private_dir(&next_round);
        assert!(prior_edits(&next_round, &root).is_err());
    }

    #[test]
    fn diff_check_detects_clean_and_broken_diffs_on_changed_files() {
        let repo = git_repo();
        let root = repo.path().canonicalize().unwrap();
        let files = vec!["src/ui/Panel.css".to_owned()];

        fs::write(root.join("src/ui/Panel.css"), ".panel { color: blue; }\n").unwrap();
        assert_eq!(diff_check(&root, &files)["status"], "passed");

        fs::write(
            root.join("src/ui/Panel.css"),
            ".panel { color: blue; }   \n",
        )
        .unwrap();
        assert_eq!(diff_check(&root, &files)["status"], "failed");
    }

    #[test]
    fn rejects_symlink_target_and_sanitizes_sensitive_summary() {
        let repo = git_repo();
        let root = repo.path().canonicalize().unwrap();
        let target = root.join("src/ui/Panel.tsx");
        let real = root.join("src/ui/Real.tsx");
        fs::rename(&target, &real).unwrap();
        symlink(&real, &target).unwrap();
        assert!(read_target_file(&root, "src/ui/Panel.tsx").is_err());

        let files = vec!["src/ui/Panel.tsx".to_owned()];
        assert_eq!(
            safe_summary(Some("<div>token=secret123</div>"), &files),
            "src/ui/Panel.tsx 파일을 수정했습니다."
        );
        assert_eq!(
            safe_summary(Some("정상적인 한국어 요약"), &files),
            "정상적인 한국어 요약"
        );
    }
}
