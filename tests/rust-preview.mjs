// Checks the real launcher route, proxy, inspector and Vite WS with a disposable app.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import {
  existsSync,
  realpathSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium, expect } from "@playwright/test";

const { createServer } = createRequire(
  new URL("../fixtures/project-a/package.json", import.meta.url),
)("vite");
const dir = mkdtempSync(join(realpathSync(tmpdir()), "ai-preview-"));
await using cleanup = new AsyncDisposableStack();
cleanup.defer(() => rmSync(dir, { recursive: true, force: true }));
const root = join(dir, "site");
mkdirSync(root);
const css = join(root, "style.css");
const style = (n) => writeFileSync(css, "button { font-size: " + n + "px; }");
style(15);
writeFileSync(
  join(root, "index.html"),
  '<!doctype html><html><head><meta charset="utf-8"></head><body><button>등록</button><script type="module">import "./style.css"</script></body></html>',
);
const dev = await createServer({
  root,
  configFile: false,
  envDir: false,
  server: { host: "127.0.0.1", port: 0 },
  optimizeDeps: { noDiscovery: true },
});
cleanup.defer(() => dev.close());
await dev.listen();
const origin = "http://localhost:" + dev.httpServer.address().port;
const web = "http://localhost:4810";
const bin = join(dir, "bin");
mkdirSync(bin, { mode: 0o700 });
const exe = join(dir, "browser");
const flags = join(dir, "args");
// Hand only the launch arguments to the test browser, never use a personal profile.
writeFileSync(
  exe,
  '#!/bin/sh\n/usr/bin/printf "%s\\n" "$@" > "$AINTERACTIVE_HOME/args"\nexec /bin/sleep 180\n',
  { mode: 0o700 },
);
const isolatedEnv = {
  HOME: dir,
  TMPDIR: dir,
  AINTERACTIVE_HOME: dir,
  AINTERACTIVE_CLI: join(bin, "ai"),
  AINTERACTIVE_PORT: "4811",
  AINTERACTIVE_WEB_PORT: "4810",
  AINTERACTIVE_CHROME: exe,
  AINTERACTIVE_TEST_RESOURCES: "ready",
  PATH: bin,
  RAYON_NUM_THREADS: "1",
  TOKIO_WORKER_THREADS: "1",
};
const server = spawn("target/debug/ai-server", [], {
  env: isolatedEnv,
  stdio: "inherit",
});
cleanup.defer(async () => {
  if (server.exitCode === null) {
    server.kill("SIGTERM");
    await once(server, "exit");
  }
});
for (let i = 0; i < 100 && !existsSync(join(dir, "tasks.sqlite-wal")); i++) {
  assert.equal(server.exitCode, null);
  await sleep(100);
}
assert.equal(server.exitCode, null);
const db = new DatabaseSync(join(dir, "tasks.sqlite"));
const id = randomUUID();
db.prepare("INSERT INTO projects(id,data) VALUES(?,?)").run(
  id,
  JSON.stringify({
    id,
    origin,
    name: "미리보기 검사",
    root,
    threadId: randomUUID(),
    threadName: "테스트",
  }),
);
const other = randomUUID();
const otherOrigin = origin.replace("localhost", "127.0.0.1");
db.prepare("INSERT INTO projects(id,data) VALUES(?,?)").run(
  other,
  JSON.stringify({
    id: other,
    origin: otherOrigin,
    name: "IPv4",
    root,
    threadId: randomUUID(),
    threadName: "테스트",
  }),
);
const fixed = randomUUID();
const fixedOrigin = "http://localhost:4812";
db.prepare("INSERT INTO projects(id,data) VALUES(?,?)").run(
  fixed,
  JSON.stringify({
    id: fixed,
    origin: fixedOrigin,
    name: "기존 탭",
    root,
    threadId: randomUUID(),
    threadName: "테스트",
  }),
);
db.close();
const proxy = spawn(
  "target/debug/ai-server",
  ["proxy", fixedOrigin, String(dev.httpServer.address().port)],
  {
    env: isolatedEnv,
    stdio: "inherit",
  },
);
cleanup.defer(async () => {
  if (proxy.exitCode === null && !proxy.signalCode) {
    proxy.kill("SIGTERM");
    await once(proxy, "exit");
  }
});
await expect
  .poll(
    async () => {
      assert.equal(proxy.exitCode, null);
      return fetch(fixedOrigin)
        .then((r) => r.ok)
        .catch(() => false);
    },
    { timeout: 20000 },
  )
  .toBe(true);
const url = web + "/projects/" + id;
const browserEnv = { HOME: dir, TMPDIR: dir, PATH: "/usr/bin:/bin" };
const first = await chromium.launch({ env: browserEnv });
try {
  const page = await first.newPage();
  await verifyPreview(page, web + "/projects/" + fixed, fixedOrigin, 19);
  await page.goto(url, { waitUntil: "domcontentloaded" });
  await page.locator("#preview").click();
  await expect(page.locator("#preview-status")).toContainText("new Chrome window", {
    timeout: 30000,
  });
} finally {
  await first.close();
}
await expect.poll(() => existsSync(flags), { timeout: 15000 }).toBe(true);
const args = readFileSync(flags, "utf8").trim().split("\n");
assert(args.includes("--app=" + url));
const rules = args.find((a) => a.startsWith("--host-resolver-rules="));
assert(rules?.includes("MAP " + origin.slice(7) + " 127.0.0.1:"));
const browser = await chromium.launch({ args: [rules], env: browserEnv });
cleanup.defer(() => browser.close());
const page = await browser.newPage({ viewport: { width: 1500, height: 900 } });
const button = await verifyPreview(page, url, origin, 23);
async function verifyPreview(page, url, origin, size) {
  const sockets = [];
  page.on("websocket", (ws) => sockets.push(ws.url().split("?")[0]));
  await page.goto(url, { waitUntil: "domcontentloaded" });
  await expect(page.locator("#address [role=status]")).toHaveText("Connected", {
    timeout: 30000,
  });
  const button = page
    .frameLocator("iframe")
    .getByRole("button", { name: "등록" });
  await button.waitFor();
  const before = await button.evaluate(() => [
    location.origin,
    performance.timeOrigin,
  ]);
  assert.equal(before[0], origin);
  style(size);
  await expect(button).toHaveCSS("font-size", size + "px", { timeout: 15000 });
  assert.deepEqual(
    await button.evaluate(() => [location.origin, performance.timeOrigin]),
    before,
  );
  assert.deepEqual(sockets, [origin.replace("http:", "ws:") + "/"]);
  await page.locator(".tools [data-action=select]").click();
  await button.click();
  await expect(page.locator("#compose textarea")).toBeVisible();
  assert.equal(await page.locator("#compose strong").innerText(), "button");
  await page.locator("#compose textarea").fill("미리보기 초안");
  await page.getByRole("button", { name: "Project settings" }).click();
  await expect(page.locator('#settings select[name="leadAgent"]')).toHaveValue("codex");
  await page.keyboard.press("Escape");
  await expect(page.locator("#settings")).toBeHidden();
  await expect(page.locator("#compose textarea")).toHaveValue("미리보기 초안");
  assert.equal(await button.evaluate(() => performance.timeOrigin), before[1]);
  await page.locator("#compose [data-action=cancel]").click();
  return button;
}
await page.getByRole("combobox", {name:"Switch project"}).click();
await page.getByRole("option", {name:"IPv4", exact:true}).click();
await expect(page.locator("iframe")).toHaveAttribute("src", otherOrigin + "/");
await expect(page.locator("#address [role=status]")).toHaveText("Connected", {
  timeout: 20000,
});
assert.equal(await button.evaluate(() => location.origin), otherOrigin);
console.log(
  "Preview passed: regular tab, launcher, original origin, Vite HMR, node selection, project switch.",
);
