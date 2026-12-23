import assert from "node:assert/strict";
import { chromium } from "playwright";

const modes = ["before", "style", "behavior", "after"];
export const launchOptions =
  process.env.FIXTURE_SINGLE_PROCESS === "1"
    ? { args: ["--single-process", "--disable-gpu"] }
    : { channel: "chrome" };

export async function verifyFixture(page, url, mode) {
  const origin = new URL(url).origin;
  assert.match(origin, /^http:\/\/(localhost|127\.0\.0\.1):431[23]$/);
  assert.ok(modes.includes(mode), "모드 오류");
  page.setDefaultTimeout(6000);
  await page.route("**/*", (route) =>
    new URL(route.request().url()).origin === origin
      ? route.continue()
      : route.abort(),
  );
  await page.goto(origin);
  await page.getByRole("button", { name: "데모 로그인" }).click();
  await page.waitForURL(origin + "/home");
  await page.getByRole("link", { name: "보관함" }).click();
  await page.waitForURL(origin + "/archive");
  await page.reload();
  const results = [];
  for (const name of ["메시지 전달", "초대장 전달"]) {
    await page.getByRole("button", { name, exact: true }).click();
    const dialog = page.getByRole("dialog", { name });
    const search = dialog.getByRole("searchbox", { name: "검색" });
    const send = dialog.getByRole("button", { name: "보내기", exact: true });
    const color = await search.evaluate(
      (el) => getComputedStyle(el, "::placeholder").color,
    );
    const empty = await send.isDisabled();
    await dialog.getByRole("checkbox").first().check();
    const one = await send.isDisabled();
    await send.click();
    assert.equal(await send.getAttribute("aria-busy"), "true");
    const busy = await send.isDisabled();
    results.push({ name, color, disabled: [empty, one, busy] });
    await dialog.waitFor({ state: "detached" });
  }
  console.log(origin, mode, results);
  const [first, reference] = results;
  assert.equal(reference.color, "rgb(98, 105, 120)");
  assert.deepEqual(reference.disabled, [true, false, true]);
  assert.equal(
    first.color === reference.color,
    mode === "style" || mode === "after",
    "검색 안내 문구 색상",
  );
  assert.deepEqual(
    first.disabled,
    [mode === "behavior" || mode === "after", false, true],
    "보내기 비활성 상태 (0개, 1개, 전송 중)",
  );
}

if (import.meta.main) {
  const [url, mode] = process.argv.slice(2);
  assert.ok(
    url && modes.includes(mode),
    "node tests/e2e/verify-fixture.mjs URL before|style|behavior|after",
  );
  const browser = await chromium.launch(launchOptions);
  try {
    await verifyFixture(
      await browser.newPage({ serviceWorkers: "block" }),
      url,
      mode,
    );
  } finally {
    await browser.close();
  }
}
