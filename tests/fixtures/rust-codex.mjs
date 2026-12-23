import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync, realpathSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const repo = resolve(import.meta.dirname, "../..");
const args = process.argv.slice(2);
if (args.join(" ") === "queue --help") process.exit(0);

const home = dirname(dirname(process.argv[1]));
assert.equal(dirname(home), join(repo, ".ainteractive"));
assert.match(home.slice(home.lastIndexOf("/") + 1), /^rust-e2e-\w{6}$/);
assert.equal(home, realpathSync(home));
assert.equal(process.env.AINTERACTIVE_HOME, home);
const read = (path) => JSON.parse(readFileSync(join(home, path), "utf8"));
const expected = read("expected.json");
const message = args[4];
assert.deepEqual(args, [
  "queue",
  "--thread",
  expected.threadId,
  "--message",
  message,
  "--resume",
]);
const [comment, ...lines] = message.split("\n");
const prefix = "사용자 댓글 · ";
assert(comment.startsWith(prefix));
assert.equal(JSON.parse(comment.slice(prefix.length)), expected.body);
assert(lines.includes(join(repo, "integrations/codex/SKILL.md")));
const commands = lines.filter((line) => line.startsWith("["));
assert.equal(commands.length, 1);
const argv = JSON.parse(commands[0]);
const ref = argv.at(-1);
assert.match(ref, /^[0-9a-f-]{36}\.1$/);
assert.deepEqual(argv, [
  "/usr/bin/env",
  "AINTERACTIVE_HOME=" + home,
  join(repo, "target/debug/ai"),
  "claim",
  ref,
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
const task = url + "/internal/tasks/" + auth.id;
const headers = {
  authorization: "Bearer " + auth.token,
  "content-type": "application/json",
};
const request = (path, options) =>
  fetch(path, {
    redirect: "error",
    signal: AbortSignal.timeout(5000),
    ...options,
  });
assert.equal((await request(task)).status, 401);
const { project, annotation } = await (await request(task, { headers })).json();
assert.equal(project.id, expected.id);
assert.equal(project.threadId, expected.threadId);
assert.equal(project.origin, expected.origin);
assert.equal(project.root, expected.root);
assert.equal(annotation.id, auth.id);
assert.equal(annotation.projectId, expected.id);
assert.equal(annotation.body, expected.body);
const count = 1 + (annotation.target.additionalTargets?.length ?? 0);
assert.deepEqual(
  lines.filter((line) => line.startsWith("선택한 요소 · ")),
  count > 1 ? [`선택한 요소 · ${count}개`] : [],
);
assert.equal(annotation.status, "dispatched");
for (const event of [
  {
    status: "in_progress",
    message: expected.threadName + "에서 작업을 시작했습니다.",
  },
  { status: "verifying", message: "전송 상태를 확인합니다." },
  {
    status: "review_required",
    message: "모의 검증을 마쳤습니다.",
    files: ["src/main.tsx"],
    checks: [{ name: "보내기 버튼 상태", status: "passed" }],
  },
]) {
  const response = await request(task + "/events", {
    headers,
    method: "POST",
    body: JSON.stringify({ eventId: randomUUID(), ...event }),
  });
  assert(response.ok);
  await response.body.cancel();
}
