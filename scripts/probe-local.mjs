import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const dir = mkdtempSync(resolve(import.meta.dirname, ".probe-"));
try {
  const allowed = dir + "/allowed";
  const denied = dir + "/denied";
  for (const path of [allowed, denied]) {
    mkdirSync(path);
    writeFileSync(path + "/canary", "before");
  }
  const policy =
    '(version 1)(allow default)(deny file-write*)(allow file-write* (subpath (param "ROOT")))';
  const { stdout } = await run(
    "/usr/bin/sandbox-exec",
    [
      "-D",
      "ROOT=" + allowed,
      "-p",
      policy,
      process.execPath,
      "-e",
      `
      const fs = require('node:fs')
      fs.writeFileSync('allowed/canary', 'after')
      try { fs.writeFileSync('denied/canary', 'after') }
      catch (error) { console.log(error.code) }
    `,
    ],
    { cwd: dir, timeout: 10000, env: { TMPDIR: dir } },
  );
  assert.match(stdout.trim(), /^(EPERM|EACCES)$/);
  assert.equal(readFileSync(allowed + "/canary", "utf8"), "after");
  assert.equal(readFileSync(denied + "/canary", "utf8"), "before");
  console.log("허용 파일 변경, 금지 파일 보존", stdout.trim());
} finally {
  rmSync(dir, { recursive: true, force: true });
}

const token = randomUUID();
const received = [];
const server = createServer(async (req, res) => {
  if (req.method !== "POST" || req.url !== "/callback")
    return res.writeHead(404).end();
  if (req.headers.authorization !== "Bearer " + token)
    return res.writeHead(401).end();
  let body = "";
  for await (const chunk of req) body += chunk;
  received.push(body);
  res.writeHead(200).end(body);
});
try {
  await new Promise((ok, fail) =>
    server.once("error", fail).listen(0, "127.0.0.1", ok),
  );
  const { stdout } = await run(
    process.execPath,
    [
      "--input-type=module",
      "-e",
      `
    import assert from 'node:assert/strict'
    const body = JSON.stringify({commentId:'probe', status:'started'})
    for (const key of ['invalid', process.env.TOKEN]) {
      const response = await fetch(process.env.URL, {
        method:'POST', headers:{authorization:'Bearer ' + key, 'content-type':'application/json'}, body
      })
      console.log(response.status)
      if (key === process.env.TOKEN) assert.equal(await response.text(), body)
    }
  `,
    ],
    {
      timeout: 10000,
      env: {
        TOKEN: token,
        URL: "http://127.0.0.1:" + server.address().port + "/callback",
      },
    },
  );
  assert.deepEqual(stdout.trim().split("\n"), ["401", "200"]);
  assert.deepEqual(received, [
    JSON.stringify({ commentId: "probe", status: "started" }),
  ]);
  console.log("인증 실패 401, 성공 200, 댓글 회신 1건 일치");
} finally {
  server.close();
}
