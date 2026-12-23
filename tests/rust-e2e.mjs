// FIXTURE_SINGLE_PROCESS=1 node tests/rust-e2e.mjs
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { createServer } from "node:net";
import { join, resolve } from "node:path";
import { ainteractive } from "../packages/vite-plugin/index.mjs";

const repo = resolve(import.meta.dirname, "..");
const binary = join(repo, "target/debug/ai-server");
const webPort = Number(process.env.AINTERACTIVE_WEB_PORT ?? 4710);
const apiPort = Number(process.env.AINTERACTIVE_PORT ?? 4711);
const web = "http://localhost:" + webPort;
const host = "127.0.0.1";
const ports = [webPort, apiPort, 4712, 4713];
assert.equal(new Set(ports).size, 4, "테스트 포트 중복");
for (const port of ports) {
  assert(
    Number.isInteger(port) &&
      port >= 1024 &&
      port <= 65535 &&
      (port < 4310 || port > 4313),
    "테스트 전용 포트를 지정하세요.",
  );
}
for (const file of [
  binary,
  ...["web", "inspector"].flatMap((name) => [
    join(repo, "public/pkg", name + ".js"),
    join(repo, "public/pkg", name + "_bg.wasm"),
  ]),
]) {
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
const home = mkdtempSync(join(base, "rust-e2e-"));
await using cleanup = new AsyncDisposableStack();
cleanup.defer(() => rmSync(home, { recursive: true, force: true }));
Object.assign(process.env, {
  TMPDIR: home,
  GOMAXPROCS: "1",
  RAYON_NUM_THREADS: "1",
  FIXTURE_SINGLE_PROCESS: "1",
  DEBUG: "",
  PWDEBUG: "0",
});
const { chromium, expect: check } = await import("@playwright/test");
const expect = check.configure({ timeout: 12000 });
const projects = [
  {
    name: "모래 서재",
    folder: "project-a",
    port: 4712,
    disabled: false,
    body: "선택 전에는 보내기를 막아 주세요.",
  },
  {
    name: "초록 정원",
    folder: "project-b",
    port: 4713,
    disabled: true,
    body: "선택 전에는 비활성 이유를 보여 주세요.",
  },
];

async function preview({ folder, port }) {
  const original = join(repo, "fixtures", folder);
  const root = join(home, "fixtures", folder);
  const require = createRequire(join(original, "package.json"));
  const { createServer } = await import(require.resolve("vite"));
  const { default: react } = await import(
    require.resolve("@vitejs/plugin-react")
  );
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
  const vite = await createServer({
    root,
    configFile: false,
    envFile: false,
    logLevel: "error",
    plugins: [react(), ainteractive({ parentOrigin: web })],
    server: {
      host,
      port,
      strictPort: true,
      watch: null,
      hmr: false,
      fs: { allow: [root, join(repo, "node_modules")] },
    },
  });
  cleanup.defer(() => vite.close());
  await vite.listen();
  return { root, origin: "http://" + host + ":" + port };
}

function startServer() {
  const bin = join(home, "bin");
  mkdirSync(bin, { mode: 0o700 });
  const fake = new URL("./fixtures/rust-codex.mjs", import.meta.url);
  writeFileSync(
    join(bin, "codex"),
    "#!" +
      process.execPath +
      "\nimport(" +
      JSON.stringify(fake.href) +
      ").catch(() => process.exit(1));\n",
    { mode: 0o700 },
  );
  symlinkSync("/usr/bin/true", join(bin, "hc"));
  // macOS script는 소켓을 표준 입력으로 받으면 제어 터미널을 만들지 못한다.
  const terminal = spawn("/usr/bin/script", ["-q", "/dev/null", binary], {
    cwd: repo,
    stdio: ["ignore", "pipe", "ignore"],
    env: {
      PATH: bin,
      HOME: home,
      TMPDIR: home,
      AINTERACTIVE_HOME: home,
      AINTERACTIVE_PORT: String(apiPort),
      AINTERACTIVE_WEB_PORT: String(webPort),
      RAYON_NUM_THREADS: "1",
      TOKIO_WORKER_THREADS: "1",
    },
  });
  const closed = once(terminal, "close");
  cleanup.defer(async () => {
    terminal.kill();
    await closed;
  });
  // 승인 코드는 메모리에서만 한 번 소비한다. 터미널 내용을 출력하지 않는다.
  let pending = "";
  terminal.stdout.setEncoding("utf8").on("data", (chunk) => {
    pending = (pending + chunk).slice(-1024);
  });
  return async (input) => {
    const pattern = /승인 코드[^\r\n]*?\b([a-f0-9]{32})\b/i;
    await expect
      .poll(() => pattern.test(pending), { message: "로컬 승인 코드 대기" })
      .toBe(true);
    const code = pattern.exec(pending)[1];
    pending = "";
    await input.fill(code).catch(() => {
      throw Error("승인 코드 입력 실패");
    });
  };
}

const button = (scope, name) =>
  scope.getByRole("button", { name, exact: true });
async function smoke() {
  cpSync(join(repo, "tsconfig.base.json"), join(home, "tsconfig.base.json"));
  for (const project of projects)
    Object.assign(project, await preview(project));
  const approve = startServer();
  await expect
    .poll(() => existsSync(join(home, "tasks.sqlite")), {
      message: "격리 DB 생성",
    })
    .toBe(true);
  await expect
    .poll(
      async () => {
        try {
          const r = await fetch(web + "/api/projects", {
            redirect: "error",
            signal: AbortSignal.timeout(1500),
          });
          return r.ok && (await r.json()).length === 0;
        } catch {
          return false;
        }
      },
      { message: "Rust 웹 서버와 빈 프로젝트 목록 확인" },
    )
    .toBe(true);

  const browser = await chromium.launch({
    args: ["--single-process", "--disable-gpu", "--num-raster-threads=1"],
    env: { HOME: home, TMPDIR: home, PATH: "/usr/bin:/bin" },
  });
  cleanup.defer(() => browser.close());
  const page = await browser.newPage({
    viewport: { width: 1440, height: 960 },
    serviceWorkers: "block",
  });
  page.setDefaultTimeout(12000);
  const allowed = new Set([web, ...projects.map((p) => p.origin)]);
  await page.route("**/*", (route) =>
    allowed.has(new URL(route.request().url()).origin)
      ? route.continue()
      : route.abort(),
  );
  await page.goto(web);
  const switcher = page.getByLabel("프로젝트 전환");
  const frame = page.frameLocator("iframe");
  const dialog = frame.getByRole("dialog", { name: "메시지 전달" });
  const send = button(dialog, "보내기");
  const card = page.getByRole("article");
  const get = (path) =>
    page.evaluate(async (path) => (await fetch(path)).json(), path);
  let posts = 0;
  page.on("request", (r) => {
    if (r.method() === "POST" && r.url().endsWith("/annotations")) posts++;
  });
  for (const [index, p] of projects.entries()) {
    p.threadName = p.name + " 검토";
    p.threadId = randomUUID();
    const register = button(page, "프로젝트 등록");
    const approval = page.getByLabel("프로젝트 승인 코드");
    await expect(approval).toBeHidden();
    await page.getByLabel("프로젝트 이름").fill(p.name);
    await page.getByLabel("개발 서버 주소").fill(p.origin);
    await page.getByLabel("로컬 저장소 경로").fill(p.root);
    await page.getByLabel("Codex 대화 제목").fill(p.threadName);
    await page.getByLabel("Codex 대화 ID").fill(p.threadId);
    await register.click();
    await expect(approval).toBeVisible();
    await expect(approval).toHaveAttribute("type", "password");
    assert.equal((await get("/api/projects")).length, index);
    await approve(approval);
    await register.click();
    await expect(page.getByText("첫 댓글을 남겨보세요")).toBeVisible();
    p.id = await switcher.inputValue();
    assert.match(p.id, /^[0-9a-f-]{36}$/);
    writeFileSync(join(home, "expected.json"), JSON.stringify(p), {
      mode: 0o600,
    });
    const path = "/api/projects/" + p.id + "/annotations";
    await button(frame, "데모 로그인").click();
    await button(frame, "메시지 전달").click();
    await expect(send).toBeEnabled({ enabled: !p.disabled });
    const search = dialog.getByRole("searchbox");
    await search.fill("비공개입력");
    await search.evaluate(() => {
      document.cookie =
        "demo=private_test; Path=/; SameSite=None; Secure; Partitioned";
      history.replaceState(null, "", "/home?demo=private_query");
    });
    await button(page, "요소 선택").click();
    await expect
      .poll(() =>
        send.evaluate((el) => {
          const r = el.getBoundingClientRect();
          return !el.contains(
            document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2),
          );
        }),
      )
      .toBe(true);
    await send.evaluate((_, origin) => {
      parent.postMessage(
        { channel: "ainteractive", type: "cancel", session: "wrong" },
        origin,
      );
    }, web);
    await send.click({ force: true });
    await page.getByLabel("댓글 내용").fill(p.body);
    await expect(send).toHaveAttribute("aria-busy", "false");
    await expect(dialog.getByRole("status")).toHaveText("0개 선택");
    assert.deepEqual(await get(path), []);
    assert.equal(posts, index);
    const [response] = await Promise.all([
      page.waitForResponse(
        (r) => r.url() === web + path && r.request().method() === "POST",
      ),
      button(page, "댓글 등록").click(),
    ]);
    assert(response.ok(), "댓글 등록 실패 " + response.status());
    assert.doesNotMatch(
      response.request().postData(),
      /비공개입력|private_test|private_query/,
    );
    const { id, target } = await response.json();
    expect(target).toMatchObject({
      path: "/home",
      context: "메시지 전달",
      label: "보내기",
      tag: "button",
      viewport: {
        width: Number(await page.getByLabel("너비").inputValue()),
        height: Number(await page.getByLabel("높이").inputValue()),
      },
      attributes: { disabled: String(p.disabled), "aria-busy": "false" },
    });
    await expect(card).toHaveCount(1);
    await expect(card).toContainText(p.body);
    await expect(card).toContainText(
      p.threadName + "에서 작업을 시작했습니다.",
    );
    await expect(card).toContainText(/작업 중.*검증 중.*확인 요청/s);
    await expect(card).toContainText("src/main.tsx");
    await expect(card).toContainText("통과");
    await expect(button(card, "해결")).toBeEnabled();
    await expect(send).toHaveAttribute("aria-busy", "false");
    const items = await get(path);
    assert.equal(items.length, 1);
    assert.equal(items[0].id, id);
    assert.deepEqual(
      items[0].events.map((e) => e.status),
      ["queued", "dispatched", "in_progress", "verifying", "review_required"],
    );
    const rejected = await page.evaluate(
      async ({ id, target }) => {
        const { csrf } = await (await fetch("/api/health")).json();
        const results = [];
        for (const change of [
          { attributes: { value: "입력값" } },
          { attributes: { "aria-busy": "임의 문자열" } },
          { path: "/home?demo=private_query" },
          { selector: "input[value]" },
        ]) {
          const result = await fetch("/api/annotations/" + id, {
            method: "PATCH",
            headers: {
              "X-CSRF-Token": csrf,
              "Content-Type": "application/json",
            },
            body: JSON.stringify({ target: { ...target, ...change } }),
          });
          results.push(result.status);
        }
        return results;
      },
      { id, target },
    );
    assert.deepEqual(rejected, [400, 400, 400, 400]);
    assert.deepEqual((await get(path))[0].target, target);
    if (p.disabled) {
      await search.fill("");
      await expect(approval).toHaveCount(0);
      await page.screenshot({
        path: join(repo, "docs/evidence/rust-workspace.png"),
        animations: "disabled",
      });
    }
    await button(card, "해결").click();
    await expect(page.getByText("미해결 댓글이 없습니다")).toBeVisible();
    await page.reload();
    await button(page, /^해결\s*1$/).click();
    await expect(card).toContainText(p.body);
    await card.getByText(p.body, { exact: true }).click();
    await button(card, "다시 열기").click();
    await expect
      .poll(async () => (await get(path))[0].status)
      .toBe("review_required");
    await button(page, /^전체\s*1$/).click();
    await expect(card).toContainText(p.body);
    await frame.getByRole("link", { name: "보관함" }).click();
    await frame.getByRole("link", { name: "홈으로" }).click();
    await button(frame, "초대장 전달").click();
    await expect(card).toContainText("대상 확인 필요");
    await button(frame, "닫기").click();
    await button(frame, "메시지 전달").click();
    assert(
      await send.evaluate(
        () =>
          document.cookie.includes("demo=private_test") &&
          sessionStorage.demo === "yes",
      ),
      "미리보기 쿠키 또는 로그인 세션 유실",
    );
    await expect(card).not.toContainText("대상 확인 필요");
    const detail = button(card, "대상 보기");
    if (await detail.isVisible())
      await card.getByText(p.body, { exact: true }).click();
    await expect(detail).toBeHidden();
    // 닫힌 섀도 DOM의 핀을 실제 버튼 우측 상단에서 클릭한다.
    await expect
      .poll(() =>
        send.evaluate((el) => {
          const r = el.getBoundingClientRect();
          return document
            .elementFromPoint(r.right - 2, r.top + 4)
            ?.matches(":popover-open");
        }),
      )
      .toBe(true);
    const rect = await send.boundingBox();
    await page.mouse.click(rect.x + rect.width - 2, rect.y + 4);
    await expect(detail).toBeVisible();
    await button(card, "해결").click();
    await expect.poll(async () => (await get(path))[0].status).toBe("resolved");
    await switcher.selectOption({ label: "모든 프로젝트" });
    await expect(page.getByText(p.body, { exact: true })).toBeVisible();
  }
  assert.equal(posts, 2);
  await page.getByRole("link", { name: /모래 서재.*127\.0\.0\.1/ }).click();
  await button(page, /^전체\s*1$/).click();
  await expect(card).toHaveCount(1);
  await expect(card).toContainText(projects[0].body);
  await expect(card).not.toContainText(projects[1].body);

  const project = projects[0];
  const path = "/api/projects/" + project.id + "/annotations";
  const body = "검색과 보내기 상태를 함께 확인해 주세요.";
  writeFileSync(
    join(home, "expected.json"),
    JSON.stringify({ ...project, body }),
    { mode: 0o600 },
  );
  const waitForShield = () =>
    expect
      .poll(() =>
        send.evaluate((el) => {
          const r = el.getBoundingClientRect();
          return !el.contains(
            document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2),
          );
        }),
      )
      .toBe(true);
  await button(frame, "메시지 전달").click();
  await button(page, "댓글").click();
  await waitForShield();
  const search = dialog.getByRole("searchbox");
  const countLabel = page.locator(".notice span");
  const finish = page.locator("[data-action=finish-selection]");
  const comment = page.getByLabel("댓글 내용");
  for (const [element, modifier, count] of [
    [send, "Control", 1],
    [search, "Meta", 2],
    [send, "Control", 1],
    [send, "Meta", 2],
  ]) {
    await element.click({ force: true, modifiers: [modifier] });
    await expect(countLabel).toHaveText(`${count} / 20개 선택`);
  }
  await expect(comment).toBeHidden();
  await expect(finish).toHaveAccessibleName("댓글 작성");
  await expect(finish).toBeEnabled();
  await finish.click();
  await expect(comment).toBeFocused();
  await expect(page.locator(".compose .targets li")).toHaveCount(2);
  await comment.fill(body);
  await expect(send).toHaveAttribute("aria-busy", "false");
  assert.equal(posts, 2);
  const [created] = await Promise.all([
    page.waitForResponse(
      (r) => r.url() === web + path && r.request().method() === "POST",
    ),
    button(page, "댓글 등록").click(),
  ]);
  assert(created.ok());
  const { id, target } = await created.json();
  expect(target).toMatchObject({
    path: "/",
    tag: "input",
    label: "검색",
    context: "메시지 전달",
    additionalTargets: [
      { path: "/", tag: "button", label: "보내기", context: "메시지 전달" },
    ],
  });
  assert(!("additionalTargets" in target.additionalTargets[0]));
  assert.deepEqual(created.request().postDataJSON().target, target);
  await expect(card).toHaveCount(1);
  await expect(card).toContainText(
    project.threadName + "에서 작업을 시작했습니다.",
  );
  await expect(button(card, "해결")).toBeEnabled();
  assert.equal(posts, 3);

  // 재선택용 픽스처에서만 닫힌 섀도 루트를 보관해 실제 강조선을 확인한다.
  await page.addInitScript((origin) => {
    if (location.origin !== origin || window === window.top) return;
    const attachShadow = Element.prototype.attachShadow;
    Element.prototype.attachShadow = function (options) {
      const root = attachShadow.call(this, options);
      if (options.mode === "closed") window.__inspectorRoot = root;
      return root;
    };
  }, project.origin);
  await page.reload();
  await expect(card).toContainText(body);
  await expect(card).toContainText("요소 2개");
  await expect(card).toHaveAttribute("data-id", id);
  await expect(card.locator(".summary i")).toHaveText("2");
  const items = await get(path);
  assert.equal(items.length, 2);
  assert.deepEqual(items.find((item) => item.id === id).target, target);

  // 축소된 미리보기에서 닫기와 보내기만 드래그해 같은 댓글에 다시 연결한다.
  await page.locator("[data-action=desktop]").click();
  await button(frame, "메시지 전달").click();
  await card.getByText(body, { exact: true }).click();
  await button(card, "재선택").click();
  await waitForShield();
  const viewport = await page.locator("iframe").boundingBox();
  const buttons = dialog.locator("footer button");
  const { start, first, both, y } = await buttons.evaluateAll(
    ([close, send], box) => {
      const a = close.getBoundingClientRect();
      const b = send.getBoundingClientRect();
      const x = (point) => box.x + (point * box.width) / innerWidth;
      return {
        start: x(a.left + 10),
        first: x(a.right - 10),
        both: x(b.right - 10),
        y: box.y + ((a.top + a.height / 2) * box.height) / innerHeight,
      };
    },
    viewport,
  );
  const visibleOutlines = () =>
    buttons.evaluateAll((nodes) => {
      const marks = [...window.__inspectorRoot.querySelectorAll("div")].filter(
        (el) => {
          const style = getComputedStyle(el);
          return (
            el.checkVisibility({ opacityProperty: true, visibilityProperty: true }) &&
            style.outlineStyle === "solid" &&
            parseFloat(style.outlineWidth) > 0 &&
            style.outlineColor !== "rgba(0, 0, 0, 0)"
          );
        },
      );
      // 드래그 영역 자체의 테두리는 버튼 전체 경계와 일치하지 않는다.
      return nodes.map((node) => {
        const rect = node.getBoundingClientRect();
        return marks.some((mark) => {
          const outline = mark.getBoundingClientRect();
          return ["left", "top", "right", "bottom"].every(
            (edge) => Math.abs(outline[edge] - rect[edge]) < 1,
          );
        });
      });
    });
  await page.mouse.move(start, y);
  await page.mouse.down();
  for (const count of [1, 2, 1, 2]) {
    await page.mouse.move(count === 1 ? first : both, y, { steps: 10 });
    await expect(countLabel).toHaveText(`${count} / 20개 드래그 중`);
    await expect(finish).toBeDisabled();
    await expect.poll(visibleOutlines).toEqual([true, count === 2]);
    assert.equal(posts, 3);
  }
  await page.mouse.up();
  await expect(page.locator(".compose .targets li")).toHaveCount(2);
  const [changed] = await Promise.all([
    page.waitForResponse(
      (r) =>
        r.url() === web + "/api/annotations/" + id &&
        r.request().method() === "PATCH",
    ),
    button(page, "대상 변경").click(),
  ]);
  assert(changed.ok());
  expect(await changed.json()).toMatchObject({
    id,
    body,
    target: {
      path: "/",
      selector: "button",
      additionalTargets: [{ path: "/", tag: "button", label: "보내기" }],
    },
  });
  await expect(dialog.getByRole("status")).toHaveText("0개 선택");
  await expect(send).toHaveAttribute("aria-busy", "false");
  assert.equal(posts, 3);
}

await smoke();
console.log("Rust 화면 댓글 E2E 통과");
