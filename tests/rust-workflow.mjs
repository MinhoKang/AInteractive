// 격리된 일회용 Git 저장소에서 ai-server + ai CLI + ai-worker + ai-catalog v3와 기존 v2 흐름을 검증한다.
// 가짜 agy는 파일을 절대 쓰지 않고 빈 격리 임시 디렉터리에서 stdin 원본만 읽어 structured_output을 반환한다.
// 실제 파일 쓰기는 Rust ai-worker(patch::apply_v2)가 수행하며, 레거시 ai apply 차단을 검증한다.
// 실행: node tests/rust-workflow.mjs
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { once } from "node:events";
import { DatabaseSync } from "node:sqlite";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { request as httpRequest } from "node:http";
import { createServer } from "node:net";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const repo = resolve(import.meta.dirname, "..");
const serverBin = join(repo, "target/debug/ai-server");
const cliBin = join(repo, "target/debug/ai");
const workerBin = join(repo, "target/debug/ai-worker");
const catalogBin = join(repo, "target/debug/ai-catalog");

const webPort = Number(process.env.AINTERACTIVE_WEB_PORT ?? 4820);
const apiPort = Number(process.env.AINTERACTIVE_PORT ?? 4821);
const devPort = 4822;
const host = "127.0.0.1";
const webOrigin = "http://localhost:" + webPort;

assert.equal(new Set([webPort, apiPort, devPort]).size, 3, "테스트 포트 중복");
for (const port of [webPort, apiPort, devPort]) {
  assert(
    Number.isInteger(port) &&
      port >= 1024 &&
      port <= 65535 &&
      (port < 4310 || port > 4313),
    "테스트 전용 포트를 지정하세요.",
  );
}
for (const file of [serverBin, cliBin, workerBin, catalogBin]) {
  assert(existsSync(file), "빌드 산출물이 없습니다. " + file);
}
for (const [port, address] of [
  [webPort, host],
  [webPort, "::1"],
  [apiPort, host],
]) {
  const probe = createServer().listen(port, address);
  await once(probe, "listening");
  await new Promise((done) => probe.close(done));
}

const base = join(repo, ".ainteractive");
mkdirSync(base, { recursive: true, mode: 0o700 });
assert.equal(realpathSync(base), base);
const home = mkdtempSync(join(base, "rust-workflow-"));
const jobsDir = join(home, "hc-jobs");
const bin = join(home, "bin");
const workRepo = join(home, "repo");

await using cleanup = new AsyncDisposableStack();
cleanup.defer(() => {
  if (existsSync(jobsDir)) {
    for (const file of readdirSync(jobsDir)) {
      if (!file.endsWith(".pid")) continue;
      if (existsSync(join(jobsDir, file.replace(/\.pid$/, ".done")))) continue;
      const pid = Number(readFileSync(join(jobsDir, file), "utf8").trim());
      if (Number.isInteger(pid) && pid > 1) {
        try {
          process.kill(pid, "SIGTERM");
        } catch {
          // 이미 종료된 자식 프로세스 무시
        }
      }
    }
  }
  rmSync(home, { recursive: true, force: true });
});

mkdirSync(jobsDir, { mode: 0o700 });
mkdirSync(bin, { mode: 0o700 });
mkdirSync(join(workRepo, "src"), { recursive: true, mode: 0o700 });
writeFileSync(join(home, "package.json"), '{"type":"module"}\n', {
  mode: 0o600,
});

const gitEnv = {
  HOME: home,
  TMPDIR: home,
  PATH: "/usr/bin:/bin",
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_SYSTEM: "/dev/null",
};
const git = (...args) =>
  execFileSync("/usr/bin/git", args, {
    cwd: workRepo,
    env: gitEnv,
    encoding: "utf8",
  });

const sendButtonFile = join(workRepo, "src/SendButton.tsx");
writeFileSync(
  join(workRepo, "package.json"),
  '{"name":"disposable-workflow-fixture","private":true}\n',
  { mode: 0o600 },
);
writeFileSync(
  sendButtonFile,
  [
    "export function SendButton({ count }: { count: number }) {",
    "  const disabled = false;",
    "  return <button disabled={disabled}>보내기</button>;",
    "}",
    "",
  ].join("\n"),
  { mode: 0o600 },
);
writeFileSync(
  join(workRepo, "src/LegacyButton.tsx"),
  readFileSync(sendButtonFile, "utf8").replace("SendButton", "LegacyButton"),
  { mode: 0o600 },
);
git("init", "-q");
git("config", "user.name", "AInteractive Test");
git("config", "user.email", "test@example.invalid");
git("add", "-A");
git("commit", "-q", "-m", "initial fixture");

const canonicalRepo = realpathSync(workRepo);

writeFileSync(
  join(bin, "git"),
  '#!/bin/sh\nGIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null exec /usr/bin/git "$@"\n',
  { mode: 0o700 },
);

writeFileSync(
  join(bin, "codex"),
  `#!${process.execPath}
import assert from "node:assert/strict";
import { readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const home = ${JSON.stringify(home)};
const cliBin = ${JSON.stringify(cliBin)};
const args = process.argv.slice(2);
if (args.join(" ") === "queue --help") process.exit(0);
if (args[0] !== "queue") process.exit(1);

assert.equal(process.env.HOME, home);
assert.equal(process.env.AINTERACTIVE_HOME, home);
const expected = JSON.parse(readFileSync(join(home, "expected.json"), "utf8"));
const message = args[4];
assert.deepEqual(args, [
  "queue",
  "--thread",
  expected.threadId,
  "--message",
  message,
  "--resume",
]);
const commands = message.split("\\n").filter((line) => line.startsWith("["));
assert([1, 2].includes(commands.length));
const argv = JSON.parse(commands[0]);
const ref = argv.at(-1);
assert.deepEqual(argv, [
  "/usr/bin/env",
  "AINTERACTIVE_HOME=" + home,
  cliBin,
  argv[3],
  ref,
]);
assert(["claim", "status"].includes(argv[3]));
if (commands.length === 2) {
  assert.equal(argv[3], "status");
  const answer = JSON.parse(commands[1]);
  assert.deepEqual(answer.slice(0, 5), [...argv.slice(0, 3), "answer", ref]);
  assert.equal(answer.length, 6);
}
const authFile = join(home, "tasks", ref, "auth.json");
assert.equal(statSync(authFile).mode & 0o777, 0o600);
const auth = JSON.parse(readFileSync(authFile, "utf8"));
assert(!message.includes(auth.token));
const notice = commands.length === 2 ? "question" : "final";
const kind = argv[3] === "claim" ? "dispatched" : notice;
writeFileSync(join(home, kind + "-" + ref + ".json"), JSON.stringify({ ref, commands }), {
  mode: 0o600,
});
`,
  { mode: 0o700 },
);

const hcRunner = join(home, "hc-runner.mjs");
writeFileSync(
  hcRunner,
  `import { spawn } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";

const jobsDir = ${JSON.stringify(jobsDir)};
const [name, cwd, exe, ...workerArgs] = process.argv.slice(2);
const child = spawn(exe, workerArgs, {
  cwd,
  env: process.env,
  stdio: ["ignore", "pipe", "pipe"],
});
writeFileSync(join(jobsDir, name + ".pid"), String(child.pid), { mode: 0o600 });
let output = "";
child.stdout.setEncoding("utf8").on("data", (chunk) => (output += chunk));
child.stderr.setEncoding("utf8").on("data", (chunk) => (output += chunk));
child.on("close", (code, signal) => {
  writeFileSync(join(jobsDir, name + ".log"), output, { mode: 0o600 });
  writeFileSync(
    join(jobsDir, name + ".done"),
    JSON.stringify({ code, signal }),
    { mode: 0o600 },
  );
});
`,
  { mode: 0o600 },
);

writeFileSync(
  join(bin, "hc"),
  `#!${process.execPath}
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { appendFileSync, existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const home = ${JSON.stringify(home)};
const jobsDir = ${JSON.stringify(jobsDir)};
const workerBin = ${JSON.stringify(workerBin)};
const expectedRepo = ${JSON.stringify(canonicalRepo)};
const runner = ${JSON.stringify(hcRunner)};
const args = process.argv.slice(2);

if (args.join(" ") === "ls --json") {
  process.stdout.write("[]\\n");
  process.exit(0);
}
if (args[0] === "run") {
  const sep = args.indexOf("--");
  assert(sep > 0, "hc run -- 구분자 누락");
  const flags = args.slice(1, sep);
  const cmd = args.slice(sep + 1);
  const flag = (key) => {
    const i = flags.indexOf(key);
    assert(i >= 0 && i + 1 < flags.length, "hc run 옵션 누락: " + key);
    return flags[i + 1];
  };
  const name = flag("--name");
  const cwd = flag("--cwd");
  assert.equal(cwd, expectedRepo);
  assert.equal(cmd[0], workerBin);
  assert.equal(cmd.length, 3);
  assert.equal(cmd[2], expectedRepo);
  assert.deepEqual(flags, ["--bg", "--outlive-parent", "--no-notify", "--name", name, "--cwd", cwd]);
  assert.match(name, /^[a-zA-Z0-9-]+$/);
  assert(cmd[1].startsWith(join(home, "tasks") + "/"));
  assert.equal(process.env.HOME, home);
  assert.equal(process.env.AINTERACTIVE_HOME, home);
  appendFileSync(
    join(home, "hc-log.jsonl"),
    JSON.stringify({ name, cwd, dir: cmd[1] }) + "\\n",
    { mode: 0o600 },
  );
  spawn(process.execPath, [runner, name, cwd, ...cmd], {
    detached: true,
    stdio: "ignore",
    env: process.env,
  }).unref();
  process.stdout.write(name + "\\n");
  process.exit(0);
}
if (args[0] === "wait") {
  const ti = args.indexOf("--timeout");
  const timeoutSec = ti >= 0 ? Number(args[ti + 1]) || 25 : 25;
  const name = args.at(-1);
  const donePath = join(jobsDir, name + ".done");
  const deadline = Date.now() + timeoutSec * 1000;
  while (!existsSync(donePath) && Date.now() < deadline) await sleep(25);
  const logPath = join(jobsDir, name + ".log");
  if (existsSync(logPath)) process.stdout.write(readFileSync(logPath, "utf8"));
  process.exit(existsSync(donePath) ? 0 : 1);
}
process.exit(1);
`,
  { mode: 0o700 },
);

// 가짜 agy는 파일을 절대 쓰지 않는다. 빈 격리 임시 cwd와 stdin 원본을 검증하고 structured_output JSON만 출력한다.
writeFileSync(
  join(bin, "agy"),
  `#!${process.execPath}
import assert from "node:assert/strict";
import { readdirSync, realpathSync, statSync } from "node:fs";
import { dirname } from "node:path";

const home = ${JSON.stringify(home)};
const expectedRepo = ${JSON.stringify(canonicalRepo)};
assert.equal(process.env.HOME, home);

const args = process.argv.slice(2);
if (args[0] === "models") {
  process.stdout.write(
    "gemini-4-neon-high\\tGemini Neon (High)\\n" +
      "gemini-4-neon-medium\\tGemini Neon (Medium)\\n" +
      "claude-ignored\\tClaude Ignored\\n",
  );
  process.exit(0);
}
if (args[0] === "usage") {
  process.stdout.write(
    JSON.stringify({
      command: {
        data: {
          groups: [
            {
              name: "Gemini Models",
              buckets: [
                {
                  id: "5h",
                  remaining_fraction: 0.8,
                  reset_time: "2026-12-23T18:00:00Z",
                },
                {
                  id: "week",
                  remaining_fraction: 0.65,
                  reset_time: "2026-12-30T00:00:00Z",
                },
              ],
            },
          ],
        },
      },
    }) + "\\n",
  );
  process.exit(0);
}

// crates/worker/src/gemini.rs 격리 계약 검증: 빈 비공개 임시 디렉터리 + stream-json 헤드리스 플래그(-p 없음)
const cwd = realpathSync(process.cwd());
assert.notEqual(cwd, expectedRepo);
assert.equal(dirname(cwd), home);
assert.equal(statSync(cwd).mode & 0o777, 0o700);
assert.deepEqual(readdirSync(cwd), []);

const flag = (name) => {
  const i = args.indexOf(name);
  assert(i >= 0 && i + 1 < args.length, "필수 agy 옵션 누락: " + name);
  return args[i + 1];
};
assert.equal(flag("--input-format"), "stream-json");
assert.equal(flag("--output-format"), "stream-json");
assert.equal(flag("--model"), "gemini-4-neon-high");
assert(args.includes("--sandbox"));
assert(args.includes("--disable-slash-commands"));
assert(args.includes("--settings"));
assert(args.includes("--json-schema"));
assert(
  !args.some((a) => ["-p", "--print", "--prompt"].includes(a)),
  "stream-json 모드에서는 -p/--print/--prompt를 전달하면 안 됩니다.",
);

const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
const lines = Buffer.concat(chunks)
  .toString("utf8")
  .split("\\n")
  .filter((line) => line.length > 0);
assert.equal(lines.length, 1, "stdin은 단일 NDJSON 줄이어야 합니다.");
const userEvent = JSON.parse(lines[0]);
assert.equal(userEvent.event, "user");
assert.equal(typeof userEvent.message?.content, "string");
const sources = JSON.parse(
  userEvent.message.content.trimEnd().split("\\n").at(-1),
);
const content = userEvent.message.content;
const payload = JSON.parse(content.split("\\n").find((line) => line.startsWith("{")));
const v3 = Boolean(payload.role);
const path = v3 ? "src/SendButton.tsx" : "src/LegacyButton.tsx";
const target = sources.find((file) => file.path === path);
assert(target);
const initial = "const disabled = false;";
// 첫 편집은 조건과 공백 검사 모두 틀려서 반드시 재작업해야 한다.
const partial = "const disabled = count < 0; ";
const fixed = "const disabled = count === 0;";
const schema = JSON.parse(flag("--json-schema")).properties;
const tasks = (instruction) => ({ tasks: [{ instruction, files: [path] }] });
let output;
if (payload.role === "lead") {
  assert(schema.tasks && schema.question && schema.checks && !schema.edits);
  assert.equal(payload.resource.ready, true);
  assert.equal(payload.maxWorkers, 1);
  assert.equal(payload.catalog.agents.find((a) => a.agent === "gemini").remaining, 65);
  if (content.includes("AINTERACTIVE_LEAD_PLAN")) {
    assert(target.text.includes(initial));
    output = payload.clarification
      ? tasks("선택 개수 조건을 추가하세요.")
      : { question: "선택이 없을 때만 비활성화할까요?" };
  } else {
    assert(content.includes("AINTERACTIVE_LEAD_REVIEW"));
    const correction = target.text.includes(partial);
    assert.deepEqual(payload.failedFiles, correction ? [path] : []);
    assert.equal(payload.workerChecks.length, correction ? 1 : 2);
    assert(payload.workerChecks.every((batch) => batch.files.includes(path)));
    assert(payload.workerChecks[0].checks.some((check) => check.status === "failed"));
    if (!correction) assert(payload.workerChecks[1].checks.every((check) => check.status === "passed"));
    assert(payload.diff.includes("-  " + initial));
    assert(payload.diff.includes("+  " + (target.text.includes(partial) ? partial : fixed)));
    assert(payload.checks.some((check) => check.name.includes("git diff --check")));
    assert.equal(payload.checks.some((check) => check.status === "failed"), correction);
    output = target.text.includes(partial)
      ? tasks("0개일 때 비활성화하도록 고치세요.")
      : {
          summary: "선택이 없을 때만 보내기 버튼이 비활성화됩니다.",
          checks: [{ name: "선택 조건 | false에서 count === 0으로 변경", status: "passed" }],
        };
  }
} else {
  assert(schema.edits && !schema.tasks);
  if (v3) {
    assert.equal(payload.role, "worker");
    if (target.text.includes(initial)) await new Promise((done) => setTimeout(done, 1500));
    assert.deepEqual(sources.map((s) => s.path), [path]);
    assert.deepEqual(payload.files, [path]);
    assert.equal(payload.clarification, "네, 0개일 때만요.");
    assert.equal(payload.instruction, target.text.includes(partial)
      ? "0개일 때 비활성화하도록 고치세요." : "선택 개수 조건을 추가하세요.");
  }
  output = {
    edits: [{
      path,
      sha256: target.sha256,
      before: target.text.includes(partial) ? partial : initial,
      after: v3 && target.text.includes(initial) ? partial : fixed,
    }],
    summary: "선택 전에는 보내기 버튼을 비활성화하도록 수정했습니다.",
  };
}

process.stdout.write(
  JSON.stringify({
    event: "init",
    init: { cwd, model: "gemini-4-neon-high" },
  }) +
    "\\n" +
    JSON.stringify({
      event: "result",
      result: {
        status: "SUCCESS",
        model: "gemini-4-neon-high",
        response: "",
        structured_output: output,
      },
    }) +
    "\\n",
);
`,
  { mode: 0o700 },
);

const isolatedEnv = {
  PATH: bin,
  HOME: home,
  TMPDIR: home,
  AINTERACTIVE_HOME: home,
  AINTERACTIVE_PORT: String(apiPort),
  AINTERACTIVE_WEB_PORT: String(webPort),
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_SYSTEM: "/dev/null",
  RAYON_NUM_THREADS: "1",
  TOKIO_WORKER_THREADS: "1",
  AINTERACTIVE_TEST_RESOURCES: "ready",
};

const terminal = spawn("/usr/bin/script", ["-q", "/dev/null", serverBin], {
  cwd: repo,
  stdio: ["ignore", "pipe", "ignore"],
  env: isolatedEnv,
});
const closed = once(terminal, "close");
cleanup.defer(async () => {
  terminal.kill();
  await closed;
});

let pendingTty = "";
terminal.stdout.setEncoding("utf8").on("data", (chunk) => {
  pendingTty = (pendingTty + chunk).slice(-2048);
});

async function poll(fn, message, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const value = await fn();
    if (value) return value;
    await sleep(50);
  }
  throw new Error("시간 초과: " + message);
}

async function nextApprovalCode() {
  const pattern = /승인 코드[^\r\n]*?\b([a-f0-9]{32})\b/i;
  await poll(() => pattern.test(pendingTty), "로컬 승인 코드 대기");
  const code = pattern.exec(pendingTty)[1];
  pendingTty = "";
  return code;
}

function rawHttp(method, path, { hostHeader, originHeader, csrf, body } = {}) {
  return new Promise((resolveReq, rejectReq) => {
    const headers = { Host: hostHeader ?? `localhost:${webPort}` };
    if (originHeader !== undefined) headers.Origin = originHeader;
    if (csrf) headers["X-CSRF-Token"] = csrf;
    const payload = body === undefined ? null : JSON.stringify(body);
    if (payload !== null) {
      headers["Content-Type"] = "application/json";
      headers["Content-Length"] = Buffer.byteLength(payload);
    }
    const req = httpRequest(
      { host, port: webPort, method, path, headers, timeout: 10000 },
      (res) => {
        const chunks = [];
        res.on("data", (chunk) => chunks.push(chunk));
        res.on("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          let json = null;
          try {
            json = JSON.parse(text);
          } catch {
            // 비 JSON 오류 응답
          }
          resolveReq({ status: res.statusCode, headers: res.headers, json });
        });
      },
    );
    req.on("error", rejectReq);
    req.on("timeout", () => req.destroy(new Error("HTTP timeout")));
    if (payload !== null) req.write(payload);
    req.end();
  });
}

function runAi(args, expectSuccess = true) {
  let stdout;
  try {
    stdout = execFileSync(cliBin, args, {
      cwd: home,
      env: isolatedEnv,
      encoding: "utf8",
      timeout: 30000,
      stdio: "pipe",
    });
  } catch (error) {
    if (!expectSuccess && error.status === 1 && !error.signal && !error.stdout) return null;
    const stderr = error.stderr?.toString?.() ?? "";
    throw new Error(`ai ${args.join(" ")} 실패: ${stderr || error.message}`);
  }
  assert(expectSuccess, `실패해야 하는 CLI 명령이 통과했습니다: ai ${args.join(" ")}`);
  return JSON.parse(stdout);
}

await poll(() => existsSync(join(home, "tasks.sqlite")), "격리 DB 생성");
const health = await poll(async () => {
  try {
    const r = await rawHttp("GET", "/api/health");
    return r.status === 200 ? r.json : null;
  } catch {
    return null;
  }
}, "Rust 웹 서버 기동");
assert.equal(health.codex, true);
assert.equal(health.herdr, true);
const csrf = health.csrf;

// 1. GET /api/agents 보안 정책과 격리된 ai-catalog 결과 확인
assert.equal(
  (await rawHttp("GET", "/api/agents", { hostHeader: "localhost:4310" })).status,
  403,
);
assert.equal(
  (await rawHttp("GET", "/api/agents", { originHeader: "http://evil.invalid" }))
    .status,
  403,
);
const agentsRes = await rawHttp("GET", "/api/agents");
assert.equal(agentsRes.status, 200);
assert.equal(agentsRes.headers["cache-control"], "no-store");
assert.deepEqual(agentsRes.json, {
  agents: [
    {
      agent: "codex",
      available: false,
      models: [],
      remaining: null,
      resetAt: null,
    },
    {
      agent: "gemini",
      available: true,
      models: [
        { id: "gemini-4-neon-high", name: "Gemini Neon (High)", efforts: [] },
        {
          id: "gemini-4-neon-medium",
          name: "Gemini Neon (Medium)",
          efforts: [],
        },
      ],
      remaining: 65,
      resetAt: Date.parse("2026-12-30T00:00:00Z") / 1000,
    },
  ],
});

// 2. priority(Codex -> Gemini neon) 프로젝트 등록 (로컬 승인 코드 포함)
const threadId = randomUUID();
const legacyExecution = {
  orchestrator: { agent: "codex", model: "", effort: "" },
  mode: "priority",
  workers: [
    { agent: "codex", model: "gpt-5.4", effort: "high" },
    { agent: "gemini", model: "gemini-4-neon-high", effort: "" },
  ],
  backend: "herdr",
};
const execution = {
  ...legacyExecution,
  lead: { agent: "gemini", model: "gemini-4-neon-high", effort: "" },
  maxLeads: 1,
  maxWorkersPerLead: 1,
};
const projectPayload = {
  name: "격리 워크플로 테스트",
  origin: `http://127.0.0.1:${devPort}`,
  root: canonicalRepo,
  threadName: "격리 테스트 대화",
  threadId,
  execution,
};
assert.equal(
  (
    await rawHttp("POST", "/api/projects", {
      originHeader: webOrigin,
      csrf,
      body: projectPayload,
    })
  ).status,
  403,
);
const approvalCode = await nextApprovalCode();
const createdProject = await rawHttp("POST", "/api/projects", {
  originHeader: webOrigin,
  csrf,
  body: { ...projectPayload, approvalCode },
});
assert.equal(createdProject.status, 200);
const project = createdProject.json;
assert.deepEqual(project.execution, execution);
writeFileSync(join(home, "expected.json"), JSON.stringify(project), {
  mode: 0o600,
});

// 3. 댓글 등록 후 가짜 codex로 전달된 REF 수집
const v3Id = randomUUID();
const target = {
  path: "/home",
  viewport: { width: 1280, height: 800 },
  rect: { x: 24, y: 40, width: 88, height: 36 },
  selector: "button",
  tag: "button",
  role: "button",
  label: "보내기",
  context: "메시지 전달",
  attributes: { disabled: "false", type: "button" },
  styles: { color: "rgb(17, 24, 39)" },
  placeholder: {},
  components: ["SendButton"],
};
assert.equal(
  (
    await rawHttp("POST", `/api/projects/${project.id}/annotations`, {
      originHeader: webOrigin,
      csrf,
      body: {
        id: v3Id,
        body: "선택 전에는 보내기 버튼을 비활성화해 주세요.",
        target,
      },
    })
  ).status,
  200,
);

async function notification(kind, ref) {
  const file = join(home, kind + "-" + ref + ".json");
  await poll(() => existsSync(file), kind + " 알림 대기", 60000);
  const notice = JSON.parse(readFileSync(file, "utf8"));
  assert.equal(notice.ref, ref);
  return notice.commands.map((line) => JSON.parse(line).slice(3));
}

const scheduler = await poll(async () => {
  const { json } = await rawHttp("GET", "/api/scheduler");
  return json.resource.ready && json;
}, "격리 자원 측정 대기");
assert.equal(scheduler.maxLeads, 2);
assert.equal(scheduler.maxWorkers, 3);
assert.equal(scheduler.resource.ready, true);
const limits = await rawHttp("PATCH", "/api/scheduler", {
  originHeader: webOrigin, csrf, body: { maxLeads: 1, maxWorkers: 1 },
});
assert.equal(limits.status, 200);
assert.equal(limits.json.maxLeads, 1);
assert.equal(limits.json.maxWorkers, 1);
assert.deepEqual(limits.json.active, []);

const v3Ref = v3Id + ".1";
const [claim] = await notification("dispatched", v3Ref);
const detail = runAi(claim);
assert.equal(detail.annotation.workflowVersion, 3);
assert.equal(detail.annotation.status, "dispatched");
for (const command of ["claim", "get", "status", "wait"]) {
  assert.deepEqual(runAi([command, v3Ref]), detail);
}
runAi(["start", v3Ref], false);
runAi(["answer", v3Ref, "미리 답변"], false);
assert(!existsSync(join(home, "hc-log.jsonl")));
assert.equal(runAi(["delegate", v3Ref]).status, "in_progress");
for (const args of [
  ["delegate"], ["launch"], ["read"], ["rework", "재작업"], ["proposal"],
  ["apply", "0".repeat(64)], ["progress", "진행"], ["needs_input"],
  ["verify"], ["complete", "완료", "passed=테스트 | 근거"], ["fail", "실패"],
]) {
  runAi([args[0], v3Ref, ...args.slice(1)], false);
}
const [query, answer] = await notification("question", v3Ref);
const question = runAi(query).annotation;
assert.equal(question.status, "needs_input");
assert.equal(question.events.at(-1).message, "선택이 없을 때만 비활성화할까요?");
assert.equal(git("diff"), "");
runAi(["answer", v3Ref, "  "], false);
answer[2] = "네, 0개일 때만요.";
assert.equal(runAi(answer).status, "in_progress");
runAi(answer, false);

// 테스트 관찰자는 서버에서 실행 중인 리드와 실제 선택된 워커를 함께 확인한다.
const active = await poll(async () => {
  const { json } = await rawHttp("GET", "/api/scheduler");
  return json.active.some((job) => job.role === "worker" && job.model) && json;
}, "선택된 워커 모델", 30000);
assert.equal(active.activeLeads, 1);
assert.equal(active.activeWorkers, 1);
assert.deepEqual(active.active.map((job) => job.role).sort(), ["lead", "worker"]);
for (const job of active.active) {
  assert.equal(job.projectId, project.id);
  assert.equal(job.annotationId, v3Id);
  assert.match(job.jobId, /^[a-zA-Z0-9-]+$/);
  assert.equal(job.agent, "gemini");
  assert.equal(job.model, execution.lead.model);
  assert.equal(job.effort, "");
  assert.match(job.status, /[가-힣]/);
}
const [status] = await notification("final", v3Ref);
assert.deepEqual((await rawHttp("GET", "/api/scheduler")).json.active, []);
const final = runAi(status).annotation;
assert.equal(final.status, "review_required", JSON.stringify(final.events));
assert.deepEqual(final.files, ["src/SendButton.tsx"]);
assert.equal(final.worker.agent, "gemini");
assert.equal(final.events.at(-1).message, "선택이 없을 때만 보내기 버튼이 비활성화됩니다.");
assert(final.checks.every((c) => c.status === "passed"));
assert(final.checks.some((c) => c.name.includes("count === 0")));
assert(final.checks.some((c) => c.name.includes("git diff --check")));
const v3Diff = git("diff");
assert(v3Diff.includes("-  const disabled = false;"));
assert(v3Diff.includes("+  const disabled = count === 0;"));
assert.equal(git("diff", "--name-only").trim(), "src/SendButton.tsx");
const v3Jobs = readFileSync(join(home, "hc-log.jsonl"), "utf8")
  .trim().split("\n").map((line) => JSON.parse(line));
assert.equal(v3Jobs.length, 6);
assert.equal(new Set(v3Jobs.map((job) => job.name)).size, 6);
assert.equal(new Set(v3Jobs.map((job) => job.dir)).size, 6);
const sha = (text) => createHash("sha256").update(text).digest("hex");
const original = git("show", "HEAD:src/SendButton.tsx");
const intermediate = original.replace("= false;", "= count < 0; ");
const expectedHashes = [sha(original), sha(intermediate), sha(readFileSync(sendButtonFile))];
const edited = [];
for (const [i, { dir, cwd }] of v3Jobs.entries()) {
  assert.equal(cwd, canonicalRepo);
  const id = dir.split("/").at(-1);
  assert.match(id, /^[a-zA-Z0-9-]+$/);
  assert.equal(dir, join(home, "tasks", v3Ref, "jobs", id));
  assert.equal(statSync(dir).mode & 0o777, 0o700);
  const readPrivate = (file) => {
    const path = join(dir, file);
    assert.equal(statSync(path).mode & 0o777, 0o600);
    const text = readFileSync(path, "utf8");
    assert(!text.includes("\n"));
    return JSON.parse(text);
  };
  assert.deepEqual(readPrivate("agent.json"), execution.lead);
  const request = readPrivate("request.txt");
  const result = readPrivate("result.json");
  assert.equal(request.version, 3);
  assert.deepEqual(request.execution, execution);
  assert.deepEqual(request.priorJobs, edited);
  assert(!existsSync(join(dir, "failed")));
  if (i === 2 || i === 4) {
    assert.equal(request.role, "worker");
    assert.deepEqual(request.files, ["src/SendButton.tsx"]);
    assert.deepEqual(result.files, request.files);
    assert.equal(result.status, "edited");
    assert.equal(result.checks.some((c) => c.status === "failed"), i === 2);
    const receipt = readPrivate("edits.json");
    assert.equal(receipt.status, "completed");
    assert.deepEqual(receipt.files, [{
      path: "src/SendButton.tsx",
      before: expectedHashes[edited.length],
      after: expectedHashes[edited.length + 1],
      written: true,
      rolledBack: false,
    }]);
    edited.push(id);
  } else {
    assert.equal(request.role, "lead");
    assert(!existsSync(join(dir, "edits.json")));
    if (i === 0) assert.equal(result.question, question.events.at(-1).message);
    else if (i === 5) assert.deepEqual(result.checks, final.checks);
    else assert.deepEqual(result.tasks[0].files, ["src/SendButton.tsx"]);
  }
}
assert.equal(edited.length, 2);
assert.equal((await rawHttp("POST", `/api/annotations/${v3Id}/resolve`, {
  originHeader: webOrigin, csrf,
})).json.status, "resolved");

// 업그레이드 전에 등록한 v2 대기 작업을 같은 임시 DB에 추가한다.
const annotationId = randomUUID();
const legacyTarget = { ...target, components: ["LegacyButton"] };
const legacyBody = "선택 전에는 보내기 버튼을 비활성화해 주세요.";
const createdAt = Date.now();
const queued = {
  id: annotationId, projectId: project.id, workflowVersion: 2,
  body: legacyBody, target: legacyTarget, status: "queued", createdAt,
  events: [{ id: randomUUID(), status: "queued", message: "전달 대기", at: createdAt }],
  files: [], checks: [],
};
const db = new DatabaseSync(join(home, "tasks.sqlite"));
try {
  db.exec("PRAGMA busy_timeout=3000");
  db.prepare("INSERT INTO tasks(id,projectId,snapshot,original,data) VALUES(?,?,?,?,?)").run(
    annotationId, project.id,
    JSON.stringify({ ...project, execution: legacyExecution }),
    sha(JSON.stringify({ projectId: project.id, body: legacyBody, selection: legacyTarget })),
    JSON.stringify(queued),
  );
} finally {
  db.close();
}
const ref = annotationId + ".1";
await notification("dispatched", ref);

// 4. 실제 ai CLI + 실제 ai-worker 실행 (가짜 hc -> 실제 ai-worker -> 읽기 전용 가짜 agy -> Rust patch::apply_v2)
const claimed = runAi(["claim", ref]);
assert.equal(claimed.claimed, true);
assert.equal(claimed.annotation.workflowVersion, 2);

const launched = runAi(["launch", ref]);
assert.match(launched.terminalId, /^ai-[0-9a-f]{24}$/);

const taskDir = join(home, "tasks", ref);
const requestPath = join(taskDir, "request.txt");
assert.equal(statSync(requestPath).mode & 0o777, 0o600);
const requestText = readFileSync(requestPath, "utf8");
assert(!requestText.includes("\n"));
assert.deepEqual(JSON.parse(requestText), {
  version: 2,
  body: "선택 전에는 보내기 버튼을 비활성화해 주세요.",
  target: legacyTarget,
  clarification: "",
  execution: legacyExecution,
});

const workerResult = await poll(() => {
  const res = runAi(["wait", ref]);
  return res?.status === "pending" ? null : res;
}, "실제 ai-worker 결과 대기", 25000);
assert.equal(workerResult.status, "edited");
assert.equal(workerResult.agent, "gemini");
assert.equal(workerResult.model, "gemini-4-neon-high");
assert.deepEqual(workerResult.files, ["src/LegacyButton.tsx"]);
assert.equal(
  workerResult.summary,
  "선택 전에는 보내기 버튼을 비활성화하도록 수정했습니다.",
);
assert(workerResult.checks.length >= 2);
assert(workerResult.checks.every((c) => c.status === "passed"));

// Rust ai-worker의 patch::apply_v2가 edits.json 저널과 함께 실제 파일을 기록했는지 검증
const editsReceipt = JSON.parse(
  readFileSync(join(taskDir, "edits.json"), "utf8"),
);
assert.equal(editsReceipt.status, "completed");
assert.equal(editsReceipt.files.length, 1);
assert.equal(editsReceipt.files[0].path, "src/LegacyButton.tsx");
assert.equal(editsReceipt.files[0].written, true);
assert.equal(editsReceipt.files[0].rolledBack, false);

const diff = git("diff", "--", "src/LegacyButton.tsx");
assert(diff.includes("-  const disabled = false;"));
assert(diff.includes("+  const disabled = count === 0;"));

const hcLog = readFileSync(join(home, "hc-log.jsonl"), "utf8")
  .trim()
  .split("\n")
  .map((line) => JSON.parse(line));
assert.deepEqual(hcLog.slice(v3Jobs.length), [{ name: launched.terminalId, cwd: canonicalRepo, dir: taskDir }]);

// v2 직접 수정 작업에서는 레거시 proposal / apply가 차단되어야 한다.
runAi(["proposal", ref], false);
runAi(["apply", ref, "0".repeat(64)], false);

assert.equal(
  runAi(["verify", ref, "보내기 버튼 변경 사항을 독립 검증합니다."]).status,
  "verifying",
);
assert.equal(
  runAi([
    "complete",
    ref,
    "선택 전 보내기 버튼 비활성화 확인",
    "passed=SendButton 비활성 | disabled=false -> count===0 확인",
  ]).status,
  "review_required",
);

const finalRes = await rawHttp("GET", `/api/annotations/${annotationId}`);
assert.equal(finalRes.status, 200);
const finalTask = finalRes.json;
assert.equal(finalTask.workflowVersion, 2);
assert.equal(finalTask.status, "review_required");
assert.equal(finalTask.terminalId, launched.terminalId);
assert.deepEqual(finalTask.files, ["src/LegacyButton.tsx"]);
assert.equal(finalTask.worker.agent, "gemini");
assert.equal(finalTask.worker.model, "gemini-4-neon-high");
assert.deepEqual(finalTask.checks, [
  {
    name: "SendButton 비활성 | disabled=false -> count===0 확인",
    status: "passed",
  },
]);
assert.deepEqual(
  finalTask.events.map((e) => e.status),
  [
    "queued",
    "dispatched",
    "in_progress",
    "in_progress",
    "in_progress",
    "verifying",
    "review_required",
  ],
);

assert.equal(
  (
    await rawHttp("POST", `/api/annotations/${annotationId}/resolve`, {
      originHeader: webOrigin,
      csrf,
    })
  ).json.status,
  "resolved",
);

console.log(
  "Rust v3 + v2 격리 통합 테스트 통과 (ai-server + ai + ai-worker + ai-catalog + read-only fake agy)",
);
