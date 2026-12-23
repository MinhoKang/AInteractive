import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { resolve } from "node:path";

const dir = mkdtempSync(resolve(import.meta.dirname, ".probe-frame-"));
process.env.TMPDIR = dir;
const servers = [];
async function serve(html) {
  const server = createServer((_, res) => {
    res
      .writeHead(200, { "content-type": "text/html; charset=utf-8" })
      .end(html());
  });
  servers.push(server);
  await new Promise((ok, fail) =>
    server.once("error", fail).listen(0, "127.0.0.1", ok),
  );
  return "http://127.0.0.1:" + server.address().port;
}

let browser;
try {
  const { chromium, webkit } = await import("playwright");
  const host = await serve(
    () => `
    <output></output><iframe></iframe><script>
      const frame = document.querySelector('iframe')
      const session = crypto.randomUUID()
      const target = '${target}'
      frame.onload = () => frame.contentWindow.postMessage({type:'hello',session}, target)
      onmessage = ({origin, source, data}) => {
        if (origin !== target || source !== frame.contentWindow || data?.session !== session ||
            data.type !== 'state' || typeof data.login !== 'boolean' || typeof data.modal !== 'boolean') return
        document.querySelector('output').textContent = JSON.stringify([data.login,data.modal])
      }
      frame.src = target
    </script>`,
  );
  const target = await serve(
    () => `
    <button id="login">로그인</button><button id="show" disabled>열기</button>
    <dialog>메시지 전달</dialog><script>
      const modal = document.querySelector('dialog')
      const showButton = document.querySelector('#show')
      let session
      function report() {
        const login = sessionStorage.getItem('login') === 'yes'
        showButton.disabled = !login
        parent.postMessage({type:'state', session, login, modal:modal.open}, '${host}')
      }
      onmessage = ({origin, source, data}) => {
        if (origin !== '${host}' || source !== parent || data?.type !== 'hello' ||
            typeof data.session !== 'string' || !data.session) return
        session = data.session
        report()
      }
      document.querySelector('#login').onclick = () => { sessionStorage.setItem('login','yes'); report() }
      showButton.onclick = () => { modal.showModal(); report() }
    </script>`,
  );
  assert.notEqual(host, target);
  browser = await (process.env.PROBE_WEBKIT ? webkit : chromium).launch({
    headless: true,
    args:
      !process.env.PROBE_WEBKIT && process.env.FIXTURE_SINGLE_PROCESS === "1"
        ? ["--single-process", "--disable-gpu"]
        : undefined,
    executablePath: process.env.PROBE_WEBKIT || process.env.PROBE_CHROMIUM,
    env: {
      ...process.env,
      HOME: dir,
      TMPDIR: dir,
      XDG_CACHE_HOME: dir,
      XDG_CONFIG_HOME: dir,
    },
  });
  const page = await browser.newPage();
  page.setDefaultTimeout(10000);
  const state = (login, modal) =>
    page.getByText(JSON.stringify([login, modal]), { exact: true }).waitFor();
  await page.goto(host);
  await state(false, false);
  const frame = page.frameLocator("iframe");
  await frame.getByText("로그인").click();
  await state(true, false);
  await page.reload();
  await state(true, false);
  await frame.getByText("열기").click();
  await frame.getByRole("dialog").waitFor();
  await state(true, true);
  console.log(
    browser.browserType().name(),
    browser.version(),
    host,
    target,
    "연결, 새로고침 후 로그인 유지, 모달 열림 확인",
  );
} finally {
  try {
    await browser?.close();
  } finally {
    for (const server of servers) server.close();
    rmSync(dir, { recursive: true, force: true });
  }
}
