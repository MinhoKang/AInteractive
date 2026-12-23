// FIXTURE_SINGLE_PROCESS=1 node tests/rust-style.mjs
import assert from "node:assert/strict";
import { once } from "node:events";
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createServer as createHttpServer } from "node:http";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { ainteractive } from "../packages/vite-plugin/index.mjs";

const repo = resolve(import.meta.dirname, "..");
for (const name of ["inspector.js", "inspector_bg.wasm"]) {
  assert(existsSync(join(repo, "public/pkg", name)), "검사기 파일 없음 " + name);
}
const base = join(repo, ".ainteractive");
mkdirSync(base, { recursive: true, mode: 0o700 });
assert.equal(realpathSync(base), base);
const home = mkdtempSync(join(base, "rust-style-"));
await using cleanup = new AsyncDisposableStack();
cleanup.defer(() => rmSync(home, { recursive: true, force: true }));
Object.assign(process.env, {
  TMPDIR: home,
  GOMAXPROCS: "1",
  RAYON_NUM_THREADS: "1",
  FIXTURE_SINGLE_PROCESS: "1",
  PWDEBUG: "0",
  DEBUG: "",
});

const fixture = "fixtures/project-a";
const original = join(repo, fixture);
const root = join(home, fixture);
const require = createRequire(join(original, "package.json"));
const { createServer } = await import(require.resolve("vite"));
const { default: react } = await import(require.resolve("@vitejs/plugin-react"));
cpSync(join(repo, "tsconfig.base.json"), join(home, "tsconfig.base.json"));
for (const path of ["package.json", "index.html", "tsconfig.json", "src"]) {
  cpSync(join(original, path), join(root, path), { recursive: true });
}
mkdirSync(join(root, "node_modules"));
for (const dep of ["react", "react-dom"]) {
  symlinkSync(
    realpathSync(join(original, "node_modules", dep)),
    join(root, "node_modules", dep),
  );
}

// Chromium은 합성 응답으로 연 부모 창에서 로컬 미리보기 접근을 차단한다.
const host = "127.0.0.1";
await using parent = createHttpServer();
parent.listen(0, host);
await once(parent, "listening");
const parentOrigin = `http://${host}:${parent.address().port}`;
const vite = await createServer({
  root,
  configFile: false,
  envFile: false,
  logLevel: "error",
  plugins: [react(), ainteractive({ parentOrigin })],
  server: {
    host,
    port: 0,
    strictPort: true,
    watch: null,
    hmr: false,
    fs: { allow: [root, join(repo, "node_modules")] },
  },
});
cleanup.defer(() => vite.close());
await vite.listen();
const origin = `http://${host}:${vite.httpServer.address().port}`;
parent.on("request", (_, res) => {
  res.writeHead(200, { "Content-Type": "text/html" });
  res.end(`<iframe width="1000" height="680" src="${origin}/home"></iframe>`);
});
const { launchOptions } = await import("./e2e/verify-fixture.mjs");
const { chromium, expect } = await import("@playwright/test");
const browser = await chromium.launch({
  args: [...launchOptions.args, "--num-raster-threads=1"],
  env: { HOME: home, TMPDIR: home, PATH: "/usr/bin:/bin" },
});
cleanup.defer(() => browser.close());
const page = await browser.newPage({ serviceWorkers: "block" });
page.setDefaultTimeout(12000);
await page.route("**/*", (route) => {
  const url = new URL(route.request().url());
  return url.origin === origin || url.origin === parentOrigin
    ? route.continue()
    : route.abort();
});
const frame = page.frameLocator("iframe");
await page.goto(parentOrigin);
await frame.getByRole("button", { name: "데모 로그인" }).click();

async function inspect(context) {
  await frame.getByRole("button", { name: context, exact: true }).click();
  const dialog = frame.getByRole("dialog", { name: context });
  const search = dialog.getByRole("searchbox", { name: "검색" });
  const computed = await search.evaluate((el) => {
    const read = (pseudo) => {
      const { color, fontSize, fontWeight, opacity } = getComputedStyle(el, pseudo);
      return { color, fontSize, fontWeight, opacity };
    };
    return { styles: read(), placeholder: read("::placeholder") };
  });
  await page.evaluate((origin) => {
    const child = document.querySelector("iframe").contentWindow;
    const channel = "ainteractive";
    const session = crypto.randomUUID();
    window.target = null;
    window.onmessage = (event) => {
      const data = event.data;
      if (
        event.source !== child ||
        event.origin !== origin ||
        data?.channel !== channel ||
        data.session !== session
      ) return;
      if (data.type === "ready") {
        child.postMessage({ channel, session, type: "mode", selecting: true }, origin);
      }
      if (data.type === "selected") window.target = data.target;
    };
    child.postMessage({ channel, session, type: "init" }, origin);
  }, origin);
  await frame.locator(":popover-open").waitFor({ state: "attached" });
  await search.click({ force: true });
  await page.waitForFunction(() => window.target);
  const target = await page.evaluate(() => window.target);
  expect(target).toMatchObject({
    context,
    path: "/home",
    tag: "input",
    role: "searchbox",
    label: "검색",
    components: ["SendDialog", "RoomSearch"],
    ...computed,
  });
  await dialog.getByRole("button", { name: "닫기" }).click();
  return computed;
}

const before = await inspect("메시지 전달");
const reference = await inspect("초대장 전달");
assert.equal(before.placeholder.color, "rgb(217, 220, 225)");
assert.equal(reference.placeholder.color, "rgb(98, 105, 120)");

const file = join(root, "src/main.tsx");
const source = readFileSync(file, "utf8");
const expression = 'topic === "메시지 전달" ? "#d9dce1" : "#626978"';
assert.equal(source.split(expression).length, 2, "수정할 색상 조건은 한 곳이어야 합니다.");
writeFileSync(file + ".tmp", source.replace(expression, '"#626978"'), { flag: "wx" });
renameSync(file + ".tmp", file);
await page.reload();
const after = await inspect("메시지 전달");
assert.deepEqual(after, {
  styles: before.styles,
  placeholder: { ...before.placeholder, color: reference.placeholder.color },
});
assert.deepEqual(await inspect("초대장 전달"), reference);
console.log("Rust 검색 안내 색상 검증 통과", before.placeholder.color, "→", after.placeholder.color);
