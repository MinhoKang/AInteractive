// Disposable browser fixture only. Neither supervisor nor hc invokes an AI.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, realpathSync, renameSync, statSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";

const repo = resolve(import.meta.dirname, "../..");
const args = process.argv.slice(2);
const tool = basename(process.argv[1]);
const home = dirname(dirname(process.argv[1]));
assert.equal(dirname(home), join(repo, ".ainteractive"));
assert.match(basename(home), /^rust-e2e-\w{6}$/);
assert.equal(home, realpathSync(home));
assert.equal(process.env.AINTERACTIVE_HOME, home);
assert.equal(process.env.HOME, home);
if (tool === "codex" && args.join(" ") === "queue --help") process.exit(0);
if (tool === "hc" && args.join(" ") === "ls --json") {
  console.log("[]");
  process.exit(0);
}
if (tool === "agy" && ["models", "usage"].includes(args[0])) process.exit(1);
const read = (path) => JSON.parse(readFileSync(join(home, path), "utf8"));
const expected = read("expected.json");
const write = (path, data) =>
  writeFileSync(path, JSON.stringify(data), { mode: 0o600, flag: "wx" });
function publish(dir, name, data) {
  const temp = join(dir, "." + name + ".tmp");
  write(temp, data);
  renameSync(temp, join(dir, name + ".json"));
}
const files = ["src/main.tsx"];
const checks = [
  { name: "보내기 버튼 상태 | 선택 전 비활성 확인", status: "passed" },
];

if (tool === "hc") {
  if (expected.holdWorker && ["get", "kill"].includes(args[0])) {
    const job = read("live.json");
    const kill = args[0] === "kill";
    assert.deepEqual(args.slice(1), [kill ? job.address : job.name, "--json"]);
    if (kill) {
      assert(statSync(join(job.argv[1], ".cancel")).isFile());
      Object.assign(job, { state: "finished", exit_code: null, signal: 1 });
    }
    console.log(JSON.stringify(job));
    process.exit(0);
  }
  assert.equal(args[0], "run");
  const separator = args.indexOf("--");
  assert(separator > 0);
  const [exe, dir, root] = args.slice(separator + 1);
  assert.equal(args.length, separator + 4);
  assert.equal(exe, join(repo, "target/debug/ai-worker"));
  assert.equal(root, expected.root);
  assert(dir.startsWith(join(home, "tasks") + "/"));
  assert.equal(basename(dirname(dir)), "jobs");
  assert.equal(realpathSync(dir), dir);
  assert.equal(statSync(dir).mode & 0o077, 0);
  assert.equal(args[args.indexOf("--cwd") + 1], root);
  const request = JSON.parse(readFileSync(join(dir, "request.txt"), "utf8"));
  assert.equal(request.version, 3);
  assert.equal(request.body, expected.body);
  const { execution, role, priorJobs } = request;
  assert.deepEqual(execution.lead, expected.lead ?? { agent: "codex", model: "", effort: "" });
  let result;
  if (role === "lead") {
    result = priorJobs.length
      ? { summary: "모의 검증을 마쳤습니다.", checks }
      : { tasks: [{ instruction: "보내기 버튼 조건 수정", files }] };
  } else {
    assert.equal(role, "worker");
    assert.deepEqual(request.files, files);
    if (expected.holdWorker) {
      write(join(home, "live.json"), {
        name: args[args.indexOf("--name") + 1], cwd: root, state: "live",
        address: "t1", argv: [exe, dir, root],
      });
      process.exit(0);
    }
    const { agent, model, effort } = execution.workers[0];
    const gemini = agent === "gemini";
    const mode = execution.mode === "usage" ? "잔여량 우선 선택" : "고정 실행";
    result = {
      status: "edited",
      files,
      agent,
      model: model || (gemini ? "gemini-4-neon-high" : "gpt-5.4"),
      reason: mode + ": " + (gemini ? "Gemini" : "Codex"),
      summary: "보내기 버튼 비활성 조건을 수정했습니다.",
      checks: [{ name: "타입 검사", status: "passed" }],
    };
    publish(dir, "agent", { agent, model: result.model, effort });
    const response = await fetch("http://127.0.0.1:" + process.env.AINTERACTIVE_PORT + "/api/scheduler", {
      redirect: "error", signal: AbortSignal.timeout(5000),
    });
    assert(response.ok);
    const { active } = await response.json();
    const job = active.find((item) => item.jobId === basename(dir));
    assert.equal(job.role, "worker");
    assert.equal(job.agent, agent);
    assert.equal(job.model, result.model);
    assert.equal(job.effort, effort);
    assert(active.some((item) => item.annotationId === job.annotationId &&
      item.role === "lead" && item.agent === execution.lead.agent));
  }
  publish(dir, "result", result);
  console.log(args[args.indexOf("--name") + 1]);
  process.exit(0);
}

if (tool === "agy") {
  const flag = (key) => args[args.indexOf(key) + 1];
  assert.equal(flag("--conversation"), expected.threadId);
  assert.equal(flag("--model"), expected.orchestrator.model);
  assert.equal(flag("--input-format"), "stream-json");
  assert.equal(flag("--output-format"), "stream-json");
  assert(args.includes("--sandbox") && args.includes("--disable-slash-commands"));
  assert(JSON.parse(flag("--settings")).permissions.deny.includes("command(*)"));
  const chunks = [];
  for await (const chunk of process.stdin) chunks.push(chunk);
  const { message: { content } } = JSON.parse(Buffer.concat(chunks).toString());
  const [, ref] = /^AInteractive 작업 ([a-f0-9-]{36}\.1)/.exec(content);
  const auth = read(join("tasks", ref, "auth.json"));
  assert.equal(auth.projectId, expected.id);
  assert(!content.includes(auth.token));
  const notice = content.startsWith("AInteractive 작업 " + ref + " 상태 알림");
  if (notice) {
    const report = JSON.parse(content.split("\n")[1]);
    assert.equal(report.status, "review_required");
    assert.deepEqual(report.files, files);
    assert.deepEqual(report.checks, checks);
    write(join(home, auth.id + ".notice"), report.status);
  } else {
    assert(content.includes("DELEGATE"));
    assert(content.endsWith(JSON.stringify(expected.body)));
  }
  const conversation_id = expected.threadId;
  console.log(JSON.stringify({ event: "init", conversation_id, init: { model: flag("--model") } }));
  console.log(JSON.stringify({ event: "result", result: {
    conversation_id, status: "SUCCESS", response: notice ? "검토 완료" : "DELEGATE",
  } }));
  process.exit(0);
}

assert(!expected.orchestrator);
assert.equal(tool, "codex");
const message = args[4];
assert.deepEqual(args, [
  "queue", "--thread", expected.threadId, "--message", message, "--resume",
]);
const [comment, ...lines] = message.split("\n");
const commands = lines.filter((line) => line.startsWith("["));
assert.equal(commands.length, 1);
const argv = JSON.parse(commands[0]);
const ref = argv.at(-1);
assert.match(ref, /^[0-9a-f-]{36}\.1$/);
const notice = comment.startsWith("AInteractive 작업 " + ref + " 상태 알림");
const cli = join(repo, "target/debug/ai");
assert.deepEqual(argv, [
  "/usr/bin/env", "AINTERACTIVE_HOME=" + home, cli,
  notice ? "status" : "claim", ref,
]);

const file = join("tasks", ref, "auth.json");
assert.equal(realpathSync(join(home, file)), join(home, file));
assert.equal(statSync(join(home, file)).mode & 0o777, 0o600);
const auth = read(file);
assert(!message.includes(auth.token));
assert.equal(auth.id + "." + auth.attempt, ref);
assert.equal(auth.root, expected.root);
assert.equal(auth.projectId, expected.id);
const url = "http://127.0.0.1:" + process.env.AINTERACTIVE_PORT;
assert.equal(auth.apiUrl, url);
const run = (verb) =>
  JSON.parse(execFileSync(cli, [verb, ref], { timeout: 10000, encoding: "utf8" }));
const { project, annotation } = run(notice ? "status" : "claim");
assert.equal(project.id, expected.id);
assert.equal(project.threadId, expected.threadId);
assert.equal(project.origin, expected.origin);
assert.equal(project.root, expected.root);
assert.equal(annotation.id, auth.id);
assert.equal(annotation.projectId, expected.id);
assert.equal(annotation.body, expected.body);
assert.equal(annotation.workflowVersion, 3);
if (notice) {
  assert.equal(annotation.status, "review_required");
  assert.deepEqual(annotation.files, files);
  assert.deepEqual(annotation.checks, checks);
  write(join(home, auth.id + ".notice"), annotation.status);
} else {
  const prefix = "사용자 댓글 · ";
  assert(comment.startsWith(prefix));
  assert.equal(JSON.parse(comment.slice(prefix.length)), expected.body);
  assert(lines.includes(join(repo, "integrations/codex/SKILL.md")));
  assert(message.includes("delegate"));
  const count = 1 + (annotation.target.additionalTargets?.length ?? 0);
  assert.deepEqual(
    lines.filter((line) => line.startsWith("선택한 요소 · ")),
    count > 1 ? [`선택한 요소 · ${count}개`] : [],
  );
  assert.equal(annotation.status, "dispatched");
  const response = await fetch(url + "/internal/tasks/" + auth.id, {
    redirect: "error",
    signal: AbortSignal.timeout(5000),
  });
  assert.equal(response.status, 401);
  if (!expected.holdDelivery) run("delegate");
}
