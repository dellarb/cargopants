/* Real-browser check of the host-only PocketBase console (D71).
 *
 * THE CHECK TO RE-RUN ON EVERY POCKETBASE UPGRADE. The console serves the stock PocketBase
 * dashboard signed in without giving the browser a native credential, which depends on
 * three undocumented behaviours of that dashboard: the key it keeps its auth state under
 * (`__pb_superusers__` + path), its startup `auth-refresh` that clears the state on a 401,
 * and its trust in a stored token's `exp`. This spec proves, in headless Chromium against a
 * real gateway and the pinned stock dashboard:
 *   - the dashboard button opens the intended app's stock console already signed in, and one
 *     harmless setting is changed through the dashboard's own UI;
 *   - no native credential reaches the browser (no JWT but the made-up one in any URL,
 *     header, body, storage or cookie visible to script; the cookie is HttpOnly);
 *   - app scoping (a second console replaces the first and reaches the other app);
 *   - host logout and expired host authorization cut the console off (and send the page to
 *     the dashboard sign-in, not to a console page);
 *   - the one automatic attempt falling back to the unmodified PocketBase login, and the
 *     manual "Use PocketBase login" option, behind the same gate.
 *
 * Exit codes: 0 pass, 1 failure, 2 harness unavailable (never a fake pass).
 * Env (scripts/console-browser-test.sh): DASHBOARD_URL (http://manage.example.test:PORT),
 *   CONSOLE_HOST, HOST_KEY, AGE_SESSIONS_CMD, DB_CMD, CONSOLE_COOKIE_NAME, EVIDENCE_DIR.
 */
"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const { execFileSync } = require("node:child_process");
const { loadPlaywrightCore, findChromium, storedZip } = require("./support.cjs");

const JWT = /eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}/g;
const SUPERUSER = { email: "console-admin@example.test", password: "synthetic-console-pw-24680" };

async function main() {
  const baseUrl = process.env.DASHBOARD_URL;
  const consoleHost = process.env.CONSOLE_HOST;
  const hostKey = process.env.HOST_KEY;
  const ageSessions = process.env.AGE_SESSIONS_CMD;
  const dbCmd = process.env.DB_CMD;
  const consoleCookie = process.env.CONSOLE_COOKIE_NAME;
  if (!baseUrl || !consoleHost || !hostKey || !ageSessions || !dbCmd || !consoleCookie) {
    console.error("DASHBOARD_URL, CONSOLE_HOST, HOST_KEY, AGE_SESSIONS_CMD, DB_CMD and CONSOLE_COOKIE_NAME are required (see scripts/console-browser-test.sh).");
    process.exit(2);
  }
  const evidenceDir = process.env.EVIDENCE_DIR || path.join(__dirname, "../../build/browser-evidence/console");
  fs.mkdirSync(evidenceDir, { recursive: true });
  const origin = new URL(baseUrl);
  const portSuffix = origin.port ? ":" + origin.port : "";
  const consoleOrigin = origin.protocol + "//" + consoleHost + portSuffix;

  const { chromium } = loadPlaywrightCore();
  const executablePath = findChromium();
  if (!executablePath) {
    console.error("No Chromium found under ~/.cache/ms-playwright (set CHROMIUM_PATH). Refusing to fake a pass.");
    process.exit(2);
  }

  // --- Provision two disposable apps over the API (a real PocketBase worker each).
  function api(method, apiPath, body, key) {
    return new Promise((resolve, reject) => {
      const data = body === undefined ? null : Buffer.isBuffer(body) ? body : Buffer.from(JSON.stringify(body));
      const req = http.request(
        {
          host: "127.0.0.1",
          port: Number(origin.port),
          method,
          path: apiPath,
          headers: Object.assign(
            { Host: origin.host, Authorization: "Bearer " + (key || hostKey) },
            data ? { "Content-Type": Buffer.isBuffer(body) ? "application/zip" : "application/json", "Content-Length": data.length } : {}
          ),
        },
        (res) => {
          const chunks = [];
          res.on("data", (c) => chunks.push(c));
          res.on("end", () => {
            const text = Buffer.concat(chunks).toString();
            let json = null;
            try { json = JSON.parse(text); } catch (_) { /* not JSON */ }
            resolve({ status: res.statusCode, json, text });
          });
        }
      );
      req.on("error", reject);
      if (data) req.write(data);
      req.end();
    });
  }
  const info = (await api("GET", "/api/v1/info")).json;
  const release = storedZip([
    {
      name: "manifest.json",
      data: Buffer.from(JSON.stringify({ version: "1.0.0", pocketbase: info.pocketbase_version, required_variables: ["CONSOLE_GREETING"], name: "Console fixture", description: "Console browser check" })),
    },
    { name: "pb_public/index.html", data: Buffer.from("<!doctype html><title>fixture</title>app content\n") },
  ]);
  assert.equal((await api("PATCH", "/api/v1/host/settings", { base_domain: "apps.example.test" })).status, 200);
  for (const app of ["notes", "sibling"]) {
    const created = await api("POST", "/api/v1/apps", { id: app, superuser: SUPERUSER });
    assert.equal(created.status, 201, created.text);
    assert.equal((await api("POST", `/api/v1/apps/${app}/releases`, release)).status, 201);
    assert.equal((await api("PATCH", `/api/v1/apps/${app}/variables`, { variables: { CONSOLE_GREETING: { value: "hello" } } })).status, 200);
    const active = await api("PUT", `/api/v1/apps/${app}/active`, { version: "1.0.0" });
    assert.equal(active.status, 200, active.text);
  }

  const browser = await chromium.launch({
    executablePath,
    args: ["--no-sandbox", `--host-resolver-rules=MAP ${origin.hostname} 127.0.0.1, MAP ${consoleHost} 127.0.0.1, MAP *.example.test 127.0.0.1`],
  });
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  page.setDefaultTimeout(30000);

  // Everything the browser is ever sent or sends on the console origin.
  const traffic = [];
  const seenRequests = [];
  context.on("response", async (res) => {
    if (!res.url().startsWith(consoleOrigin)) return;
    let body = "";
    try { body = (await res.body()).toString("utf8"); } catch (_) { /* redirects, streams */ }
    traffic.push({ url: res.url(), headers: JSON.stringify(res.headers()), body });
  });
  context.on("request", (req) => {
    if (req.url().startsWith(consoleOrigin)) seenRequests.push({ url: req.url(), headers: JSON.stringify(req.headers()), body: req.postData() || "" });
  });
  const reset = () => { traffic.length = 0; seenRequests.length = 0; };

  let passed = 0;
  async function step(name, fn) {
    try {
      await fn();
      passed++;
      console.log("PASS " + name);
    } catch (err) {
      console.error("FAIL " + name + ": " + (err && err.message ? err.message.split("\n")[0] : err));
      for (const p of context.pages()) await p.screenshot({ path: path.join(evidenceDir, "failure-" + context.pages().indexOf(p) + ".png") }).catch(() => {});
      throw err;
    }
  }

  async function signIn() {
    await page.goto(baseUrl + "/");
    await page.locator('input[type="password"]').first().fill(hostKey);
    await page.getByRole("button", { name: "Sign in" }).click();
    await page.getByRole("heading", { name: "Apps" }).waitFor();
  }
  async function openApp(app) {
    await page.goto(baseUrl + "/#/apps/" + app);
    await page.getByRole("heading", { name: app }).waitFor();
  }
  async function clickConsole(button) {
    const [popup] = await Promise.all([context.waitForEvent("page"), page.locator(`button[data-console="${button}"]`).click()]);
    await popup.waitForLoadState("domcontentloaded");
    return popup;
  }
  // The stock dashboard is signed in when its sidebar (collections / settings) is rendered.
  async function waitSignedIn(popup) {
    await popup.waitForURL((u) => u.origin === consoleOrigin && u.pathname === "/_/" && !u.hash.includes("login"), { timeout: 30000 });
    await popup.getByText("Settings", { exact: true }).first().waitFor({ timeout: 30000 });
  }
  async function waitLoginForm(popup) {
    await popup.waitForURL((u) => u.origin === consoleOrigin && u.hash.includes("login"), { timeout: 30000 });
    await popup.locator('input[type="password"]').first().waitFor({ timeout: 30000 });
  }
  const consoleJson = (popup, p, init) =>
    popup.evaluate(async ({ p, init }) => {
      const res = await fetch(p, init);
      let body = null;
      try { body = await res.json(); } catch (_) { /* none */ }
      return { status: res.status, body };
    }, { p, init });

  let notes;
  let fake;

  await step("the dashboard offers the console button only because the host enabled it", async () => {
    await signIn();
    await openApp("notes");
    await page.locator('button[data-console="automatic"]').waitFor();
    assert.equal(await page.locator('button[data-console="automatic"]').innerText(), "Open PocketBase Admin");
    assert.equal(await page.locator('button[data-console="native"]').innerText(), "Use PocketBase login");
  });

  await step("Open PocketBase Admin lands on the app's stock dashboard already signed in", async () => {
    reset();
    notes = await clickConsole("automatic");
    await waitSignedIn(notes);
    assert.equal(new URL(notes.url()).origin, consoleOrigin, "the console is its own origin");
    assert.equal(await notes.evaluate(() => document.querySelector('script[src="/__console/seed.js"]') !== null), true);
    await notes.screenshot({ path: path.join(evidenceDir, "console-signed-in.png") });
  });

  await step("one harmless setting changes through the stock dashboard's own UI", async () => {
    await notes.goto(consoleOrigin + "/_/#/settings");
    const name = notes.locator('input[name="meta.appName"], #meta\\.appName, input[id*="appName" i]').first();
    await name.waitFor();
    await name.fill("Console browser proof");
    await notes.getByRole("button", { name: /Save changes/i }).click();
    await notes.waitForFunction(async () => (await fetch("/api/settings").then((r) => r.json())).meta.appName === "Console browser proof");
    await notes.screenshot({ path: path.join(evidenceDir, "console-setting-saved.png") });
  });

  await step("no native credential reaches the browser", async () => {
    // Give the dashboard a moment of ordinary traffic first.
    await notes.goto(consoleOrigin + "/_/#/collections");
    await notes.waitForTimeout(1500);
    const stored = await notes.evaluate(() => ({
      local: Object.fromEntries(Object.entries(localStorage)),
      session: Object.fromEntries(Object.entries(sessionStorage)),
      cookie: document.cookie,
      url: location.href,
    }));
    assert.equal(stored.cookie, "", "no cookie is visible to script");
    assert.deepEqual(Object.keys(stored.session), []);
    const cookies = (await context.cookies()).filter((c) => c.name === consoleCookie);
    assert.equal(cookies.length, 1);
    assert.equal(cookies[0].httpOnly, true);
    assert.equal(cookies[0].sameSite, "Strict");
    assert.equal(cookies[0].path, "/");
    assert.ok(cookies[0].expires < Date.now() / 1000 + 20 * 60 + 60, "the console cookie lives at most 20 minutes");
    const everything = [
      JSON.stringify(stored),
      ...traffic.map((t) => t.url + "\n" + t.headers + "\n" + t.body),
      ...seenRequests.map((r) => r.url + "\n" + r.headers + "\n" + r.body),
    ].join("\n");
    const tokens = new Set(everything.match(JWT) || []);
    assert.equal(tokens.size, 1, "exactly one token-shaped value, the made-up one: " + tokens.size);
    fake = [...tokens][0];
    const claims = JSON.parse(Buffer.from(fake.split(".")[1], "base64url").toString());
    assert.equal(claims.refreshable, false);
    assert.equal(claims.id, "hostconsole0001");
    assert.ok(claims.exp * 1000 < Date.now() + 20 * 60 * 1000 + 60000, "expires with the console session");
    assert.equal(/\b[0-9a-f]{48}\b/.test(everything), false, "no managed password shape");
    assert.equal(/managed-[0-9a-f]{32}/.test(everything), false, "no managed identity email");
    // Public admin routing is unchanged: the app's own hostname still blocks the native
    // API, with or without the made-up token (that the worker itself refuses the made-up
    // value is pinned in the e2e group, which can reach the worker directly).
    const worker = await new Promise((resolve, reject) => {
      http.get({ host: "127.0.0.1", port: Number(origin.port), path: "/api/settings", headers: { Host: "notes.apps.example.test", Authorization: fake } }, (res) => { res.resume(); resolve(res.statusCode); }).on("error", reject);
    });
    assert.equal(worker, 403);
    fs.writeFileSync(path.join(evidenceDir, "storage-and-urls.json"), JSON.stringify({ stored: { ...stored, local: Object.keys(stored.local) }, tokensSeen: tokens.size }, null, 2));
  });

  await step("the console is scoped to one app: a second console replaces the first and reaches the other app", async () => {
    await page.bringToFront();
    await openApp("sibling");
    const sibling = await clickConsole("automatic");
    await waitSignedIn(sibling);
    const settings = await consoleJson(sibling, "/api/settings");
    assert.equal(settings.status, 200);
    assert.notEqual(settings.body.meta.appName, "Console browser proof", "the sibling's own PocketBase answered");
    // The first tab's session is closed; it is not silently re-pointed at the sibling.
    const stale = await consoleJson(notes, "/api/settings");
    assert.equal(stale.status === 200 && stale.body.meta.appName !== "Console browser proof", false, "the replaced tab must not act on the sibling");
    // A replaced tab is sent back to the dashboard when it is used again.
    await notes.evaluate(() => window.dispatchEvent(new Event("focus")));
    await notes.waitForURL((u) => u.origin === origin.origin, { timeout: 15000 });
    await sibling.close();
    await notes.close();
  });

  await step("host logout cuts the console off and sends the page to the dashboard sign-in", async () => {
    await openApp("notes");
    const tab = await clickConsole("automatic");
    await waitSignedIn(tab);
    assert.equal((await consoleJson(tab, "/api/settings")).status, 200);
    await page.bringToFront();
    await page.getByRole("button", { name: /sign out/i }).click();
    await page.locator('input[type="password"]').first().waitFor();
    const gone = await consoleJson(tab, "/api/settings");
    assert.equal(gone.status, 401);
    assert.equal(gone.body.error.code, "console_session_ended");
    // The page itself goes back to the dashboard within the liveness poll, never to a console page.
    await tab.waitForURL((u) => u.origin === origin.origin, { timeout: 15000 });
    await tab.locator('input[type="password"]').first().waitFor();
    await tab.close();
  });

  await step("expired host authorization returns to the dashboard sign-in, not to the console", async () => {
    await signIn();
    await openApp("notes");
    const tab = await clickConsole("automatic");
    await waitSignedIn(tab);
    execFileSync(ageSessions, ["absolute"], { stdio: "inherit" });
    await tab.reload();
    await tab.waitForURL((u) => u.origin === origin.origin, { timeout: 15000 });
    await tab.locator('input[type="password"]').first().waitFor();
    assert.equal((await consoleJson(page, "/api/v1/info")).body.caller, undefined, "the dashboard itself is signed out too");
    await tab.close();
  });

  await step("a failed automatic attempt opens the unmodified PocketBase login behind the same gate", async () => {
    execFileSync(dbCmd, ["drop-identity", "sibling"], { stdio: "inherit" });
    await signIn();
    await openApp("sibling");
    reset();
    const tab = await clickConsole("automatic");
    await waitLoginForm(tab);
    assert.equal(await tab.evaluate(() => document.querySelector('script[src="/__console/seed.js"]') !== null), false, "no adapter in the unmodified document");
    await tab.screenshot({ path: path.join(evidenceDir, "console-fallback-login.png") });
    // The operator's own native account signs in.
    await tab.locator('input[name="identity"], input[type="email"], input[type="text"]').first().fill(SUPERUSER.email);
    await tab.locator('input[type="password"]').first().fill(SUPERUSER.password);
    await tab.getByRole("button", { name: /login/i }).click();
    await tab.getByText("Settings", { exact: true }).first().waitFor();
    // Still gated: another browser context without the console cookie gets nothing.
    const stranger = await browser.newContext();
    const sp = await stranger.newPage();
    const res = await sp.goto(consoleOrigin + "/_/");
    assert.ok(sp.url().startsWith(origin.origin) && !sp.url().startsWith(consoleOrigin), "a cookie-less browser goes to the dashboard sign-in: " + sp.url());
    assert.ok(res);
    await stranger.close();
    await tab.close();
  });

  await step("Use PocketBase login opens the unmodified sign-in even when automatic would work", async () => {
    await openApp("notes");
    const tab = await clickConsole("native");
    await waitLoginForm(tab);
    assert.equal(await tab.evaluate(() => document.querySelector('script[src="/__console/seed.js"]') !== null), false);
    await tab.locator('input[name="identity"], input[type="email"], input[type="text"]').first().fill(SUPERUSER.email);
    await tab.locator('input[type="password"]').first().fill(SUPERUSER.password);
    await tab.getByRole("button", { name: /login/i }).click();
    await tab.getByText("Settings", { exact: true }).first().waitFor();
    await tab.close();
  });

  await browser.close();
  console.log(`CONSOLE BROWSER CHECK PASSED (${passed} steps)`);
}

main().catch((err) => {
  console.error(err && err.stack ? err.stack : err);
  process.exit(1);
});
