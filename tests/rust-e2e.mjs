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
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { ainteractive } from "../packages/vite-plugin/index.mjs";

const repo = resolve(import.meta.dirname, "..");
const binary = join(repo, "target/debug/ai-server");
const captureSettings = process.env.AINTERACTIVE_CAPTURE_SETTINGS;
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
  join(repo, "target/debug/ai"),
  join(repo, "target/debug/ai-worker"),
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
  for (const tool of ["codex", "hc", "agy"]) {
    writeFileSync(
      join(bin, tool),
      `#!${process.execPath}\nimport(${JSON.stringify(fake.href)}).catch(() => process.exit(1));\n`,
      { mode: 0o700 },
    );
  }
  // macOS script는 소켓을 표준 입력으로 받으면 제어 터미널을 만들지 못한다.
  const terminal = spawn("/usr/bin/script", ["-q", "/dev/null", binary], {
    cwd: repo,
    stdio: ["ignore", "pipe", "ignore"],
    env: {
      PATH: bin,
      HOME: home,
      TMPDIR: home,
      AINTERACTIVE_HOME: home,
      AINTERACTIVE_TEST_RESOURCES: "ready",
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

async function assertSettingsLayout(settings, needsApproval = false) {
  const layout = await settings.evaluate((dialog, approval) => {
    const fields = dialog.querySelector(".exec-scroll");
    const controls = [
      dialog.querySelector("[data-action=close-settings]"),
      dialog.querySelector(".primary"),
    ];
    if (approval) controls.push(dialog.querySelector("#approval input"));
    const box = dialog.getBoundingClientRect();
    const visible = () => controls.every((control) => {
      const r = control.getBoundingClientRect();
      return r.width > 0 && r.height > 0 &&
        r.left >= Math.max(0, box.left) && r.right <= Math.min(innerWidth, box.right) &&
        r.top >= Math.max(0, box.top) && r.bottom <= Math.min(innerHeight, box.bottom) &&
        control.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2));
    });
    const start = fields.scrollTop;
    fields.scrollTop = 0;
    const atTop = visible();
    fields.scrollTop = fields.scrollHeight;
    const atBottom = visible();
    const scrollable = fields.scrollTop > 0;
    fields.scrollTop = start;
    return {
      atTop, atBottom,
      mobileScroll: innerWidth > 600 || scrollable,
      noOverflow: dialog.scrollHeight <= dialog.clientHeight + 1 &&
        [dialog, fields].every((el) => el.scrollWidth <= el.clientWidth + 1),
    };
  }, needsApproval);
  assert.deepEqual(layout, { atTop: true, atBottom: true, mobileScroll: true, noOverflow: true });
}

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

  const agentsRes = await fetch(web + "/api/agents", {
    redirect: "error",
    signal: AbortSignal.timeout(5000),
  });
  assert(agentsRes.ok, "에이전트 목록 조회 실패 " + agentsRes.status);
  const agentsBody = await agentsRes.json();
  assert(Array.isArray(agentsBody.agents));
  for (const entry of agentsBody.agents) {
    assert.equal(
      entry.available,
      false,
      "격리 환경에서 실제 에이전트에 연결되면 안 됩니다.",
    );
  }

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
  const reviewDir =
    process.env.AINTERACTIVE_REVIEW_DIR ??
    (captureSettings
      ? mkdtempSync("/private/tmp/ainteractive-settings-")
      : join(realpathSync(tmpdir()), "ainteractive-rust-e2e-review"));
  mkdirSync(reviewDir, { recursive: true, mode: 0o700 });
  const reviewShots = [];
  const saveReviewShot = async (name, options = {}) => {
    const file = join(reviewDir, name);
    await page.screenshot({
      path: file,
      animations: "disabled",
      ...options,
    });
    reviewShots.push(file);
  };

  const catalogBase = {
    codexModels: [
      { id: "gpt-5.4", name: "GPT-5.4", efforts: ["low", "medium", "high"] },
      {
        id: "gpt-5.3-codex",
        name: "GPT-5.3 Codex",
        efforts: ["low", "medium", "high", "xhigh"],
      },
    ],
    geminiModels: [
      {
        id: "gemini-4-neon-medium",
        name: "Gemini Neon (Medium)",
        efforts: [],
      },
      { id: "gemini-4-neon-high", name: "Gemini Neon (High)", efforts: [] },
    ],
  };
  const makeCatalog = (codexRemaining, geminiRemaining) => ({
    agents: [
      {
        agent: "codex",
        available: true,
        models: catalogBase.codexModels,
        remaining: codexRemaining,
        resetAt: 1798588800,
      },
      {
        agent: "gemini",
        available: true,
        models: catalogBase.geminiModels,
        remaining: geminiRemaining,
        resetAt: 1798675200,
      },
    ],
  });
  const catalogSnapshots = [makeCatalog(40, 85), makeCatalog(25, 75)];
  if (!captureSettings) catalogSnapshots[0].agents[1].available = false;
  let agentCatalogCalls = 0;
  let waitingProject;
  let captureProject;
  const allowed = new Set([web, ...projects.map((p) => p.origin)]);
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (captureProject && url.origin === web && route.request().method() === "GET") {
      if (url.pathname === "/api/projects") return route.fulfill({ json: [captureProject] });
      if (url.pathname === "/api/projects/" + captureProject.id + "/annotations")
        return route.fulfill({ json: [] });
    }
    if (waitingProject && url.origin === web && url.pathname === "/api/scheduler" &&
        route.request().method() === "GET") {
      return route.fulfill({ json: {
        maxLeads: 4, maxWorkers: 5, activeLeads: 1, activeWorkers: 2,
        active: [
          { projectId: waitingProject, annotationId: "abcd1234", jobId: "lead-001",
            role: "lead", agent: "codex", model: "", effort: "", status: "워커 결과 대기" },
          { projectId: waitingProject, annotationId: "abcd1234", jobId: "work-001",
            role: "worker", agent: "codex", model: "gpt-5.4", effort: "high", status: "수정 중" },
          { projectId: waitingProject, annotationId: "abcd1234", jobId: "work-002",
            role: "worker", agent: "", model: "", effort: "", status: "선택 중" },
        ],
        resource: { ready: false, reason: "메모리 부족", cpuPercent: 88,
          availableMb: 540, pressure: "높음", swapMb: null, swapDeltaMb: null },
        queue: [
          { projectId: waitingProject, annotationId: "abcd1234", role: "worker",
            reason: "전체 워커 한도 대기" },
          { projectId: waitingProject, annotationId: "efgh1234", role: "supervisor",
            reason: "기존 대화에 알림 전달 대기" },
        ],
      } });
    }
    if (url.origin === web && url.pathname === "/api/agents") {
      const snapshot =
        catalogSnapshots[
          Math.min(agentCatalogCalls, catalogSnapshots.length - 1)
        ];
      agentCatalogCalls++;
      return route.fulfill({
        status: 200,
        headers: {
          "content-type": "application/json",
          "cache-control": "no-store",
        },
        body: JSON.stringify(snapshot),
      });
    }
    return allowed.has(url.origin) ? route.continue() : route.abort();
  });
  if (captureSettings) await page.addInitScript(() => localStorage.setItem("ainteractive.language", "ko"));
  if (captureSettings) {
    const { name, root, origin } = projects[0];
    captureProject = { id: randomUUID(), name, root, origin, threadId: randomUUID(), threadName: name + " 검토" };
    await page.goto(web + "/projects/" + captureProject.id);
    await expect(page.locator("#address [role=status]")).toHaveText("연결됨");
    await button(page, "모델 설정").click();
    const settings = page.getByRole("dialog", { name: "프로젝트 설정" });
    await expect(settings.locator("#agent-status")).toContainText("잔여 40%");
    await expect(settings.locator('select[name="leadAgent"]')).toHaveValue("codex");
    await assertSettingsLayout(settings);
    await saveReviewShot("settings-desktop.png");
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(settings).toBeVisible();
    await assertSettingsLayout(settings);
    await saveReviewShot("settings-mobile.png");
    console.log("프로젝트 설정 캡처", reviewShots.join(", "));
    if (captureSettings === "only") return;
    await page.setViewportSize({ width: 1440, height: 960 });
    captureProject = undefined;
    agentCatalogCalls = 0;
  }
  await page.goto(web);
  if (!captureSettings) {
    await expect(page.locator("h1")).toHaveText("Projects");
    await button(page, "Settings").click();
    const language = page.locator("#scheduler .language .dropdown");
    await expect(language).toHaveText("English");
    for (const [name, code, heading] of [
      ["日本語", "ja", "プロジェクト"],
      ["简体中文", "zh-CN", "项目"],
      ["Español", "es", "Proyectos"],
      ["English", "en", "Projects"],
      ["한국어", "ko", "프로젝트"],
    ]) {
      await language.click();
      await page.getByRole("option", { name, exact: true }).click();
      await expect(page.locator("html")).toHaveAttribute("lang", code);
      await expect(page.locator("h1")).toHaveText(heading);
      await expect(language).toHaveText(name);
    }
    agentCatalogCalls = 0;
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("lang", "ko");
    await page.waitForFunction(() => document.querySelector("#agent-status")?.textContent.includes("잔여"));
  }
  const section = (name) => button(page.locator("#settings nav"), name).click();
  const openRegistration = () => button(page, "프로젝트 등록").click();
  await openRegistration();
  // 신규 실행 설정 UI: 콜드 스타트 카탈로그 표시 및 수동 새로고침 갱신 검증
  const agentStatus = page.locator("#agent-status");
  await expect(agentStatus).toContainText("잔여 40%");
  await expect(agentStatus).toContainText("잔여 85%");
  assert.equal(agentCatalogCalls, 1);
  const orchAgent = page.locator('select[name="orchAgent"]');
  if (!captureSettings) await expect(orchAgent.locator('[value=gemini]')).toHaveCount(0);
  await page.locator("#refresh-agents").click();
  await expect(agentStatus).toContainText("잔여 25%");
  await expect(agentStatus).toContainText("잔여 75%");
  assert.equal(agentCatalogCalls, 2);
  await expect(orchAgent.locator('[value=gemini]')).toHaveCount(1);
  const switcher = page.locator("header select");
  const trigger = (select) => select.locator("xpath=preceding-sibling::button[1]");
  const pick = async (select, value) => {
    const label = await select.evaluate((field, v) =>
      [...field.options].find((option) => option.value === v).text, value);
    await trigger(select).click();
    await page.getByRole("option", { name: label, exact: true }).click();
    await expect(page.getByRole("listbox")).toHaveCount(0);
  };
  const frame = page.frameLocator("iframe");
  const dialog = frame.getByRole("dialog", { name: "메시지 전달" });
  const send = button(dialog, "보내기");
  const card = page.getByRole("article");
  const get = (path) =>
    page.evaluate(async (path) => (await fetch(path)).json(), path);
  const field = (name) => page.locator(`select[name="${name}"]`);
  const scheduler = page.locator("#scheduler");
  await expect(scheduler).toContainText("전체 리드 0/2 · 워커 0/3");
  await button(page, "닫기").click();
  await button(page,"설정").click();
  const maxLead = trigger(field("globalMaxLeads"));
  await maxLead.click();
  await maxLead.press("End");
  await maxLead.press("Escape");
  await expect(page.getByRole("listbox")).toHaveCount(0);
  await expect(scheduler).toBeVisible();
  await expect(field("globalMaxLeads")).toHaveValue("2");
  await maxLead.press("4");
  await maxLead.press("Enter");
  await expect(maxLead).toHaveText("4");
  await pick(field("globalMaxWorkers"), "5");
  await button(scheduler, "전체 한도 저장").click();
  await expect(scheduler).toContainText("전체 리드 0/4 · 워커 0/5");
  await expect.poll(() => get("/api/scheduler")).toMatchObject({
    maxLeads: 4, maxWorkers: 5, resource: { ready: true },
  });
  await button(page,"닫기").click();
  const defaultLead = { agent: "codex", model: "", effort: "" };
  const waitForNotice = (id) => expect.poll(
    () => existsSync(join(home, id + ".notice")),
    { timeout: 30000, message: "감독 대화의 비동기 상태 조회" },
  ).toBe(true);
  let posts = 0;
  page.on("request", (r) => {
    if (r.method() === "POST" && r.url().endsWith("/annotations")) posts++;
  });
  for (const [index, p] of projects.entries()) {
    p.threadName = p.name + " 검토";
    p.threadId = randomUUID();
    await openRegistration();
    const register = button(page, "등록 후 열기");
    const approval = page.getByLabel("프로젝트 승인 코드");
    await expect(approval).toBeHidden();
    await expect(field("leadAgent")).toHaveValue("codex");
    await expect(field("leadModel")).toHaveValue("");
    await expect(field("leadEffort")).toHaveValue("");
    await expect(field("maxLeads")).toHaveValue("1");
    await expect(field("maxWorkersPerLead")).toHaveValue("1");
    await page.getByLabel("프로젝트 이름").fill(p.name);
    await page.getByLabel("개발 서버 주소").fill(p.origin);
    await page.getByLabel("로컬 저장소 경로").fill(p.root);
    await page.getByLabel("Codex 대화 제목").fill(p.threadName);
    await page.getByLabel("Codex 대화 ID").fill(p.threadId);
    if (index === 0) {
      // 독립 오케스트레이터 + 동적 워커 추가·중복 경고·삭제·순서 변경(Gemini Neon High vs Codex), 모바일 레이아웃 검증
      const orchModel = page.locator('select[name="orchModel"]');
      const orchEffort = page.locator('select[name="orchEffort"]');
      const usageMode = page.locator(
        '[data-action="exec-mode"][data-mode="usage"]',
      );
      const workerCards = page.locator("#worker-list .exec-card");
      const workerSelect = (idx, field) =>
        page.locator(
          `select[data-worker-field="${field}"][data-idx="${idx}"]`,
        );
      const addGemini = page.locator(
        'button[data-action="add-worker"][data-agent="gemini"]',
      );

      await pick(orchAgent, "gemini");
      await expect(page.getByLabel("Gemini 대화 ID")).toHaveValue("");
      await expect(orchModel).toHaveValue("gemini-4-neon-high");
      await expect(orchEffort).toBeDisabled();
      await expect(trigger(orchEffort)).toBeDisabled();
      await pick(orchAgent, "codex");
      await expect(page.getByLabel("Codex 대화 ID")).toHaveValue(p.threadId);
      const modelPicker = trigger(orchModel);
      await modelPicker.click();
      await expect(page.getByRole("option", { selected: true })).toHaveText("세션 기본값 (상속)");
      await saveReviewShot("dropdown.png");
      await modelPicker.press("ArrowDown");
      await expect(page.locator("#dropdown-list [data-active]")).toHaveText("GPT-5.4");
      await modelPicker.press("ArrowDown");
      await modelPicker.press("Enter");
      await expect(orchModel).toHaveValue("gpt-5.3-codex");
      await expect(orchEffort.locator('option[value="xhigh"]')).toHaveCount(1);
      await pick(orchEffort, "xhigh");
      await saveReviewShot("register.png");
      await section("워커");
      await usageMode.click();
      await expect(usageMode).toHaveAttribute("aria-pressed", "true");
      await expect(page.locator("#fixed-picker")).toBeHidden();
      await expect(page.locator("#worker-add")).toBeVisible();
      await expect(page.locator("#worker-count")).toHaveText("1 / 8");
      await expect(workerCards).toHaveCount(1);
      await expect(workerCards.nth(0)).toContainText("1순위");
      await expect(workerCards.nth(0)).toContainText("Codex");
      await expect(
        page.locator('button[data-action="remove-worker"][data-idx="0"]'),
      ).toBeDisabled();

      await pick(workerSelect(0, "model"), "gpt-5.4");
      await expect(trigger(workerSelect(0, "model"))).toBeFocused();
      await pick(workerSelect(0, "effort"), "medium");
      await addGemini.click();
      await expect(page.locator("#worker-count")).toHaveText("2 / 8");
      await expect(workerCards).toHaveCount(2);
      await expect(workerCards.nth(1)).toContainText("2순위");
      await expect(workerCards.nth(1)).toContainText("Gemini");
      await expect(workerSelect(1, "model")).toHaveValue("gemini-4-neon-high");

      // 중복 워커 추가 시 경고 표시 및 삭제 후 해제 검증
      await addGemini.click();
      await expect(page.locator("#worker-count")).toHaveText("3 / 8");
      await expect(page.locator("#worker-dup")).toBeVisible();
      await page
        .locator('button[data-action="remove-worker"][data-idx="2"]')
        .click();
      await expect(page.locator("#worker-count")).toHaveText("2 / 8");
      await expect(page.locator("#worker-dup")).toBeHidden();

      // 순서 변경(Gemini를 1순위로 이동) 검증
      await page
        .locator(
          'button[data-action="move-worker"][data-idx="1"][data-dir="up"]',
        )
        .click();
      await expect(workerCards.nth(0)).toContainText("1순위");
      await expect(workerCards.nth(0)).toContainText("Gemini");
      await expect(workerSelect(0, "model")).toHaveValue("gemini-4-neon-high");
      await expect(workerCards.nth(1)).toContainText("2순위");
      await expect(workerCards.nth(1)).toContainText("Codex");
      await expect(workerSelect(1, "model")).toHaveValue("gpt-5.4");
      await expect(workerSelect(1, "effort")).toHaveValue("medium");
      await saveReviewShot("config-desktop.png", { fullPage: true });

      await section("기본 정보");
      // 모바일(390x844)에서 실행 설정 폼이 가로 넘침 없이 1열로 정리되는지 확인한다.
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(page.locator("#exec-setup")).toBeVisible();
      const mobileLayout = await page.evaluate(() => {
        const status = document.querySelector("#agent-status");
        const orchGrid = document.querySelector("#exec-setup .exec-grid");
        const chips = [
          ...document.querySelectorAll("#agent-status .exec-chip"),
        ].map((el) => el.getBoundingClientRect());
        return {
          overflow: document.documentElement.scrollWidth - window.innerWidth,
          statusCols: getComputedStyle(status)
            .gridTemplateColumns.trim()
            .split(/\s+/).length,
          orchCols: getComputedStyle(orchGrid)
            .gridTemplateColumns.trim()
            .split(/\s+/).length,
          stackedChips:
            chips.length === 2 && chips[1].top >= chips[0].bottom - 1,
        };
      });
      assert(
        mobileLayout.overflow <= 1,
        "모바일 폼 가로 넘침: " + mobileLayout.overflow,
      );
      assert.equal(mobileLayout.statusCols, 1, "모바일 상태 칩 1열 레이아웃");
      assert.equal(mobileLayout.orchCols, 1, "모바일 모델/강도 1열 레이아웃");
      assert.equal(mobileLayout.stackedChips, true, "모바일 상태 칩 세로 배치");
      await saveReviewShot("config-mobile.png", { fullPage: true });
      await trigger(orchModel).click();
      const menu = page.getByRole("listbox");
      await expect(menu).toBeVisible();
      const bounds = await menu.boundingBox();
      assert(bounds.x >= 0 && bounds.y >= 0 && bounds.x + bounds.width <= 390 &&
        bounds.y + bounds.height <= 844);
      await saveReviewShot("dropdown-mobile.png");
      await page.locator("#settings-title").click();
      await expect(menu).toHaveCount(0);
      await page.setViewportSize({ width: 1440, height: 960 });
    }
    await register.click();
    await expect(approval).toBeVisible();
    await expect(approval).toHaveAttribute("type", "password");
    assert.equal((await get("/api/projects")).length, index);
    await approve(approval);
    await register.click();
    await expect(page.getByText("아직 작업이 없습니다")).toBeVisible();
    p.id = await switcher.inputValue();
    assert.match(p.id, /^[0-9a-f-]{36}$/);
    if (index === 0) {
      const saved = (await get("/api/projects")).find(
        (item) => item.id === p.id,
      );
      assert.deepEqual(saved.execution, {
        orchestrator: {
          agent: "codex",
          model: "gpt-5.3-codex",
          effort: "xhigh",
        },
        lead: defaultLead,
        maxLeads: 1,
        maxWorkersPerLead: 1,
        mode: "usage",
        workers: [
          { agent: "gemini", model: "gemini-4-neon-high", effort: "" },
          { agent: "codex", model: "gpt-5.4", effort: "medium" },
        ],
        backend: "herdr",
      });
      // 프로젝트 수정 화면으로 다시 열어 저장된 실행 설정이 그대로 복원되는지 검증한다.
      waitingProject = p.id;
      await pick(switcher, "");
      await expect(page.locator("#list")).toContainText(
        "잔여량 우선 · Gemini / Codex",
      );
      await expect(scheduler.locator("#scheduler-active li")).toHaveCount(3);
      await expect(scheduler).toContainText(p.name + " · 워커 · 수정 중");
      waitingProject = undefined;
      await page
        .locator(`button[data-action="edit"][data-id="${p.id}"]`)
        .click();
      await expect(page.locator("#settings-title")).toHaveText("프로젝트 설정");
      await saveReviewShot("settings-orchestrator.png");
      await expect(page.locator('select[name="orchModel"]')).toHaveValue(
        "gpt-5.3-codex",
      );
      await expect(page.locator('select[name="orchEffort"]')).toHaveValue(
        "xhigh",
      );
      await expect(
        page.locator('[data-action="exec-mode"][data-mode="usage"]'),
      ).toHaveAttribute("aria-pressed", "true");
      await expect(page.locator("#worker-count")).toHaveText("2 / 8");
      await expect(page.locator("#worker-dup")).toBeHidden();
      await section("워커");
      const editCards = page.locator("#worker-list .exec-card");
      await expect(editCards).toHaveCount(2);
      await expect(editCards.nth(0)).toContainText("1순위");
      await expect(editCards.nth(0)).toContainText("Gemini");
      await expect(
        page.locator('select[data-worker-field="model"][data-idx="0"]'),
      ).toHaveValue("gemini-4-neon-high");
      await expect(editCards.nth(1)).toContainText("2순위");
      await expect(editCards.nth(1)).toContainText("Codex");
      await expect(
        page.locator('select[data-worker-field="model"][data-idx="1"]'),
      ).toHaveValue("gpt-5.4");
      await expect(
        page.locator('select[data-worker-field="effort"][data-idx="1"]'),
      ).toHaveValue("medium");

      // 작업 전달 테스트를 위해 오케스트레이터만 세션 기본값으로 복원한다.
      await section("오케스트레이터");
      await pick(page.locator('select[name="orchModel"]'), "");
      await pick(page.locator('select[name="orchEffort"]'), "");
      const saveEdit = button(page, "설정 저장");
      await saveEdit.click();
      await expect(approval).toBeVisible();
      await approve(approval);
      await saveEdit.click();
      await expect(page.locator("#settings")).toBeHidden();
      await page.getByRole("link", {name:/모래 서재.*127/}).click();
      await expect(page.getByText("아직 작업이 없습니다")).toBeVisible();
      const restored = (await get("/api/projects")).find(
        (item) => item.id === p.id,
      );
      assert.deepEqual(restored.execution, {
        orchestrator: { agent: "codex", model: "", effort: "" },
        lead: defaultLead,
        maxLeads: 1,
        maxWorkersPerLead: 1,
        mode: "usage",
        workers: [
          { agent: "gemini", model: "gemini-4-neon-high", effort: "" },
          { agent: "codex", model: "gpt-5.4", effort: "medium" },
        ],
        backend: "herdr",
      });
    } else {
      const legacyDefault = (await get("/api/projects")).find(
        (item) => item.id === p.id,
      );
      assert.equal(legacyDefault.execution, undefined);
    }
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
    await page.getByLabel("작업 내용").fill(p.body);
    if (index === 0) {
      const before = await send.evaluate(() => performance.timeOrigin);
      const settings = page.getByRole("dialog", { name: "프로젝트 설정" });
      const openSettings = button(page, "프로젝트 설정");
      await expect(scheduler).toContainText("전체 리드 0/4 · 워커 0/5");
      await openSettings.click();
      await expect(settings.getByLabel("프로젝트 이름")).toHaveValue(p.name);
      await section("전체 설정");
      await pick(field("language"), "es");
      await expect(page.locator("#settings-title")).toHaveText("Ajustes del proyecto");
      await expect(page.locator("#compose textarea")).toHaveValue(p.body);
      await expect(page.locator("#compose textarea")).toHaveAttribute("aria-label", "Descripción de la tarea");
      await expect(page.locator(".tools [data-action=select]")).toHaveText("Añadir tarea");
      await pick(field("language"), "ko");
      await pick(field("globalMaxWorkers"), "7");
      waitingProject = p.id;
      await section("리드");
      await expect(settings).toBeVisible();
      await expect(settings.locator("#agent-status")).toContainText("잔여 75%");
      await expect(settings.locator("#worker-count")).toHaveText("2 / 8");
      await expect(field("leadAgent")).toHaveValue("codex");
      await pick(field("leadModel"), "gpt-5.3-codex");
      await pick(field("leadEffort"), "xhigh");
      await expect(field("orchModel")).toHaveValue("");
      await expect(field("orchEffort")).toHaveValue("");
      await expect(scheduler).toContainText("메모리 부족");
      await expect(scheduler).toContainText("전체 워커 한도 대기");
      await expect(scheduler).toContainText("감독자 대기");
      const active = scheduler.locator("#scheduler-active li");
      await expect(active).toHaveCount(3);
      await expect(active.nth(0)).toContainText(p.name + " · 리드 · 워커 결과 대기");
      await expect(active.nth(1)).toContainText("Codex · gpt-5.4 · 추론 강도 높음 (high)");
      await expect(active.nth(2)).toContainText("에이전트·모델 선택 대기");
      await expect(field("globalMaxWorkers")).toHaveValue("7");
      waitingProject = undefined;
      await page.keyboard.press("Escape");
      await expect(settings).toBeHidden();
      await expect(openSettings).toBeFocused();
      await expect(page.getByLabel("작업 내용")).toHaveValue(p.body);
      await button(page, "모델 설정").click();
      await expect(field("leadModel")).toHaveValue("");
      await pick(orchAgent, "gemini");
      await expect(field("orchEffort")).toBeDisabled();
      await expect(field("leadAgent")).toHaveValue("codex");
      p.threadId = randomUUID();
      p.threadName = p.name + " Gemini 감독";
      p.orchestrator = { agent: "gemini", model: "gemini-4-neon-high", effort: "" };
      await settings.getByLabel("Gemini 대화 제목").fill(p.threadName);
      await settings.getByLabel("Gemini 대화 ID").fill(p.threadId);
      await section("리드");
      await pick(field("leadAgent"), "gemini");
      await expect(field("leadModel")).toHaveValue("gemini-4-neon-high");
      await expect(field("leadEffort")).toBeDisabled();
      await pick(field("leadModel"), "gemini-4-neon-medium");
      await saveReviewShot("settings-lead.png");
      await section("동시 실행");
      await pick(field("maxLeads"), "8");
      await pick(field("maxWorkersPerLead"), "2");
      await section("워커");
      await button(settings, "새로고침").click();
      await expect(button(settings, "새로고침")).toBeEnabled();
      const save = button(settings, "설정 저장");
      await assertSettingsLayout(settings);
      await save.click();
      await expect(approval).toBeVisible();
      await expect(approval).toBeFocused();
      await assertSettingsLayout(settings, true);
      await page.setViewportSize({ width: 390, height: 844 });
      await assertSettingsLayout(settings, true);
      await expect(approval).toBeFocused();
      await page.setViewportSize({ width: 1440, height: 960 });
      await approve(approval);
      const [patch] = await Promise.all([
        page.waitForResponse((r) => r.url() === web + "/api/projects/" + p.id &&
          r.request().method() === "PATCH"),
        save.click(),
      ]);
      assert(patch.ok());
      assert.deepEqual(Object.keys(patch.request().postDataJSON()).sort(), ["approvalCode", "execution", "threadId", "threadName"]);
      await expect(settings).toBeHidden();
      p.lead = { agent: "gemini", model: "gemini-4-neon-medium", effort: "" };
      const updated = (await get("/api/projects")).find((item) => item.id === p.id);
      assert.equal(updated.threadId, p.threadId);
      await expect(page.getByText("Gemini · " + p.threadName, { exact: true })).toBeVisible();
      assert.deepEqual(updated.execution, {
        orchestrator: p.orchestrator, lead: p.lead, maxLeads: 8, maxWorkersPerLead: 2,
        mode: "usage", backend: "herdr",
        workers: [
          { agent: "gemini", model: "gemini-4-neon-high", effort: "" },
          { agent: "codex", model: "gpt-5.4", effort: "medium" },
        ],
      });
      await openSettings.click();
      await expect(orchAgent).toHaveValue("gemini");
      await expect(field("orchModel")).toHaveValue(p.orchestrator.model);
      await expect(field("leadAgent")).toHaveValue("gemini");
      await expect(field("leadModel")).toHaveValue(p.lead.model);
      await expect(field("maxLeads")).toHaveValue("8");
      await expect(field("maxWorkersPerLead")).toHaveValue("2");
      await button(settings, "닫기").click();
      await expect(field("globalMaxWorkers")).toHaveValue("7");
      await expect(settings).toBeHidden();
      await expect(page.getByLabel("작업 내용")).toHaveValue(p.body);
      await expect(search).toHaveValue("비공개입력");
      assert.equal(await send.evaluate(() => performance.timeOrigin), before);
      assert.equal((await get("/api/scheduler")).maxWorkers, 5);
    }
    writeFileSync(join(home, "expected.json"), JSON.stringify(p), {
      mode: 0o600,
    });
    await expect(send).toHaveAttribute("aria-busy", "false");
    await expect(dialog.getByRole("status")).toHaveText("0개 선택");
    assert.deepEqual(await get(path), []);
    assert.equal(posts, index);
    const [response] = await Promise.all([
      page.waitForResponse(
        (r) => r.url() === web + path && r.request().method() === "POST",
      ),
      button(page, "추가").click(),
    ]);
    assert(response.ok(), "추가 실패 " + response.status());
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
    await waitForNotice(id);
    const history = page.locator("#history");
    await button(page, "작업 기록").click();
    await expect(history).toContainText("리드가 작업 범위를 확인합니다.");
    await expect(history).toContainText(/작업 중.*검증 중.*검토 필요/s);
    await expect(history).toContainText("src/main.tsx");
    await page.locator('[data-action="checks"]').click();
    await expect(page.locator("#checks")).toContainText("통과");
    await expect(page.locator("#checks")).toContainText("보내기 버튼 상태 | 선택 전 비활성 확인");
    await saveReviewShot("checks.png");
    await page.locator('[data-action="checks"]').click();
    await expect(history).toContainText("실행 워커");
    const expectedWorker =
      index === 0
        ? {
            agent: "gemini",
            model: "gemini-4-neon-high",
            label: "Gemini · gemini-4-neon-high",
            reason: "잔여량 우선 선택: Gemini",
          }
        : {
            agent: "codex",
            model: "gpt-5.4",
            label: "Codex · gpt-5.4",
            reason: "고정 실행: Codex",
          };
    await expect(history).toContainText(expectedWorker.label);
    await expect(history).toContainText(expectedWorker.reason);
    await expect(button(card, "작업 완료")).toBeEnabled();
    await expect(send).toHaveAttribute("aria-busy", "false");
    const items = await get(path);
    assert.equal(items.length, 1);
    assert.equal(items[0].id, id);
    assert.equal(items[0].workflowVersion, 3);
    assert.match(items[0].terminalId, /^ai-[0-9a-f]{24}$/);
    assert.deepEqual(items[0].files, ["src/main.tsx"]);
    assert.deepEqual(items[0].checks, [
      { name: "보내기 버튼 상태 | 선택 전 비활성 확인", status: "passed" },
    ]);
    expect(items[0].worker).toMatchObject({
      agent: expectedWorker.agent,
      model: expectedWorker.model,
      reason: expectedWorker.reason,
      checks: [{ name: "타입 검사", status: "passed" }],
    });
    assert.deepEqual(
      items[0].events.map((e) => e.status),
      [
        "queued",
        "dispatched",
        "in_progress",
        "in_progress",
        "in_progress",
        "in_progress",
        "verifying",
        "verifying",
        "review_required",
      ],
    );
    if (index === 0) {
      await saveReviewShot("workspace-worker-card.png");
    }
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
      await expect(approval).toBeHidden();
      if (process.env.AINTERACTIVE_UPDATE_EVIDENCE === "1") {
        await page.screenshot({
          path: join(repo, "docs/evidence/rust-workspace.png"),
          animations: "disabled",
        });
      } else {
        await saveReviewShot("rust-workspace.png");
      }
    }
    await button(card, "작업 완료").click();
    await expect(page.getByText("미완료 작업이 없습니다")).toBeVisible();
    await page.reload();
    const filters = page.getByRole("group", { name: "작업 필터" });
    await expect(filters.getByRole("button")).toHaveText(["전체 1", "미완료 0", "완료 1"]);
    await expect(button(filters, "미완료 0")).toHaveAttribute("aria-pressed", "true");
    await button(filters, "완료 1").click();
    await expect(button(filters, "완료 1")).toHaveAttribute("aria-pressed", "true");
    await expect(card).toContainText(p.body);
    await card.getByText(p.body, { exact: true }).click();
    await button(card, "작업 재개").click();
    await expect
      .poll(async () => (await get(path))[0].status)
      .toBe("review_required");
    await button(filters, "전체 1").click();
    await expect(card).toContainText(p.body);
    await expect(card.locator(".reply")).toContainText("모의 검증을 마쳤습니다.");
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
    await button(card, "작업 완료").click();
    await expect.poll(async () => (await get(path))[0].status).toBe("resolved");
    await pick(switcher, "");
    await expect(page.getByText(p.body, { exact: true })).toBeVisible();
  }
  assert.equal(posts, 2);
  await expect(page.locator(".remaining")).toHaveText(["0건","0건"]);
  await saveReviewShot("home.png");
  await button(page,"설정").click();
  await section("오케스트레이터");
  for (const project of projects) {
    await pick(field("settingsProject"), project.id);
    await expect(orchAgent).toHaveValue(project.orchestrator?.agent ?? "codex");
    await expect(field("leadAgent")).toHaveValue(project.lead?.agent ?? "codex");
    await expect(page.locator('input[name="threadId"]')).toHaveValue(project.threadId);
  }
  await button(page,"닫기").click();
  await page.getByRole("link", { name: /모래 서재.*127\.0\.0\.1/ }).click();
  await button(page, "전체 1").click();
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
  await button(page, "작업 추가").click();
  await waitForShield();
  const search = dialog.getByRole("searchbox");
  const countLabel = page.locator(".notice span");
  const finish = page.locator("[data-action=finish-selection]");
  const comment = page.getByLabel("작업 내용");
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
  await expect(finish).toHaveAccessibleName("작업 작성");
  await expect(finish).toBeEnabled();
  await finish.click();
  await expect(comment).toBeFocused();
  await expect(page.locator(".compose .targets li")).toHaveCount(2);
  await page.getByLabel("작업명").fill("전달 대상 선택과 검색");
  await comment.fill(body);
  await saveReviewShot("add-task.png");
  await expect(send).toHaveAttribute("aria-busy", "false");
  assert.equal(posts, 2);
  const [created] = await Promise.all([
    page.waitForResponse(
      (r) => r.url() === web + path && r.request().method() === "POST",
    ),
    button(page, "추가").click(),
  ]);
  assert(created.ok());
  const { id, title, target } = await created.json();
  assert.equal(title, "전달 대상 선택과 검색");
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
  await waitForNotice(id);
  await expect(page.locator("#history")).toContainText("리드가 작업 범위를 확인합니다.");
  await expect(button(card, "작업 완료")).toBeEnabled();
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
  await expect(card).toContainText("전달 대상 선택과 검색");
  await expect(card).toContainText("요소 2개");
  await expect(card).toHaveAttribute("data-id", id);
  await expect(card.locator(".summary i")).toHaveText("2");
  for (const width of [820, 790, 390, 320]) {
    await page.setViewportSize({width, height: width >= 790 ? 600 : 844});
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
    assert(overflow <= 1, "작업 화면 가로 넘침 " + width + ": " + overflow);
    if (width === 820 || width === 390) await saveReviewShot("work-" + width + ".png");
  }
  await page.setViewportSize({width:1440, height:960});
  const items = await get(path);
  assert.equal(items.length, 2);
  const grouped = items.find((item) => item.id === id);
  assert.deepEqual(grouped.target, target);
  assert.equal(grouped.workflowVersion, 3);
  assert.equal(grouped.worker.agent, "gemini");
  assert.equal(grouped.worker.model, "gemini-4-neon-high");

  // 축소된 미리보기에서 닫기와 보내기만 드래그해 같은 작업에 다시 연결한다.
  await page.locator("[data-action=panel]").click();
  await expect(page.locator(".panel")).toBeHidden();
  await page.locator("[data-action=panel]").click();
  await page.locator("[data-action=laptop]").click();
  await expect(page.getByLabel("너비")).toHaveValue("1366");
  await page.locator("[data-action=rotate]").click();
  await expect(page.getByLabel("높이")).toHaveValue("1366");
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
    title,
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
  await pick(switcher, "");
  const recent = page.locator("#recent").getByText(title,{exact:true});
  await expect(recent).toBeVisible();
  await expect(page.locator("#list .project").filter({hasText:projects[0].name}).locator(".remaining")).toHaveText("1건");
  await saveReviewShot("home.png");
  await recent.click();
  await expect(page.locator("article.active")).toHaveAttribute("data-id",id);
  await expect(button(card, "작업 취소")).toHaveCount(0);
  const submitTask = async (p, body) => {
    const task = { id: randomUUID(), target, body };
    const status = await page.evaluate(async ({ path, task }) => {
      const { csrf } = await (await fetch("/api/health")).json();
      return (await fetch(path, {
        method: "POST",
        headers: { "X-CSRF-Token": csrf, "Content-Type": "application/json" },
        body: JSON.stringify(task),
      })).status;
    }, { path: "/api/projects/" + p.id + "/annotations", task });
    assert.equal(status, 200);
    return card.filter({ hasText: body });
  };
  const runningBody = "실행 중 취소 확인";
  writeFileSync(join(home, "expected.json"), JSON.stringify({ ...project, body: runningBody, holdWorker: true }));
  const running = await submitTask(project, runningBody);
  await expect.poll(() => existsSync(join(home, "live.json"))).toBe(true);
  await running.locator(".summary").click();
  const cancel = button(running, "작업 취소");
  page.once("dialog", (d) => d.dismiss());
  await cancel.click();
  await expect(cancel).toBeEnabled();
  page.once("dialog", (d) => d.accept());
  await cancel.click();
  await expect(running.locator(".badge")).toHaveText("취소됨");
  await expect(cancel).toHaveCount(0);
  await expect(button(running, "재시도")).toBeEnabled();
  assert.equal((await get("/api/scheduler")).activeWorkers, 0);

  const other = projects[1];
  await page.goto(web + "/projects/" + other.id);
  const pendingBody = "접수 전 취소 확인";
  writeFileSync(join(home, "expected.json"), JSON.stringify({ ...other, body: pendingBody, holdDelivery: true }));
  const pending = await submitTask(other, pendingBody);
  await expect(pending.locator(".badge")).toHaveText("접수 대기");
  const queued = await submitTask(other, "전달 전 취소 확인");
  await expect(queued.locator(".badge")).toHaveText("전달 대기");
  for (const entry of [queued, pending]) {
    await entry.locator(".summary").click();
    page.once("dialog", (d) => d.accept());
    await button(entry, "작업 취소").click();
    await expect(entry.locator(".badge")).toHaveText("취소됨");
    await expect(button(entry, "재시도")).toBeEnabled();
  }
  console.log("검토용 임시 스크린샷:", reviewShots.join(", "));
}

await smoke();
if (captureSettings !== "only") console.log("Rust 화면 작업 E2E 통과");
