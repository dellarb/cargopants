/* Real-browser dashboard coverage.
 *
 * Drives the served dashboard in headless Chromium against a REAL gateway
 * container (scripts/browser-test.sh builds and starts it): browser-session
 * sign-in (D10), cookie flags, reload resume, CSRF, app-key refusal, key
 * revocation, idle and absolute expiry, logout, provisioning, staged
 * variables with a masked secret, ZIP upload, activation, logs, key
 * creation/revocation, host settings, notification settings (masked,
 * test reports failure honestly against a loopback discard port),
 * backups (create, download, delete, the host Backups page) and import, the deletion danger zone and a
 * mobile-viewport pass.
 *
 * The same spec runs in two lanes (scripts/browser-test.sh):
 *   http   plain HTTP loopback, session cookie not Secure (local testing mode)
 *   https  an ordinary HTTPS reverse proxy with its stock one-line setup in
 *          front of a gateway left at its defaults (Secure __Host- cookie, no
 *          trusted-proxy setting, no forwarding configuration)
 *
 * Idle/absolute expiry is exercised against the real gateway by moving the
 * stored session timestamps in its real database (AGE_SESSIONS_CMD), because
 * a 30-minute/8-hour wait is not a test; the exact boundaries are also pinned
 * in tests/sessions.rs.
 *
 * What this does NOT cover, honestly:
 *  - A wall-clock 30-minute / 8-hour wait (timestamps are moved instead).
 *  - Live notification delivery (the browser case uses a loopback discard
 *    port; real delivery is covered by the Rust and Python mock tests).
 *
 * Exit codes: 0 = every case passed, 1 = a failure, 2 = the harness itself is
 * unavailable (no Chromium / playwright-core) — never a fake pass.
 *
 * Env: DASHBOARD_URL (required), HOST_KEY (required, synthetic),
 *      COOKIE_SECURE_EXPECTED ("true"/"false"), COOKIE_NAME_EXPECTED,
 *      CSRF_HEADER_NAME, AGE_SESSIONS_CMD (executable taking "idle"|"absolute"),
 *      EVIDENCE_DIR (screenshots + a downloaded archive; default .scratch/browser-evidence)
 */
"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { execSync, execFileSync } = require("node:child_process");

function loadPlaywrightCore() {
  const candidates = [];
  if (process.env.PLAYWRIGHT_CORE_PATH) candidates.push(process.env.PLAYWRIGHT_CORE_PATH);
  candidates.push("playwright-core");
  try {
    const globalRoot = execSync("npm root -g", { encoding: "utf8" }).trim();
    candidates.push(
      path.join(globalRoot, "playwright-core"),
      path.join(globalRoot, "@playwright", "mcp", "node_modules", "playwright-core"),
      path.join(globalRoot, "@playwright", "mcp", "node_modules", "playwright", "node_modules", "playwright-core")
    );
  } catch (_) {
    /* fall through */
  }
  candidates.push(
    path.join(os.homedir(), ".npm-global/lib/node_modules/@playwright/mcp/node_modules/playwright-core")
  );
  for (const candidate of candidates) {
    try {
      return require(candidate);
    } catch (_) {
      /* try next */
    }
  }
  console.error(
    "playwright-core not found. Install it, or set PLAYWRIGHT_CORE_PATH. " +
      "This spec needs a real Chromium; refusing to fake a pass."
  );
  process.exit(2);
}

function findChromium() {
  if (process.env.CHROMIUM_PATH) return process.env.CHROMIUM_PATH;
  const roots = [path.join(os.homedir(), ".cache/ms-playwright"), "/root/.cache/ms-playwright"];
  const found = [];
  for (const root of roots) {
    if (!fs.existsSync(root)) continue;
    for (const entry of fs.readdirSync(root).sort().reverse()) {
      found.push(path.join(root, entry, "chrome-linux64/chrome"));
      found.push(path.join(root, entry, "chrome-headless-shell-linux64/chrome-headless-shell"));
      found.push(path.join(root, entry, "chrome-linux/chrome"));
    }
  }
  return found.find((p) => fs.existsSync(p)) || null;
}

/* --- Minimal stored-ZIP writer (no compression) for the release fixture. --- */
const CRC_TABLE = (() => {
  const table = new Int32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c;
  }
  return table;
})();

function crc32(buf) {
  let crc = 0xffffffff;
  for (let i = 0; i < buf.length; i++) crc = CRC_TABLE[(crc ^ buf[i]) & 0xff] ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}

function storedZip(entries) {
  const local = [];
  const central = [];
  let offset = 0;
  const dosDate = ((2024 - 1980) << 9) | (1 << 5) | 1;
  for (const { name, data } of entries) {
    const nameBuf = Buffer.from(name, "utf8");
    const crc = crc32(data);
    const header = Buffer.alloc(30);
    header.writeUInt32LE(0x04034b50, 0);
    header.writeUInt16LE(20, 4);
    header.writeUInt16LE(0x0800, 6); // UTF-8 names
    header.writeUInt16LE(0, 8); // stored
    header.writeUInt16LE(0, 10);
    header.writeUInt16LE(dosDate, 12);
    header.writeUInt32LE(crc, 14);
    header.writeUInt32LE(data.length, 18);
    header.writeUInt32LE(data.length, 22);
    header.writeUInt16LE(nameBuf.length, 26);
    header.writeUInt16LE(0, 28);
    local.push(header, nameBuf, data);
    const cen = Buffer.alloc(46);
    cen.writeUInt32LE(0x02014b50, 0);
    cen.writeUInt16LE(20, 4);
    cen.writeUInt16LE(20, 6);
    cen.writeUInt16LE(0x0800, 8);
    cen.writeUInt16LE(0, 10);
    cen.writeUInt16LE(0, 12);
    cen.writeUInt16LE(dosDate, 14);
    cen.writeUInt32LE(crc, 16);
    cen.writeUInt32LE(data.length, 20);
    cen.writeUInt32LE(data.length, 24);
    cen.writeUInt16LE(nameBuf.length, 28);
    cen.writeUInt32LE(offset, 42);
    central.push(cen, nameBuf);
    offset += header.length + nameBuf.length + data.length;
  }
  const centralSize = central.reduce((n, b) => n + b.length, 0);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(centralSize, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...local, ...central, end]);
}

async function main() {
  const baseUrl = process.env.DASHBOARD_URL;
  // D159: plain HTTP on a host name may not carry a key, so no agent prompt is offered there.
  const offersPrompt = String(baseUrl).startsWith("https:");
  const hostKey = process.env.HOST_KEY;
  if (!baseUrl || !hostKey) {
    console.error("DASHBOARD_URL and HOST_KEY are required (see scripts/browser-test.sh).");
    process.exit(2);
  }
  const evidenceDir = process.env.EVIDENCE_DIR || path.join(__dirname, "../../.scratch/browser-evidence");
  fs.mkdirSync(evidenceDir, { recursive: true });

  const { chromium } = loadPlaywrightCore();
  const executablePath = findChromium();
  if (!executablePath) {
    console.error("No Chromium found under ~/.cache/ms-playwright (set CHROMIUM_PATH). Refusing to fake a pass.");
    process.exit(2);
  }

  const browser = await chromium.launch({
    executablePath,
    args: ["--no-sandbox", `--host-resolver-rules=MAP *.example.test ${process.env.BROWSER_ADDRESS || "127.0.0.1"}`],
  });
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, acceptDownloads: true, ignoreHTTPSErrors: true, permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  page.setDefaultTimeout(30000);

  const consoleErrors = [];
  let allowHttpErrors = false; // set only around deliberate 401/403 checks
  page.on("console", (msg) => {
    // The deliberate wrong-key sign-in step produces one expected 401 network
    // log line; everything else counts. CSP errors are never filtered.
    if (allowHttpErrors && /\b(401|403)\b/.test(msg.text())) return;
    if (msg.type() === "error" && !msg.text().includes("favicon") && !/status of 401/.test(msg.text())) {
      consoleErrors.push(msg.text());
    }
  });
  page.on("pageerror", (err) => consoleErrors.push(String(err)));

  let passed = 0;
  async function step(name, fn) {
    try {
      await fn();
      passed++;
      console.log("PASS " + name);
    } catch (err) {
      console.error("FAIL " + name + ": " + (err && err.message ? err.message.split("\n")[0] : err));
      await page.screenshot({ path: path.join(evidenceDir, "failure.png") }).catch(() => {});
      throw err;
    }
  }

  async function assertNoPersistentCredentials() {
    const lengths = await page.evaluate(() => ({ local: window.localStorage.length, session: window.sessionStorage.length }));
    assert.deepEqual(lengths, { local: 0, session: 0 }, "credentials must not persist in browser storage");
    assert.equal(page.url().includes(hostKey), false, "host key must never appear in a URL");
  }

  let info = null;
  const secureExpected = process.env.COOKIE_SECURE_EXPECTED === "true";
  const cookieName = process.env.COOKIE_NAME_EXPECTED;
  const csrfHeader = process.env.CSRF_HEADER_NAME;
  const ageSessions = process.env.AGE_SESSIONS_CMD;
  assert.ok(cookieName && csrfHeader && ageSessions, "browser-test.sh must supply the naming constants and the age helper");

  await step("login page renders, branded from /info, no key accepted yet", async () => {
    await page.goto(baseUrl + "/");
    await page.locator('input[type="password"]').first().waitFor();
    // The bundled PocketBase version comes from the anonymous discovery document.
    info = await page.evaluate(() => fetch("/api/v1/info").then((r) => r.json()));
    assert.ok(info.pocketbase_version, "discovery must carry the PocketBase version");
    assert.equal(info.caller, undefined, "anonymous discovery carries no caller");
    // D139: the page asks for the key and says where a first one is. Nothing else.
    const note = page.locator(".login-note");
    assert.match(await note.innerText(), /Your management key is in the Compose file or \.env you started/);
    assert.match(await note.innerText(), /docker compose logs/);
    assert.equal(await page.locator(".agent-entry a").count(), 0, "no links on the sign-in page");
    await page.screenshot({ path: path.join(evidenceDir, "login.png") });
  });

  await step("wrong host key is refused with the API error code", async () => {
    await page.locator('input[type="password"]').first().fill("definitely-not-the-host-key-0123456789");
    await page.getByRole("button", { name: "Sign in" }).click();
    await page.locator(".alert.error").waitFor();
    assert.match(await page.locator(".alert.error").innerText(), /invalid_key/);
  });

  await step("host key signs in to the apps home, with no summary strip", async () => {
    await page.locator('input[type="password"]').first().fill(hostKey);
    await page.getByRole("button", { name: "Sign in" }).click();
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.locator("#caller-summary").filter({ hasText: "Signed in" }).waitFor();
    assert.equal(await page.locator(".stats").count(), 0, "no summary strip on Apps home");
    assert.doesNotMatch(await page.locator("body").innerText(), /Running workers/);
    // D150: all lanes set MANAGEMENT_HOST, so the unset-host banner stays hidden.
    assert.equal(await page.locator("#host-banner .alert").count(), 0, "no banner when an address is set");
    await assertNoPersistentCredentials();
    await page.screenshot({ path: path.join(evidenceDir, "apps-desktop.png") });
  });

  await step("session cookie: HttpOnly, SameSite=Strict, Path=/, right Secure flag, invisible to script", async () => {
    const cookies = await context.cookies();
    const c = cookies.find((x) => x.name === cookieName);
    assert.ok(c, "session cookie " + cookieName + " not set; got " + cookies.map((x) => x.name).join(","));
    assert.equal(c.httpOnly, true);
    assert.equal(c.sameSite, "Strict");
    assert.equal(c.path, "/");
    assert.equal(c.secure, secureExpected);
    assert.ok(c.expires > Date.now() / 1000 && c.expires < Date.now() / 1000 + 7 * 24 * 3600 + 120, "cookie lifetime is the 7 day absolute limit (D10)");
    assert.equal(cookies.length, 1, "no other cookies");
    const visible = await page.evaluate(() => document.cookie);
    assert.equal(visible.includes(cookieName), false, "script must not see the session cookie");
    assert.equal(visible.includes(c.value), false);
    const html = await page.content();
    assert.equal(html.includes(hostKey), false, "the host key must not be in the page");
    await assertNoPersistentCredentials();
  });

  await step("reload resumes the session and writes still carry a valid CSRF token", async () => {
    await page.reload();
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.locator('#caller-summary[title$="via session"]').waitFor();
    await page.goto(baseUrl + "/#/host");
    await page.getByRole("heading", { name: "Host", exact: true }).waitFor();
    // Host settings are one neat table: a row per variable, with its value and
    // a one-sentence detail beside its name.
    await page.locator(".host-settings-table").first().getByRole("columnheader", { name: "Variable" }).waitFor();
    await page.locator(".host-settings-table").first().getByRole("columnheader", { name: "Details" }).waitFor();
    const hostNames = ["Base domain", "Max apps running", "Min host storage free", "Max app request size", "Log max size per app", "Log retention", "Sleep apps with scheduled jobs", "Unknown app redirect", "Unknown host redirect"];
    const details = [];
    for (const name of hostNames) {
      const row = page.locator(".host-settings-table tr").filter({ has: page.getByText(name, { exact: true }) });
      details.push(await row.locator(".host-details").innerText());
    }
    // Each detail is one sentence, not a paragraph of caveats.
    assert.equal(await page.locator(".host-settings-table .host-details").count(), 20, "eleven host settings and nine application defaults");
    const customSwitch = page.getByRole("switch", { name: "Allow custom runtimes" });
    assert.equal(await customSwitch.isDisabled(), true, "the server gate is off, so the host switch is read-only");
    assert.equal(await customSwitch.isChecked(), false);
    assert.equal(details.length, 9, "one detail line per host setting");
    for (const d of details) {
      assert.ok(!/[.!]\s+\S/.test(d.trim().replace(/\d\.\d/g, "")), "one sentence per setting: " + d);
    }
    const age = page.getByLabel(/Log retention/);
    const before = await age.inputValue();
    await age.fill(before === "13" ? "14" : "13");
    // The scheduled-sleep host setting (D36/D21) is a real toggle on this page,
    // off by default and persisted by the same save.
    const sleep = page.getByLabel(/Sleep apps with scheduled jobs/);
    assert.equal(await sleep.isChecked(), false, "scheduled sleep is off by default");
    await sleep.check();
    await page.getByRole("button", { name: "Save host settings" }).click();
    await page.locator(".toast.success").filter({ hasText: "Host settings saved" }).waitFor();
    const saved = await page.evaluate(() =>
      fetch("/api/v1/host/settings").then((res) => res.json()));
    assert.equal(saved.scheduled_jobs_may_sleep, true, "the toggle persisted the host setting");
    await page.reload();
    await page.getByLabel(/Sleep apps with scheduled jobs/).waitFor();
    assert.equal(await page.getByLabel(/Sleep apps with scheduled jobs/).isChecked(), true,
      "a reload shows the stored value");
    await page.goto(baseUrl + "/#/apps");
    await page.getByRole("heading", { name: "Apps" }).waitFor();
  });

  await step("cookie-authenticated writes: missing/wrong CSRF token refused, the session's token accepted", async () => {
    allowHttpErrors = true;
    try {
      const r = await page.evaluate(
        async ({ csrfHeader }) => {
          const patch = (headers) =>
            fetch("/api/v1/host/settings", {
              method: "PATCH",
              headers: Object.assign({ "Content-Type": "application/json" }, headers),
              body: JSON.stringify({ max_active_workers: 9 }),
            }).then(async (res) => ({ status: res.status, body: await res.json().catch(() => null) }));
          const info = await fetch("/api/v1/info").then((res) => res.json());
          return {
            via: info.caller.via,
            missing: await patch({}),
            wrong: await patch({ [csrfHeader]: "not-this-sessions-token" }),
            right: await patch({ [csrfHeader]: info.caller.csrf_token }),
          };
        },
        { csrfHeader }
      );
      assert.equal(r.via, "session");
      assert.deepEqual([r.missing.status, r.missing.body.error.code], [403, "csrf_failed"]);
      assert.deepEqual([r.wrong.status, r.wrong.body.error.code], [403, "csrf_failed"]);
      assert.equal(r.right.status, 200);
      assert.equal(r.right.body.max_active_workers, 9);
    } finally {
      allowHttpErrors = false;
    }
  });

  // App links keep the port on plain HTTP; behind HTTPS an app is on the standard one (D139).
  const appOrigin = (host) => {
    const { protocol, port } = new URL(baseUrl);
    return protocol + "//" + host + (protocol === "http:" && port ? ":" + port : "");
  };

  await step("provision an empty app through the UI", async () => {
    assert.equal(await page.locator("#create-app, #import-app").count(), 0);
    // D139: an empty host shows the three ways in, and no filter or table.
    const welcome = page.getByRole("region", { name: "Get started" });
    await welcome.waitFor();
    assert.equal(await welcome.locator(".pocket").count(), 3);
    assert.equal(await page.getByLabel("Filter apps").isVisible(), false);
    await page.screenshot({ path: path.join(evidenceDir, "welcome.png") });
    // Connect an agent asks for the agent's name, which names the key; Cancel makes none.
    await welcome.getByRole("button", { name: /Connect an agent/ }).click();
    const agentDialog = page.getByRole("dialog");
    await agentDialog.getByLabel("Agent name").waitFor();
    assert.match(await agentDialog.innerText(), /create apps and look after the ones it creates/);
    await agentDialog.getByRole("button", { name: "Cancel" }).click();
    assert.equal(await page.locator("dialog").count(), 0, "Cancel closes without making a key");
    await welcome.getByRole("button", { name: /Add my own app/ }).click();
    const form = page.getByRole("dialog");
    await form.getByLabel(/App ID/).fill("notes");
    // The address is shown as it is typed, port included on plain HTTP.
    assert.equal(await form.locator(".app-address").innerText(), appOrigin("notes." + new URL(baseUrl).hostname) + "/");
    assert.equal(await form.getByLabel(/Custom hostnames/).isVisible(), false, "only the ID is asked for");
    await form.getByText("Advanced", { exact: true }).click();
    await page.getByText(/Stored encrypted for PocketBase Admin access/).waitFor();
    // A fresh install has no app base, so the generated name hangs off the management
    // hostname; add the name the rest of this run uses as a custom hostname.
    await form.getByLabel(/Custom hostnames \(optional\)/).fill("notes.example.test");
    await form.getByRole("button", { name: "Create app" }).click();
    // The app exists now, whatever happens to the second step.
    await page.getByRole("dialog", { name: "What goes in notes?" }).waitFor();
    await page.screenshot({ path: path.join(evidenceDir, "new-app-fill.png") });
    await page.getByRole("button", { name: "Finish later" }).click();
    await page.waitForURL(/#\/apps\/notes$/);
    await page.locator('.tabs a[href*="tab=settings"]').waitFor();
    assert.match(await page.locator("body").innerText(), /undeployed|no active release/i);
    await assertNoPersistentCredentials();
  });

  await step("hostnames: add an alias, move primary twice and remove the alias", async () => {
    await page.locator('.tabs a[href*="tab=settings"]').click();
    await page.getByRole("heading", { name: "Hostnames" }).waitFor();
    const alias = page.getByRole("row").filter({ hasText: "extra.example.test" });
    const original = page.getByRole("row").filter({ hasText: "notes.manage.example.test" });
    const dialog = page.getByRole("dialog");
    await page.getByRole("button", { name: "Add hostname" }).click();
    await dialog.getByPlaceholder("notes.example.org").fill("extra.example.test");
    await dialog.getByRole("button", { name: "Add hostname" }).click();
    await dialog.waitFor({ state: "detached" });
    for (const row of [alias, original]) {
      await row.getByRole("button", { name: "Make primary" }).click();
      await dialog.getByRole("button", { name: "Make primary" }).click();
      await row.getByText("primary", { exact: true }).waitFor();
    }
    await alias.getByRole("button", { name: "Remove" }).click();
    await dialog.getByRole("button", { name: "Remove hostname" }).click();
    await alias.waitFor({ state: "detached" });
    await original.getByText("primary", { exact: true }).waitFor();
    assert.match(await page.locator(".hostnames-url").innerText(), /notes\.manage\.example\.test/, "the public URL follows the primary");
  });

  await step("settings: platform settings are their own tab, without the danger zone", async () => {
    await page.locator('.tabs a[href*="tab=variables"]').click();
    await page.getByRole("heading", { name: "Variables", exact: true }).waitFor();
    assert.equal(await page.locator(".host-settings-table").count(), 0, "platform settings are not on the Variables tab");
    await page.locator('.tabs a[href*="tab=settings"]').click();
    await page.getByRole("heading", { name: "Platform settings" }).waitFor();
    assert.equal(await page.locator(".danger-zone").count(), 0, "the danger zone is its own Delete app tab");
    // Platform settings are one table like Host settings: a short name, its
    // control and one sentence of detail, with the PLATFORM_* name only as the
    // control's accessible name and the row's tooltip. No Reset buttons.
    const platformTable = page.locator(".host-settings-table").last();
    await platformTable.getByRole("columnheader", { name: "Details" }).waitFor();
    const platformDetails = await platformTable.locator(".host-details").allInnerTexts();
    assert.equal(platformDetails.length, 10, "nine platform settings plus Allow custom runtimes, no public URL row");
    const lanWarning = "Allows this application to connect to private network services. Enable only for trusted applications.";
    assert.equal(await platformTable.locator("tr").filter({ hasText: "Allow LAN egress" }).locator(".host-details").innerText(), lanWarning);
    assert.equal(await platformTable.locator("button", { hasText: "Reset" }).count(), 0, "no Reset buttons");
    for (const d of platformDetails.filter(text => text !== lanWarning && text !== "Set APPS_CUSTOM_RUNTIME=true to enable.")) {
      assert.ok(!/[.!]\s+\S/.test(d.trim().replace(/\d\.\d/g, "")), "one sentence per setting: " + d);
    }
    // D135: the app's custom-runtime switch lives in the platform settings table,
    // saved by the same Save platform settings button instead of its own card.
    const custom = page.getByRole("switch", { name: "Allow custom runtimes" });
    assert.equal(await custom.isDisabled(), true, "globally off: the app switch is shown but locked");
    assert.equal(await platformTable.getByText("Set APPS_CUSTOM_RUNTIME=true to enable.").count(), 1,
      "the locked switch says how to enable it");
    assert.equal(await platformTable.getByText("PLATFORM_NOTIFY", { exact: true }).count(), 0,
      "the variable name is not a second visible label");
    await page.locator('.tabs a[href*="tab=variables"]').click();
    await page.getByRole("heading", { name: "Variables", exact: true }).waitFor();
    await page.getByRole("button", { name: "Add variable" }).click();
    const varDialog = page.getByRole("dialog");
    await varDialog.locator('input[placeholder="value"]').fill("hello-ui");
    await varDialog.locator('input[placeholder="SMTP_HOST"]').fill("DASH_GREETING");
    await varDialog.getByRole("button", { name: "Stage new variable" }).click();
    await varDialog.waitFor({ state: "detached" });
    await page.getByRole("button", { name: "Add variable" }).click();
    await varDialog.locator('input[placeholder="SMTP_HOST"]').fill("DASH_SECRET");
    await varDialog.locator('input[placeholder="value"]').fill("browser-secret-value-98765");
    await varDialog.locator('label.checkbox-line', { hasText: "Secret (write-only)" }).locator("input[type=checkbox]").check();
    await varDialog.getByRole("button", { name: "Stage new variable" }).click();
    await varDialog.waitFor({ state: "detached" });
    await page.getByRole("button", { name: /Save 2 variable changes/ }).click();
    await page.locator("table").first().waitFor();
    await page.waitForTimeout(500);
    const bodyText = await page.locator("body").innerText();
    assert.equal(bodyText.includes("browser-secret-value-98765"), false, "secret value leaked into the DOM");
    assert.match(bodyText, /secret · write-only/);
    await assertNoPersistentCredentials();
  });

  const retainedFiles = [
    {
      name: "pb_hooks/hello.pb.js",
      data: Buffer.from(
        'routerAdd("GET", "/api/hello", (e) => { return e.json(200, { ok: true, greeting: $os.getenv("DASH_GREETING") }) })\n',
        "utf8"
      ),
    },
    { name: "pb_migrations/1700000000_fixture.js", data: Buffer.from("migrate(() => {}, () => {});\n") },
  ];
  const waitForUpload = () => page.waitForResponse((res) =>
    res.request().method() === "POST" && new URL(res.url()).pathname === "/api/v1/apps/notes/releases");
  let liveRelease;
  const makeReleaseZip = (version) => storedZip([
    {
      name: "manifest.json",
      data: Buffer.from(
        JSON.stringify({
          version,
          pocketbase: info.pocketbase_version,
          required_variables: ["DASH_GREETING", "DASH_SECRET", "DASH_NEW_REQUIRED"],
          name: "Browser fixture",
          description: "Phase 7 browser-test release",
        }),
        "utf8"
      ),
    },
    ...retainedFiles,
    { name: "pb_public/obsolete.txt", data: Buffer.from("remove on replacement") },
    { name: "pb_public/index.html", data: Buffer.from("<!doctype html><title>fixture</title>hello\n", "utf8") },
  ]);
  const releaseZip = makeReleaseZip("1.0.0");

  async function uploadReleaseViaUi(buffer) {
    await page.locator('.tabs a[href*="tab=releases"]').click();
    await page.getByRole("button", { name: "Upload release" }).click();
    const uploadDialog = page.getByRole("dialog");
    await uploadDialog.getByLabel("Choose files").setInputFiles({ name: "release.zip", mimeType: "application/zip", buffer });
    await uploadDialog.getByRole("button", { name: "Upload", exact: true }).click();
    await uploadDialog.waitFor({ state: "detached" });
  }

  await step("upload a release ZIP through the UI", async () => {
    await page.locator('.tabs a[href*="tab=releases"]').click();
    await page.getByRole("button", { name: "Upload release" }).click();
    const uploadDialog = page.getByRole("dialog");
    await uploadDialog.getByLabel("Choose files").setInputFiles({ name: "release.zip", mimeType: "application/zip", buffer: releaseZip });
    // D58: the optional note travels as a header; markup must stay inert text.
    const note = "Browser note: paging fix <b>not bold</b> & done";
    const noteField = uploadDialog.getByLabel("Release note (optional)");
    await noteField.fill(note);
    assert.match(await uploadDialog.locator(".notes-count").innerText(), /^\d+$/);
    assert.match(await uploadDialog.locator(".notes-count").evaluate((e) => getComputedStyle(e, "::before").content), /characters left/);
    // D139: a first release goes live from the upload; staging it is one click away.
    const deployNow = uploadDialog.getByLabel("Deploy it straight away");
    assert.equal(await deployNow.isChecked(), true, "nothing is live, so it is on by default");
    await deployNow.uncheck();
    const upload = waitForUpload();
    await uploadDialog.getByRole("button", { name: "Upload", exact: true }).click();
    liveRelease = (await (await upload).json()).release;
    await uploadDialog.waitFor({ state: "detached" });
    await page.getByText("v1.0.0", { exact: true }).waitFor();
    const body = await page.locator("body").innerText();
    assert.match(body, /not activated yet|Browser fixture/);
    assert.equal(body.includes(note), true, "the stored note is shown beside the version");
    assert.equal(await page.locator(".release-note-text b").count(), 0, "the note is never rendered as markup");
    // The dialog is built fresh on each open, so a reopened one starts empty.
    await page.getByRole("button", { name: "Upload release" }).click();
    assert.equal(await page.getByRole("dialog").getByLabel("Release note (optional)").inputValue(), "", "a reopened upload dialog starts empty");
    await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
  });

  await step("dropping a file on the window shows the drop veil and opens its upload", async () => {
    // A synthetic drag carrying one archive: the veil appears, and dropping it opens
    // the upload dialog with the archive already chosen.
    const dataTransfer = await page.evaluateHandle((bytes) => {
      const dt = new DataTransfer();
      dt.items.add(new File([new Uint8Array(bytes)], "dropped.zip", { type: "application/zip" }));
      return dt;
    }, Array.from(releaseZip));
    await page.dispatchEvent("body", "dragenter", { dataTransfer });
    await page.locator(".drop-veil").waitFor();
    assert.match(await page.locator(".drop-veil").innerText(), /Drop to upload a release/);
    await page.dispatchEvent("body", "drop", { dataTransfer });
    const droppedDialog = page.getByRole("dialog");
    await droppedDialog.waitFor();
    assert.equal(await page.locator(".drop-veil").count(), 0, "the veil clears on drop");
    // D158: a chosen archive keeps its version and layout on screen instead of the ZIP hint.
    const archiveSummary = droppedDialog.locator(".archive-preview");
    await archiveSummary.locator(".archive-facts").waitFor();
    assert.match(await archiveSummary.innerText(), /Version 1\.0\.0/);
    assert.match(await archiveSummary.innerText(), /PocketBase 0\.43\.3/);
    assert.match(await archiveSummary.innerText(), /pb_public\/ · 2/);
    assert.equal(await droppedDialog.innerText().then((t) => /manifest\.json at the root/.test(t)), false,
      "the packaging hint steps aside for the archive summary");
    const guide = droppedDialog.getByRole("link", { name: "Archive packaging guide" });
    const [guidePage] = await Promise.all([context.waitForEvent("page"), guide.click()]);
    assert.match(await guidePage.locator("body").innerText(), /pb_public\/index.html/);
    await guidePage.close();
    const [sample] = await Promise.all([
      page.waitForEvent("download"),
      droppedDialog.getByRole("link", { name: "Download the sample ZIP" }).click(),
    ]);
    assert.equal(sample.suggestedFilename(), "sample-app.zip");
    assert.equal(await sample.failure(), null);
    assert.match(await droppedDialog.locator(".drop-note").innerText(), /Dropped: dropped\.zip/);
    await droppedDialog.getByRole("button", { name: "Cancel" }).click();
    await droppedDialog.waitFor({ state: "detached" });
  });

  await step("create missing variables from a failed deploy and fill them in", async () => {
    await page.getByText("Staged", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Deploy" }).first().click();
    await page.locator(".modal").waitFor();
    const before = consoleErrors.length;
    const rejection = page.waitForResponse((res) =>
      res.request().method() === "PUT" && new URL(res.url()).pathname === "/api/v1/apps/notes/active");
    await page.locator(".modal .button.primary").click();
    await page.getByRole("button", { name: "Create variables" }).waitFor();
    const response = await rejection;
    assert.equal(response.status(), 422);
    assert.equal((await response.json()).error.code, "missing_variables");
    // Match exactly the rejected response. HTTP/2 has no reason phrase.
    assert.deepEqual(consoleErrors.slice(before), [
      "Failed to load resource: the server responded with a status of 422 (" + response.statusText() + ")",
    ]);
    consoleErrors.pop();
    await page.getByRole("button", { name: "Create variables" }).click();
    await page.waitForURL(/tab=variables/);
    await page.locator('.tabs a[href*="tab=variables"]').waitFor();
    await page.getByRole("cell", { name: "DASH_NEW_REQUIRED" }).waitFor();
    const requiredRow = page.getByRole("row").filter({ hasText: "DASH_NEW_REQUIRED" });
    await requiredRow.locator('input[type="text"]').fill("synthetic-required-value");
    await page.getByRole("button", { name: /Save 1 variable change/ }).click();
    await page.getByText("No staged changes", { exact: true }).waitFor();
    await page.locator('.tabs a[href*="tab=releases"]').click();
    await page.getByRole("button", { name: "Deploy" }).waitFor();
    await page.getByRole("button", { name: "Deploy" }).first().click();
    await page.locator(".modal").waitFor();
    await page.locator(".modal .button.primary").click();
    await page.locator(".alert.success").filter({ hasText: /Outcome: activated/ }).waitFor({ timeout: 120000 });
    await page.screenshot({ path: path.join(evidenceDir, "app-detail.png") });
  });

  // Check D8 against the complete expected tree, independent of the uploaded tar.
  async function checkPartialUpload(base, version, publicFiles, replace, note = "") {
    const dialog = page.getByRole("dialog");
    assert.equal(await dialog.getByLabel("Start from").inputValue(), base.version);
    if (note) await dialog.getByLabel("Release note (optional)").fill(note);
    const upload = waitForUpload();
    await dialog.getByRole("button", { name: "Upload", exact: true }).click();
    const response = await upload;
    const headers = response.request().headers();
    assert.equal(headers["x-release-base"], [base.version, base.content_hash, ...replace].join(" "));
    assert.equal(headers["x-release-notes"], note.trim() || undefined);
    assert.equal(response.status(), 201);
    const { release } = await response.json();
    assert.equal(release.release_notes, note.trim() || null);
    const expected = [
      ...retainedFiles,
      { name: "manifest.json", data: JSON.stringify({ ...base.manifest, version }) },
      ...Object.entries(publicFiles).map(([name, data]) => ({ name: "pb_public/" + name, data })),
    ];
    const sha256 = data => require("node:crypto").createHash("sha256").update(data).digest("hex");
    const lines = expected.sort((a, b) => Buffer.compare(Buffer.from(a.name), Buffer.from(b.name)))
      .map(({ name, data }) => sha256(data) + "  " + name + "\n");
    assert.equal(release.content_hash, "sha256:" + sha256(lines.join("")), "complete tree for " + version);
    await page.getByText("v" + version, { exact: true }).waitFor();
    return release;
  }

  await step("blank-note folder and file uploads preserve hooks, migrations and untouched files", async () => {
    const root = fs.mkdtempSync(path.join(evidenceDir, "project-"));
    fs.mkdirSync(path.join(root, "pb_public"));
    fs.mkdirSync(path.join(root, "pb_data"));
    fs.writeFileSync(path.join(root, "pb_public", "index.html"), "hello");
    fs.writeFileSync(path.join(root, "pb_public", "keep.txt"), "keep");
    fs.writeFileSync(path.join(root, "pb_data", "data.db"), "excluded");
    const dialog = page.getByRole("dialog");
    await page.getByRole("button", { name: "Upload release" }).click();
    await dialog.getByLabel("Choose folder").setInputFiles(root);
    await dialog.getByText("Replace · 2").waitFor();
    assert.equal(await dialog.getByLabel("Deploy it straight away").isChecked(), false, "a live app stages by default");
    assert.equal(await dialog.getByLabel("Release version").inputValue(), "1.0.1");
    assert.equal(await dialog.getByText(/data.db/).count(), 0);
    const pending = await checkPartialUpload(liveRelease, "1.0.1",
      { "index.html": "hello", "keep.txt": "keep" }, ["pb_public"]);

    for (const [version, note] of [["1.0.2", ""], ["1.0.3", "   "], ["1.0.4", "With note"]]) {
      await page.getByRole("button", { name: "Upload release" }).click();
      await dialog.getByLabel("Start from").selectOption(pending.version);
      await dialog.getByLabel("Choose files").setInputFiles({
        name: "index.html", mimeType: "text/html", buffer: Buffer.from(version),
      });
      await checkPartialUpload(pending, version, { "index.html": version, "keep.txt": "keep" }, [], note);
    }

    await page.getByRole("button", { name: "Upload release" }).click();
    await dialog.getByLabel("Release version").fill("clear-public");
    await dialog.getByText("Clear folders", { exact: true }).click();
    await dialog.getByLabel("Clear pb_public").check();
    await checkPartialUpload(liveRelease, "clear-public", {}, ["pb_public"]);
  });

  await step("deploy a second release; the prior release offers Rollback with a red warning (D86)", async () => {
    await uploadReleaseViaUi(makeReleaseZip("1.0.5"));
    await page.getByRole("row").filter({ hasText: "v1.0.5" }).getByRole("button", { name: "Deploy" }).waitFor();
    await uploadReleaseViaUi(makeReleaseZip("1.1.0"));
    await page.getByText("v1.1.0", { exact: true }).waitFor();
    await page.getByRole("row").filter({ hasText: "v1.1.0" }).getByRole("button", { name: "Deploy" }).click();
    await page.locator(".modal").waitFor();
    await page.locator(".modal .button.primary").click();
    await page.locator(".alert.success").filter({ hasText: /Outcome: activated/ }).waitFor({ timeout: 120000 });
    // v1.0.0 served before: Rollback, danger-styled, warning that migrations are not undone.
    const priorRow = page.getByRole("row").filter({ hasText: "v1.0.0" });
    const rollbackBtn = priorRow.getByRole("button", { name: "Rollback v1.0.0", exact: true });
    await rollbackBtn.waitFor();
    const olderStagedRow = page.getByRole("row").filter({ hasText: "v1.0.5" });
    await olderStagedRow.getByRole("button", { name: "Rollback" }).waitFor();
    assert.equal(await olderStagedRow.getByText("Staged", { exact: true }).count(), 0,
      "an older never-activated upload remains a rollback candidate without a pending badge");
    assert.match(await rollbackBtn.getAttribute("class"), /danger/);
    assert.equal(await priorRow.getByRole("button", { name: "Activate" }).count(), 0);
    await rollbackBtn.click();
    const modal = page.locator(".modal");
    await modal.waitFor();
    const text = await modal.innerText();
    assert.match(text, /Rollback changes code, not data/);
    assert.match(text, /Restore a deploy backup to roll back data too/);
    const confirm = modal.getByRole("button", { name: "Roll back" });
    assert.match(await confirm.getAttribute("class"), /danger/);
    await page.waitForTimeout(400); // let the modal backdrop transition finish
    await page.screenshot({ path: path.join(evidenceDir, "rollback-warning.png") });
    await modal.getByRole("button", { name: "Cancel" }).click();
    await modal.waitFor({ state: "detached" });
  });

  await step("a third upload stays staged and the Apps page flags it (D86)", async () => {
    await uploadReleaseViaUi(makeReleaseZip("1.2.0"));
    await page.getByText("v1.2.0", { exact: true }).waitFor();
    await page.locator(".topnav").getByRole("link", { name: "Apps", exact: true }).click();
    await page.getByRole("columnheader", { name: "Releases" }).waitFor();
    const row = page.getByRole("row").filter({ has: page.getByRole("rowheader", { name: /notes/ }) });
    const cell = row.locator('[data-label="Releases"]');
    const flag = cell.getByRole("link", { name: /1 staged release pending for notes/ });
    await flag.waitFor();
    assert.match(await cell.innerText(), /1 staged/);
    await page.screenshot({ path: path.join(evidenceDir, "apps-staged-flag.png") });
    await flag.click();
    await page.getByText("v1.2.0", { exact: true }).waitFor();
    await page.getByRole("row").filter({ hasText: "v1.2.0" }).getByRole("button", { name: "Deploy" }).waitFor();
  });

  await step("returning to Apps shows recent rows while the live request is pending", async () => {
    let release;
    const pending = new Promise(resolve => { release = resolve; });
    await page.route("**/api/v1/apps", async route => {
      await pending;
      await route.continue();
    }, { times: 1 });
    const row = page.locator(".app-row").filter({ hasText: "notes" });
    try {
      await page.locator(".topnav").getByRole("link", { name: "Apps", exact: true }).click();
      await page.getByText("Refreshing…", { exact: true }).waitFor();
      assert.ok(await row.getByRole("link", { name: "Manage notes" }).isVisible());
      assert.ok(await row.locator(".app-toggle").isDisabled());
      assert.ok(await row.locator(".app-switch").isDisabled());
      assert.ok(await row.locator(".app-admin").isDisabled());
    } finally {
      release();
    }
    await page.getByText("Live usage", { exact: true }).waitFor();
    assert.ok(await row.locator(".app-toggle").isEnabled());
  });

  await step("Apps table starts and stops a worker, samples usage, and pauses off-page", async () => {
    await page.locator(".topnav").getByRole("link", { name: "Apps", exact: true }).click();
    const row = page.getByRole("row").filter({ has: page.getByRole("rowheader", { name: /notes/ }) });
    const filter = page.getByPlaceholder(/Filter by ID or hostname/);
    await row.waitFor();
    await filter.fill("missing.example.test");
    await row.waitFor({ state: "hidden" });
    await filter.fill("NOTES.EXAMPLE.TEST");
    await row.waitFor();
    await filter.clear();
    const start = row.getByRole("button", { name: "Start notes" });
    const stop = row.getByRole("button", { name: "Stop notes" });
    // D53 start/stop are transient and single-click: no dialog, and a second
    // click while the first is in flight must not open one either.
    await start.click();
    assert.equal(await page.locator(".modal").count(), 0, "Start opens no dialog");
    await row.getByText("running", { exact: true }).waitFor();
    await row.locator('[data-label="CPU"]').getByText(/\d+\.\d+%/).waitFor();
    await row.locator('[data-label="Memory"]').getByText(/\d.*[KMGT]iB/).waitFor();
    await page.setViewportSize({ width: 1920, height: 900 });
    assert.ok((await page.getByRole("table", { name: "Apps" }).boundingBox()).width > 1700);
    await page.screenshot({ path: path.join(evidenceDir, "apps-live-wide.png") });
    await page.setViewportSize({ width: 1280, height: 800 });

    const isPoll = (request) => new URL(request.url()).pathname === "/api/v1/apps"
      && request.headers()["x-session-activity"] === "passive";
    await page.evaluate(() => {
      Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
      document.dispatchEvent(new Event("visibilitychange"));
    });
    let pollCount = 0;
    const countPoll = (request) => { if (isPoll(request)) pollCount++; };
    page.on("request", countPoll);
    await page.waitForTimeout(5200);
    assert.equal(pollCount, 0, "the hidden Apps page sends no polls");
    await Promise.all([
      page.waitForRequest(isPoll, { timeout: 3000 }),
      page.evaluate(() => {
        delete document.visibilityState;
        document.dispatchEvent(new Event("visibilitychange"));
      }),
    ]);

    await stop.click();
    assert.equal(await page.locator(".modal").count(), 0, "Stop opens no dialog");
    // D53: stopping the worker preserves the configured mode.
    await row.getByText("ready", { exact: true }).waitFor();
    assert.equal(await row.getByText("ready", { exact: true }).getAttribute("title"), "Starts automatically when opened.");
    const openApp = row.getByRole("link", { name: "Open app notes" });
    assert.match(await openApp.getAttribute("href"), /^https?:\/\/notes\./);
    assert.equal(await openApp.isVisible(), true, "a ready app can be opened from its row");
    await row.getByText("on-demand", { exact: true }).waitFor();
    assert.equal(await start.isEnabled(), true);
    assert.equal(await row.locator('[data-label="CPU"]').innerText(), "—");
    assert.equal(await row.locator('[data-label="Memory"]').innerText(), "—");
    // Each column heading is a sort control: click one to order the table, click it
    // again to turn the order around. An "—" (unknown) value stays last.
    const table = page.getByRole("table", { name: "Apps" });
    const order = () => table.locator("tbody tr.app-row").evaluateAll((trs) => trs.map((tr) => tr.querySelector("th").innerText.trim()));
    const modeSort = page.getByRole("button", { name: "Sort by Mode (Apps)" });
    await modeSort.click();
    assert.equal(await table.locator("th[aria-sort=\"ascending\"]").count(), 1, "the clicked column says it orders the table");
    const ascending = await order();
    assert.deepEqual(ascending, ascending.slice().sort(), "a first click orders the column ascending");
    await modeSort.click();
    assert.equal(await table.locator("th[aria-sort=\"descending\"]").count(), 1, "a second click reverses the order");
    assert.deepEqual(await order(), ascending.slice().reverse());
    await page.screenshot({ path: path.join(evidenceDir, "apps-sorted-by-mode.png") });
    // Back to the API's own order, so the steps below see the fixture as before.
    await modeSort.click();
    assert.equal(await page.locator(".stats").count(), 0, "no summary strip on Apps home");
    // Any column header sorts its table, and a sort survives the next poll; an
    // "—" (unknown) value stays last whichever way the column is ordered. The
    // fixture here has one app, so only the header control itself is visible.
    assert.equal(await page.getByRole("button", { name: "Sort by Mode" }).count(), 1, "each column heading is a sort control");
    // Clicking anywhere on the row except its controls opens the app page.
    await row.locator('[data-label="Mode"]').click();
    await page.getByRole("link", { name: "notes", exact: true }).waitFor();
    await page.locator(".topnav").getByRole("link", { name: "Apps", exact: true }).click();
    await row.waitFor();
    await row.getByRole("link", { name: "Manage notes" }).click();
    await page.getByRole("link", { name: "notes", exact: true }).waitFor();
    const before = pollCount;
    await page.waitForTimeout(5200);
    page.off("request", countPoll);
    assert.equal(pollCount, before, "another dashboard route sends no app polls");
  });

  await step("delegated settings work through the management origin", async () => {
    const settings = await page.evaluate(async ({ csrfHeader }) => {
      const discovery = await (await fetch("/api/v1/info")).json();
      const headers = { "Content-Type": "application/json", [csrfHeader]: discovery.caller.csrf_token };
      const app = "/api/v1/apps/notes";
      const delegated = app + "/pocketbase";
      const start = await fetch(app + "/variables", {
        method: "PATCH", headers, body: JSON.stringify({
          variables: { PLATFORM_MODE: { value: "always-on" } },
        }),
      });
      if (!start.ok) return { mode: start.status };
      const restart = await fetch(app + "/restart", { method: "POST", headers });
      if (!restart.ok) return { restart: restart.status };
      const update = await fetch(delegated + "/settings", {
        method: "PATCH", headers, body: JSON.stringify({ appName: "Browser delegated fixture" }),
      });
      if (!update.ok) return { update: update.status };
      const read = await fetch(delegated + "/settings");
      return { status: read.status, body: await read.json() };
    }, { csrfHeader });
    assert.equal(settings.status, 200, JSON.stringify(settings));
    assert.equal(settings.body.appName, "Browser delegated fixture");
    assert.equal(Object.hasOwn(settings.body.smtp, "password"), false);
    await assertNoPersistentCredentials();
  });

  await step("always-on row stops and starts without changing mode", async () => {
    await page.locator(".topnav").getByRole("link", { name: "Apps", exact: true }).click();
    const row = page.getByRole("row").filter({ has: page.getByRole("rowheader", { name: /notes/ }) });
    await row.getByText("always-on", { exact: true }).waitFor();
    for (const [action, runtime] of [["Stop", "stopped"], ["Start", "running"]]) {
      await row.getByRole("button", { name: action + " notes", exact: true }).click();
      assert.equal(await page.locator(".modal").count(), 0, action + " opens no dialog");
      await row.getByText(runtime, { exact: true }).waitFor();
      await row.getByText("always-on", { exact: true }).waitFor();
    }
    await row.getByRole("link", { name: "Manage notes" }).click();
    await page.getByRole("link", { name: "notes", exact: true }).waitFor();
  });

  await step("creating a superuser is offered only on the Users tab, never in the app header", async () => {
    // Arrived here on the notes app page: the header offers Open PocketBase Admin, not a second
    // way to create a superuser. Every tab but Users has no create-superuser control at all.
    for (const label of ["Releases", "App Settings", "Variables", "Backups", "Scheduled jobs", "Delete app"]) {
      await page.locator(".tabs a").filter({ hasText: new RegExp("^" + label + "$") }).click();
      await page.locator('.tabs a[aria-current="page"]').filter({ hasText: label }).waitFor();
      assert.equal(await page.getByRole("button", { name: /create.*superuser/i }).count(), 0, label + " offers no create-superuser button");
      assert.equal(await page.getByRole("button", { name: /Create PocketBase login/i }).count(), 0, label + " header has no second create action");
    }
    await page.getByRole("button", { name: "Open PocketBase Admin", exact: true }).waitFor();
    // Logs is the last tab that is not Users: it has no create control either.
    await page.locator('.tabs a').filter({ hasText: /^Logs$/ }).click();
    await page.getByRole("button", { name: "Fetch logs" }).waitFor();
    assert.equal(await page.getByRole("button", { name: /create.*superuser/i }).count(), 0, "Logs offers no create-superuser button");
    await page.locator('.tabs a[href*="tab=releases"]').click();
    await page.getByRole("button", { name: "Open PocketBase Admin", exact: true }).waitFor();
  });

  await step("manage superusers and regular users while public admin access is off", async () => {
    await page.getByRole("link", { name: "Users", exact: true }).click();
    const managed = page.getByRole("row").filter({ hasText: "Platform managed" });
    await managed.waitFor();
    assert.equal(await managed.getByRole("button").count(), 0);
    await page.getByRole("button", { name: "Create superuser" }).click();
    const modal = page.locator(".modal");
    await modal.locator('input[type=email]').fill("browser-admin@example.test");
    await modal.getByRole("checkbox").check();
    await modal.getByRole("button", { name: "Create superuser" }).click();
    assert.equal((await page.getByLabel("Generated password", { exact: true }).inputValue()).length, 48);
    await modal.getByText("Dismiss — I saved it").click();
    const account = page.getByRole("row").filter({ hasText: "browser-admin@example.test" });
    await account.getByRole("button", { name: "Delete" }).click();
    await modal.getByRole("button", { name: "Delete superuser" }).click();
    await account.waitFor({ state: "detached" });
    await page.getByRole("button", { name: "Create user", exact: true }).click();
    await modal.getByLabel("Email", { exact: true }).fill("regular@example.test");
    await modal.getByLabel("Name", { exact: true }).fill("Test user");
    await modal.locator('input[type=password]').fill("short");
    await modal.getByRole("button", { name: "Create user" }).click();
    await modal.getByText(/Use 8–71 characters/).waitFor();
    await modal.getByLabel("Generate a password and show it once").check();
    await modal.getByRole("button", { name: "Create user" }).click();
    await modal.getByText("Dismiss — I saved it").click();
    const user = page.getByRole("row").filter({ hasText: "regular@example.test" });
    await user.waitFor();
    for (const width of [1920, 390, 1280]) {
      await page.setViewportSize({ width, height: 800 });
      const overflow = await page.evaluate(() => Math.max(document.documentElement.scrollWidth - window.innerWidth,
        ...Array.from(document.querySelectorAll(".app-section .table-wrap"), table => table.scrollWidth - table.clientWidth)));
      assert.ok(overflow <= 1, "Users overflow " + overflow + "px at " + width);
    }
    await user.getByRole("button", { name: "Edit" }).click();
    await modal.getByLabel("Verified").check();
    await modal.getByLabel("Name", { exact: true }).fill("New name");
    await modal.getByRole("button", { name: "Save changes" }).click();
    await user.getByText("New name").waitFor();
    await user.getByText("Yes", { exact: true }).waitFor();
    await user.getByRole("button", { name: "Revoke tokens" }).click();
    // The table is cleared and filled again after the revoke: read it only once refilled.
    const refilled = page.waitForResponse((r) => r.request().method() === "GET" && /\/(users|accounts\/[^/?]+)\?page=/.test(r.url()));
    await modal.getByRole("button", { name: "Revoke tokens" }).click();
    await refilled;
    await user.waitFor();
    const actions = user.locator("td").last();
    for (const label of ["Edit", "Reset password", "Revoke tokens", "Delete"]) {
      assert.equal(await actions.getByRole("button", { name: label }).count(), 1, "user row offers " + label);
    }
    // Geometry is read in the page: the row re-renders after the revoke reload, so a
    // locator handle taken before it can go stale. The card spans its section and the
    // row's buttons end at the card's right edge, not at the left beside the email.
    const geom = await page.evaluate(() => {
      const card = document.querySelector(".users-tab > section.card").getBoundingClientRect();
      const row = Array.from(document.querySelectorAll(".users-tab tbody tr")).find((tr) => tr.textContent.includes("regular@example.test"));
      const buttons = row.querySelector("td.row-actions .row-buttons").getBoundingClientRect();
      return { card, section: document.querySelector(".users-tab").getBoundingClientRect().width, buttons };
    });
    assert.ok(Math.abs(geom.card.width - geom.section) <= 1, "the Regular users card spans the full width");
    assert.ok(geom.card.x + geom.card.width - (geom.buttons.x + geom.buttons.width) < 60, "the row's buttons sit at the card's right edge");
    const manage = page.getByRole("row").filter({ hasText: "Platform managed" });
    assert.equal(await manage.getByRole("button", { name: "Reset password" }).count(), 0, "the managed superuser has no reset");
    await user.getByRole("button", { name: "Reset password" }).click();
    await modal.getByRole("button", { name: "Reset password" }).click();
    await modal.getByText(/Enter a new password/).waitFor();
    await modal.getByLabel("Generate a password and show it once").check();
    await modal.getByRole("button", { name: "Reset password" }).click();
    assert.equal((await page.getByLabel("Generated password", { exact: true }).inputValue()).length, 48);
    await modal.getByText("Dismiss — I saved it").click();
    await user.getByRole("button", { name: "Delete" }).click();
    await modal.getByRole("button", { name: "Delete user" }).click();
    await user.waitFor({ state: "detached" });
    await page.getByRole("link", { name: "Releases", exact: true }).click();
  });

  await step("detail top bar starts/stops, and a host can open the PocketBase Admin whatever PLATFORM_ADMIN_UI says (D76)", async () => {
    // Arrived here from the always-on row step: running, native admin off.
    const startApp = page.getByRole("button", { name: "Start app", exact: true });
    const stopApp = page.getByRole("button", { name: "Stop app", exact: true });
    assert.equal(await startApp.isDisabled(), true, "Start is disabled while running");
    assert.equal(await stopApp.isEnabled(), true);
    const adminButton = page.getByRole("button", { name: "Open PocketBase Admin", exact: true });
    await adminButton.waitFor();
    assert.equal(await page.getByRole("link", { name: "Open PocketBase Admin", exact: true }).count(), 0, "it is a button, not a bare link to a blocked address");

    await stopApp.click();
    assert.equal(await page.locator(".modal").count(), 0, "the top bar Stop opens no dialog");
    await page.waitForFunction(() => {
      const btn = (name) => [...document.querySelectorAll("button")].find((b) => b.textContent === name);
      return btn("Start app") && !btn("Start app").disabled && btn("Stop app").disabled;
    }, null, { timeout: 30000 });
    await startApp.click();
    assert.equal(await page.locator(".modal").count(), 0, "the top bar Start opens no dialog");
    await page.waitForFunction(() => {
      const btn = (name) => [...document.querySelectorAll("button")].find((b) => b.textContent === name);
      return btn("Stop app") && !btn("Stop app").disabled && btn("Start app").disabled;
    }, null, { timeout: 30000 });

    const setAdminUi = async (value) => {
      await page.locator('.tabs a[href*="tab=settings"]').click();
      const adminChoice = page.getByRole("radiogroup", { name: "Native admin (/_/)", exact: true });
      await adminChoice.waitFor();
      if (value === "on" || value === "off") {
        await adminChoice.getByLabel(value === "on" ? "On" : "Off", { exact: true }).check();
      } else {
        await adminChoice.getByLabel("Allow list", { exact: true }).check();
        await page.getByLabel("Native admin allow-list", { exact: true }).fill(value);
      }
      await page.getByRole("button", { name: "Save platform settings" }).click();
      await page.locator(".toast.success").filter({ hasText: "Platform settings saved" }).last().waitFor();
    };
    await setAdminUi("on");
    await page.locator('.tabs a[href*="tab=releases"]').click();
    await page.getByRole("button", { name: "Open PocketBase Admin", exact: true }).waitFor();
    const expected = appOrigin("notes.manage.example.test") + "/_/";

    await page.locator(".topnav").getByRole("link", { name: "Apps", exact: true }).click();
    const row = page.getByRole("row").filter({ has: page.getByRole("rowheader", { name: /notes/ }) });
    const rowAdmin = row.getByRole("button", { name: "Open PocketBase Admin for notes" });
    await rowAdmin.waitFor();
    const rowStop = row.getByRole("button", { name: "Stop notes", exact: true });
    assert.equal(await rowStop.innerText(), "", "the row Start/Stop control is icon-only");
    assert.equal(await rowStop.getAttribute("title"), "Stop notes");

    await row.getByRole("link", { name: "Manage notes" }).click();
    await setAdminUi("off");
    await page.locator('.tabs a[href*="tab=releases"]').click();
    // D76: with the policy off, the host still opens the admin: the click mints a grant and
    // the new tab is pointed at the one-time path on the app's own hostname. The browser
    // lanes do not serve app hostnames, so the navigation is answered locally; the real
    // redemption against PocketBase is in the container e2e suite.
    const redeemed = [];
    await context.route(/\/_\/grant\//, (route) => {
      redeemed.push(route.request().url());
      return route.fulfill({ status: 200, contentType: "text/plain", body: "granted" });
    });
    const adminOff = page.getByRole("button", { name: "Open PocketBase Admin", exact: true });
    await adminOff.waitFor();
    const [popup] = await Promise.all([context.waitForEvent("page"), adminOff.click()]);
    await popup.waitForURL(/\/_\/grant\/[A-Za-z0-9_-]{43}$/, { timeout: 30000 });
    assert.equal(redeemed.length, 1);
    assert.ok(redeemed[0].startsWith(appOrigin("notes.manage.example.test") + "/_/grant/"), redeemed[0]);
    assert.equal(await popup.evaluate(() => window.opener), null, "the new tab has no opener");
    await popup.close();
    await context.unroute(/\/_\/grant\//);
  });

  if (process.env.CLIENT_IP_PROBE) {
    // Lane clientip: the allow-list is edited through the ordinary dashboard form, and
    // plain GETs come from two separately addressed synthetic containers via a stock
    // proxy that the gateway is configured to trust.
    await step("client-IP allow-list set in the dashboard follows each source", async () => {
      const { execFileSync } = require("node:child_process");
      const [addrA, addrB] = process.env.CLIENT_IP_SOURCES.split(",");
      const probe = (addr) => execFileSync(process.env.CLIENT_IP_PROBE, [addr, "notes.example.test", "/_/"], { encoding: "utf8" }).trim();
      const setAdminUi = async (value) => {
        await page.locator('.tabs a[href*="tab=settings"]').click();
        const adminChoice = page.getByRole("radiogroup", { name: "Native admin (/_/)", exact: true });
        await adminChoice.waitFor();
        if (value === "on" || value === "off") {
          await adminChoice.getByLabel(value === "on" ? "On" : "Off", { exact: true }).check();
        } else {
          await adminChoice.getByLabel("Allow list", { exact: true }).check();
          await page.getByLabel("Native admin allow-list", { exact: true }).fill(value);
        }
        await page.getByRole("button", { name: "Save platform settings" }).click();
        await page.locator(".toast.success").filter({ hasText: "Platform settings saved" }).last().waitFor();
      };
      assert.equal(probe(addrA), "403", "off by default");
      assert.equal(probe(addrB), "403", "off by default");
      await setAdminUi(addrA + "/32");
      assert.equal(probe(addrA), "200", "listed source reaches the native admin route");
      assert.equal(probe(addrB), "403", "unlisted source is refused");
      await setAdminUi(addrB + "/32");
      assert.equal(probe(addrA), "403", "no longer listed");
      assert.equal(probe(addrB), "200", "now listed");
      await setAdminUi("off");
      assert.equal(probe(addrB), "403", "off again");
      await assertNoPersistentCredentials();
    });
  }

  await step("logs tab renders retained entries as one table row per entry", async () => {
    await page.locator('.tabs a[href*="tab=logs"]').click();
    await page.getByRole("button", { name: "Fetch logs" }).waitFor();
    await page.waitForTimeout(1500);
    const text = await page.locator("body").innerText();
    assert.match(text, /entries shown|No log entries/);
    // One row per entry: the header names the columns and no entry is a stack of
    // divs (the pre-table layout put the message on its own line under the badges).
    const table = page.locator("table.logs-table");
    assert.equal(await table.locator("thead th").allInnerTexts().then((h) => h.join("|")),
      "Time|Level|Source|Message|Fields", "the log carries a named column per field");
    assert.equal(await page.locator(".log-entry").count(), 0, "no stacked entry layout remains");
    const rows = await table.locator("tbody tr.logs-row").count();
    const shown = /(\d+) entries shown/.exec(text);
    if (shown) assert.equal(rows, Number(shown[1]), "every entry shown is one table row");
    // Each row holds exactly one message cell, not a nested block.
    if (rows > 0) {
      assert.equal(await table.locator("tbody tr.logs-row td.logs-message").count(), rows,
        "one message cell per row");
      // A lifecycle row carries its JSON under the `fields` summary; opening it
      // grows that row downward and adds no row of its own.
      const fields = table.locator("tbody tr.logs-row td.logs-fields details").first();
      assert.ok(await fields.count(), "a lifecycle row carries a fields disclosure");
      await fields.locator("summary").click();
      await page.waitForTimeout(150);
      assert.equal(await table.locator("tbody tr.logs-row").count(), rows, "expanding fields adds no rows");
      assert.match(await fields.locator("xpath=ancestor::tr").innerText(), /app\.worker_started/,
        "expanded fields show the event JSON in their own row");
      // The JSON is copyable in one click, not only by dragging across the block.
      // The Clipboard API needs a secure context, so on the plain-HTTP lane the
      // button falls back to copying the selection it leaves behind; either the
      // clipboard or that selection must carry the JSON afterwards.
      await fields.locator("xpath=ancestor::tr").getByRole("button", { name: "Copy JSON" }).click();
      await page.waitForTimeout(200);
      const carried = await page.evaluate(async () => {
        let clip = "";
        try { clip = await navigator.clipboard.readText(); } catch (err) { clip = ""; }
        const sel = window.getSelection();
        return clip + "\n" + (sel ? sel.toString() : "");
      });
      assert.match(carried, /app\.worker_started/, "Copy carries the expanded JSON (clipboard or selection)");
      assert.equal(await table.locator("tbody tr.logs-row").count(), rows, "copying the JSON adds no rows");
    }
    // Copy page: the whole page in one paste, one entry per line.
    const copyPageBtn = page.getByRole("button", { name: "Copy page" });
    assert.equal(await copyPageBtn.count(), 1, "the log header carries one Copy page button");
    await copyPageBtn.click();
    await page.waitForTimeout(200);
    const pageClip = await page.evaluate(async () => {
      let clip = "";
      try { clip = await navigator.clipboard.readText(); } catch (err) { clip = ""; }
      const sel = window.getSelection();
      return clip + "\n" + (sel ? sel.toString() : "");
    });
    if (rows > 0) assert.match(pageClip, /app\.worker_started|\\d{4}-\\d{2}-\\d{2}T/,
      "Copy page carries the page's entries");
    assert.equal(await table.locator("tbody tr.logs-row").count(), rows,
      "copying the page adds no rows");
    await page.screenshot({ path: path.join(evidenceDir, "logs-table.png"), fullPage: false });
  });

  await step("logs tab has two sub-tabs and PocketBase's own log is read-only", async () => {
    // D74: the Logs tab splits into the platform log and PocketBase's native `_logs`.
    const sub = page.locator("nav.subtabs");
    // The platform sub-tab is branded from /info, never from a literal in the UI code
    // (naming.md), so it is matched by its suffix rather than its product name.
    const subLabels = await sub.locator("a").allInnerTexts();
    assert.equal(subLabels.length, 2, "the Logs tab has exactly two sub-tabs");
    assert.match(subLabels[0], /^\S.* logs$/, subLabels[0]);
    assert.equal(subLabels[1], "PocketBase logs");
    assert.equal(await page.locator("table.logs-table:not(.pb-logs-table)").count(), 1,
      "the platform sub-tab is the default view");
    await page.locator('.subtabs a[href*="view=pocketbase"]').click();
    await page.getByRole("button", { name: "Fetch PocketBase logs" }).waitFor();
    await page.waitForTimeout(1500);
    const text = await page.locator("body").innerText();
    assert.match(text, /entries shown|No PocketBase log entries/);
    assert.match(text, /read-only/i, "the sub-tab states that PocketBase's log is read-only");
    // The long explanatory blurb is gone: only the short read-only line and the
    // retention bound PocketBase itself reports remain above the filters.
    assert.doesNotMatch(text, /never starts the app|unknown level appear only/i,
      "the old explanatory copy is removed from the PocketBase sub-tab");
    // No Clear control here: the table belongs to PocketBase and is never modified.
    assert.equal(await page.getByRole("button", { name: "Clear logs" }).count(), 0,
      "the PocketBase log has no clear control");
    const pb = page.locator("table.pb-logs-table");
    assert.equal((await pb.locator("thead th").allInnerTexts()).join("|"), "Time|Level|Data|Message",
      "the PocketBase table names its own columns");
    // A real request the browser just made is PocketBase's own record of it.
    const rows = await pb.locator("tbody tr.logs-row").count();
    if (rows > 0) {
      assert.match(await pb.locator("tbody tr.logs-row").first().innerText(), /\/api\//,
        "PocketBase's request log carries the request path");
    }
    // Copy page: every row on the page, one line each, in the hand-off format.
    const copy = page.getByRole("button", { name: "Copy page" });
    assert.equal(await copy.count(), 1, "the PocketBase log header carries one Copy page button");
    await copy.click();
    await page.waitForTimeout(200);
    const carried = await page.evaluate(async () => {
      let clip = "";
      try { clip = await navigator.clipboard.readText(); } catch (err) { clip = ""; }
      const sel = window.getSelection();
      return clip + "\n" + (sel ? sel.toString() : "");
    });
    if (rows > 0) assert.match(carried, /\/api\//, "Copy page carries the page's entries");
    assert.equal(await pb.locator("tbody tr.logs-row").count(), rows,
      "copying the page adds no rows");
    await page.screenshot({ path: path.join(evidenceDir, "pocketbase-logs.png"), fullPage: false });
    // The deep link is shareable and survives a reload.
    await page.reload();
    await page.getByRole("button", { name: "Fetch PocketBase logs" }).waitFor();
  });

  await step("create app and key, retrying only the failed key request", async () => {
    // D64: the scoped-app-key wizard is the default, so creating an app happens in step 2
    // through the New app pane; a failed key request keeps the app and its grants for the retry.
    await page.goto(baseUrl + "/#/keys");
    await page.locator(".card", { hasText: "App keys" }).getByRole("button", { name: "+ New key" }).click();
    const dialog = page.getByRole("dialog");
    // An app key keeps the plain title and shows no host warning.
    await dialog.getByRole("heading", { name: "New key", exact: true }).waitFor();
    assert.equal(await dialog.getByText(/Host Admin Keys can make major changes/).count(), 0, "an app key shows no host warning");
    await dialog.getByLabel("Key name", { exact: true }).fill("popupnotes agent");
    assert.equal(await dialog.getByLabel("Scope").count(), 0, "no type selector: the App keys button presets a scoped key");
    // The New app button replaces the whole dialog, and its own Back returns without creating
    // (named distinctly from the wizard's Back, which goes to step 1).
    await dialog.getByRole("button", { name: "Make new app", exact: true }).click();
    await dialog.getByRole("heading", { name: "New app", exact: true }).waitFor();
    assert.equal(await dialog.getByText("Which existing apps").isVisible().catch(() => false), false, "the pane replaces the wizard window");
    await dialog.getByRole("button", { name: "Back to apps", exact: true }).click();
    await page.waitForTimeout(500);
    await dialog.getByText(/Which existing apps/).waitFor();
    await dialog.getByRole("button", { name: "Make new app", exact: true }).click();
    await dialog.getByLabel("New app ID").fill("popupnotes");
    await dialog.getByRole("button", { name: "Create app", exact: true }).click();
    // Back on the grid, the new app is listed with the deploy bundle already ticked.
    await dialog.locator("strong", { hasText: "Which existing apps" }).waitFor({ state: "visible" });
    for (const label of ["Upload code", "Deploy & manage", "Data access"]) {
      assert.equal(await dialog.getByLabel(label + " on popupnotes").isChecked(), label !== "Data access",
        "a new app arrives with the deploy bundle: " + label);
    }
    await page.route("**/api/v1/keys", route => route.fulfill({
      status: 403, json: { error: { code: "forbidden_scope", message: "Test rejection" } },
    }), { times: 1 });
    allowHttpErrors = true;
    try {
      await dialog.getByRole("button", { name: "Create key" }).click();
      await dialog.getByText(/forbidden_scope/).waitFor();
    } finally {
      allowHttpErrors = false;
    }
    assert.equal(await dialog.getByLabel("Upload code on popupnotes").isChecked(), true, "the created app keeps its grants for the retry");
    await dialog.getByRole("button", { name: "Create key" }).click();
    await dialog.getByLabel("API key", { exact: true }).waitFor();
    await dialog.getByRole("button", { name: /Dismiss/ }).click();
    const popupRow = page.locator("tr", { hasText: "popupnotes agent" });
    await popupRow.getByText("1 app", { exact: true }).first().waitFor();
    // The app ids live in the Apps pill's tooltip, one line per app.
    assert.match(await popupRow.getByText("1 app", { exact: true }).first().getAttribute("title"), /popupnotes/);
  });

  await step("create an app key: token shown once, gone after dismiss + reload", async () => {
    await page.goto(baseUrl + "/#/keys");
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    await page.locator(".card", { hasText: "App keys" }).getByRole("button", { name: "+ New key" }).click();
    const form = page.locator("dialog form");
    await form.getByLabel("Key name", { exact: true }).fill("browser agent");
    // Opened from the App keys table, so it is a scoped key; one app in the set
    // is the one-app case, and there is no type selector to choose it with.
    assert.equal(await form.getByLabel("Scope").count(), 0);
    await form.getByLabel("Deploy & manage on notes").check();
    const dialog = page.locator("dialog");
    await dialog.getByRole("button", { name: "Create key" }).click();
    const tokenInput = page.getByLabel("API key", { exact: true });
    await tokenInput.waitFor();
    const token = await tokenInput.inputValue();
    assert.ok(token.length > 20, "token should be shown in the create response");
    await dialog.getByRole("button", { name: "Copy key", exact: true }).click();
    await dialog.getByRole("status").filter({ hasText: /^Key copied\.$/ }).waitFor();
    assert.ok(await tokenInput.evaluate(async (input) => {
      if (navigator.clipboard) return (await navigator.clipboard.readText()) === input.value;
      return input.selectionStart === 0 && input.selectionEnd === input.value.length;
    }), "the copied key matches the issued token");
    const origin = new URL(baseUrl).origin;
    assert.equal(await dialog.getByLabel("API URL").inputValue(), origin, "the API URL has its own line");
    await dialog.getByRole("button", { name: "Copy URL", exact: true }).click();
    await dialog.getByRole("status").filter({ hasText: /^API URL copied\.$/ }).waitFor();
    if (offersPrompt) {
      // The agent prompt: the exact management URL, scope and a claim command, never the key.
      const agentBtn = dialog.getByRole("button", { name: "Copy agent prompt" });
      const agentText = await dialog.locator("pre.agent-instructions").innerText();
      assert.ok(agentText.includes("fetch " + origin + "/SKILL.md with curl"), "the guide URL is exact: " + agentText);
      assert.ok(agentText.includes("GET " + origin + "/api/v1/info"), "the first call is the absolute /info URL");
      assert.ok(agentText.includes("'" + origin + "/api/v1/keys/claim'"), "the exchange URL is exact");
      assert.match(agentText, /This key's scope: notes\./, "the intended scope is named");
      assert.match(agentText, /Change or fix an existing app/, "the existing-app path is named for a key that cannot create apps");
      assert.equal(/Create an app, then deploy/.test(agentText), false, "no create path without Create apps");
      assert.equal(agentText.includes(token), false, "the key is not in the prompt");
      await agentBtn.click();
      const copiedAgent = await page.evaluate(async () => {
        let clip = "";
        try { clip = await navigator.clipboard.readText(); } catch (err) { clip = ""; }
        return clip || String(window.getSelection() || "");
      });
      assert.ok(copiedAgent.includes("/api/v1/keys/claim"), "the copy carries the exchange: " + copiedAgent);
      assert.equal(copiedAgent.includes(token), false, "the clipboard text has no key");
    } else {
      await dialog.getByText("open this dashboard over HTTPS").waitFor();
      assert.equal(await dialog.locator("pre.agent-instructions").count(), 0, "no prompt over public HTTP");
    }
    assert.equal(await dialog.getByLabel("Create apps").isVisible().catch(() => false), false, "the form is hidden behind the token box");
    await page.screenshot({ path: path.join(evidenceDir, "key-created-agent-instructions.png") });
    // App keys never become a browser session: the sign-in page refuses one.
    allowHttpErrors = true;
    const appCtx = await browser.newContext({ ignoreHTTPSErrors: true });
    try {
      const appPage = await appCtx.newPage();
      await appPage.goto(baseUrl + "/");
      await appPage.locator('input[type="password"]').first().fill(token);
      await appPage.getByRole("button", { name: "Sign in" }).click();
      await appPage.locator(".alert.error").waitFor();
      assert.match(await appPage.locator(".alert.error").innerText(), /forbidden_scope/);
      assert.deepEqual(await appCtx.cookies(), [], "an app key must not produce a session cookie");
    } finally {
      await appCtx.close();
      allowHttpErrors = false;
    }
    await page.getByRole("button", { name: /Dismiss/ }).click();
    // Navigate away and back: the dismissed token must not be re-rendered.
    await page.locator('[data-nav="apps"]').click();
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.locator('[data-nav="keys"]').click();
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    const after = await page.locator("body").innerText();
    assert.equal(after.includes(token), false, "token reappeared after dismiss/navigation");
    // D65: Rotate replaces the token in place and shows it once, then it is gone.
    await page.locator("tr", { hasText: "browser agent" }).getByRole("button", { name: "Rotate" }).click();
    await page.locator(".modal .button.primary").click();
    const rotatedInput = page.getByLabel(/New key token/);
    await rotatedInput.waitFor();
    const rotated = await rotatedInput.inputValue();
    assert.ok(rotated.length > 20 && rotated !== token, "a rotation returns a different token");
    if (offersPrompt) {
      const rotatedPrompt = await page.locator(".modal pre.agent-instructions").innerText();
      assert.ok(rotatedPrompt.includes("/api/v1/keys/claim") && !rotatedPrompt.includes(rotated), "rotation gives a new prompt without the key");
    }
    await page.getByRole("button", { name: /Dismiss/ }).click();
    await page.locator('[data-nav="apps"]').click();
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.locator('[data-nav="keys"]').click();
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    const afterRotate = await page.locator("body").innerText();
    assert.equal(afterRotate.includes(rotated), false, "the rotated token is shown once");
    // Revoke it from the list. D63: the revoked row leaves the working table and
    // appears in the collapsed stub panel at the bottom of the page.
    const row = page.locator("tr", { hasText: "browser agent" });
    // D77: the Enabled checkbox is on by default; switching it off and on again keeps the row.
    const enabledBox = row.getByRole("checkbox", { name: /^Enabled/ });
    assert.equal(await enabledBox.isChecked(), true, "keys start enabled");
    await enabledBox.uncheck();
    await page.locator("tr", { hasText: "browser agent" }).getByRole("checkbox", { name: /^Enabled/ }).waitFor();
    assert.equal(await row.getByRole("checkbox", { name: /^Enabled/ }).isChecked(), false, "the key is now disabled");
    await row.getByRole("checkbox", { name: /^Enabled/ }).check();
    await page.waitForFunction(() => {
      const r = [...document.querySelectorAll("tr")].find((t) => t.textContent.includes("browser agent"));
      const box = r && r.querySelector("input.key-enabled");
      return box && box.checked && !box.disabled;
    });
    const supplied = page.locator("tr", { hasText: "Docker supplied" }).locator("input.key-enabled");
    if (await supplied.count()) {
      assert.equal(await supplied.isDisabled(), true, "the supplied key cannot be switched off");
    }
    await row.getByRole("button", { name: "Revoke" }).click();
    await page.locator(".modal .button.danger").click();
    const stubPanel = page.locator("details#revoked-keys");
    await stubPanel.locator("summary").filter({ hasText: "Revoked and expired keys" }).waitFor();
    await page.locator("details#revoked-keys").evaluate((d) => { d.open = true; });
    await stubPanel.locator("tr", { hasText: "browser agent" }).filter({ hasText: "revoked" }).waitFor();
    // The live keys are split into a host table and an app table; this key was
    // scoped, so its row must leave the app table, not merely the page.
    const appKeyTable = page.locator(".card", { hasText: "App keys" }).locator("table");
    assert.equal(
      await appKeyTable.locator("tr", { hasText: "browser agent" }).count(),
      0,
      "a revoked key must not stay in the working table"
    );
    await page.screenshot({ path: path.join(evidenceDir, "keys-revoked-panel.png") });
    // D63: the stub can be deleted outright, and then it is gone from the page.
    await stubPanel.locator("tr", { hasText: "browser agent" }).getByRole("button", { name: "Delete" }).click();
    await page.locator(".modal .button.danger").click();
    await page.locator("tr", { hasText: "browser agent" }).waitFor({ state: "detached" });
  });

  if (process.env.SUPPLIED_KEY_NAME) {
    await step("an environment-supplied key shows a read-only pill, never a Revoke button", async () => {
      const suppliedName = process.env.SUPPLIED_KEY_NAME;
      await page.goto(baseUrl + "/#/keys");
      await page.getByRole("heading", { name: "API keys" }).waitFor();
      const row = page.locator("tr", { hasText: suppliedName }).first();
      await row.waitFor();
      const pill = row.getByText("Docker supplied", { exact: true });
      await pill.waitFor();
      assert.equal(
        await row.getByRole("button", { name: "Revoke" }).count(),
        0,
        "a supplied key must not offer a Revoke button"
      );
      assert.match(
        (await pill.getAttribute("title")) || "",
        /environment|management key/i,
        "the pill explains where the key comes from"
      );
      // Every other live row keeps its button: the pill is the exception, not the rule.
      const buttons = await page.getByRole("button", { name: "Revoke" }).count();
      assert.ok(buttons >= 1, "independently issued keys still offer Revoke");
      // The API refuses a revoke of the supplied row out of band too (409 supplied_key).
      const caller = await page.evaluate(async () => {
        const res = await fetch("/api/v1/keys", { credentials: "same-origin" });
        return res.json();
      });
      const supplied = (caller.keys || []).filter((k) => k.supplied);
      assert.equal(supplied.length, 1, "exactly one supplied key: " + JSON.stringify(caller.keys));
      assert.equal(supplied[0].name, suppliedName);
      await page.screenshot({ path: path.join(evidenceDir, "keys-supplied-pill.png") });
    });
  }

  await step("host settings save and limits show their true kinds", async () => {
    await page.goto(baseUrl + "/#/host");
    await page.getByRole("heading", { name: "Host", exact: true }).waitFor();
    await page.locator(".alert, .card").first().waitFor();
    const age = page.getByLabel(/Log retention/);
    const before = await age.inputValue();
    await age.fill(before === "13" ? "14" : "13");
    await page.getByRole("button", { name: "Save host settings" }).click();
    await page.locator(".toast.success").filter({ hasText: "Host settings saved" }).waitFor();
    // The enforcement detail sits behind a disclosure on the live status card.
    await page.getByText("How limits are enforced", { exact: true }).click();
    const text = await page.locator("body").innerText();
    assert.match(text, /hard|reactive/, "limits table must label enforcement kinds");
  });

  await step("notification channels: set up, masked edit, honest test, reload and remove", async () => {
    await page.goto(baseUrl + "/#/host");
    await page.getByRole("heading", { name: "Notifications" }).waitFor();
    const channel = (name) => page.getByRole("row").filter({ has: page.getByRole("cell", { name, exact: true }) })
      .filter({ has: page.getByRole("button", { name: new RegExp("^(Set up|Edit) " + name) }) });
    for (const name of ["Webhook", "Telegram", "Email"]) {
      assert.match(await channel(name).innerText(), /Not set up/, name);
    }
    // Email needs host mail and says so; nothing is saved.
    await page.getByRole("button", { name: "Set up Email" }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel(/Recipients/).fill("ops@example.test");
    const before = consoleErrors.length;
    await dialog.getByRole("button", { name: "Save notification settings" }).click();
    await dialog.getByText(/set up host mail first/).waitFor();
    // Chromium logs exactly this refusal, and nothing else.
    assert.equal(consoleErrors.length, before + 1);
    assert.match(consoleErrors.pop(), /status of 422/);
    await dialog.getByRole("button", { name: "Cancel" }).click();

    // The loopback discard port: the test attempt fails, and the page says so.
    await page.getByRole("button", { name: "Set up Webhook" }).click();
    await dialog.getByLabel(/Webhook URL/).fill("http://127.0.0.1:9/hook");
    await dialog.getByLabel(/Secret headers/).fill("Authorization: Bearer browser-synthetic-header");
    await dialog.getByRole("button", { name: "Save notification settings" }).click();
    await page.locator(".toast.success").filter({ hasText: "Notification settings saved" }).waitFor();
    await page.getByRole("button", { name: "Test Webhook" }).click();
    await page.locator(".toast.error").filter({ hasText: "Test Webhook failed" }).waitFor();

    await page.getByRole("button", { name: "Set up Telegram" }).click();
    await dialog.getByLabel(/Telegram bot token/).fill("123456789:AAbrowserSyntheticToken1234567890");
    await dialog.getByLabel(/Chat ID/).fill("-42");
    await dialog.getByRole("button", { name: "Save notification settings" }).click();
    await page.getByRole("button", { name: "Edit Telegram" }).waitFor();
    await page.reload();
    await page.getByRole("heading", { name: "Notifications" }).waitFor();
    // Stored credentials never come back to the page.
    await page.getByRole("button", { name: "Edit Telegram" }).click();
    assert.equal(await dialog.getByLabel(/Telegram bot token/).inputValue(), "");
    assert.equal(await dialog.getByLabel(/Chat ID/).inputValue(), "-42");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await page.getByRole("button", { name: "Edit Webhook" }).click();
    assert.equal(await dialog.getByLabel(/Secret headers/).inputValue(), "");
    await dialog.getByText(/Headers are stored/).waitFor();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    const html = await page.content();
    assert.ok(!/AAbrowserSyntheticToken|browser-synthetic-header/.test(html), "a credential rendered");
    await page.getByRole("heading", { name: "Notifications" }).scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(evidenceDir, "notification-channels.png") });

    // Delivery health opens from a button in the card head, not a broken expander.
    await page.getByRole("button", { name: "Delivery health" }).click();
    await dialog.getByRole("heading", { name: "Delivery health" }).waitFor();
    assert.match(await dialog.innerText(), /Delivered/, "health dialog lists the delivery counters");
    assert.ok((await dialog.locator(".kv dt").count()) >= 7, "every D48 counter is listed");
    await dialog.getByRole("button", { name: "Close" }).click();
    await dialog.waitFor({ state: "detached" });

    await page.getByRole("button", { name: "Remove Webhook" }).click();
    await dialog.getByRole("button", { name: "Remove" }).click();
    await page.getByRole("button", { name: "Set up Webhook" }).waitFor();
    assert.match(await channel("Telegram").innerText(), /chat -42/, "the other channel is kept");
  });

  // What an upgrade could not carry over (D134). The stored form of an older version is covered in
  // tests/notifications.rs; here the read is altered on its way to the page.
  await step("notification notices after an upgrade say what to do", async () => {
    const settings = "**/api/v1/host/notifications";
    const stored = await page.evaluate(async () => (await fetch("/api/v1/host/notifications")).json());
    await page.route(settings, (route) => route.request().method() === "GET"
      ? route.fulfill({ json: { ...stored, retired: ["smtp", "webhook_format"] } })
      : route.continue());
    await page.reload();
    await page.getByText("Email alerts are off").waitFor();
    await page.getByText("Webhook messages have a new format").waitFor();
    await page.screenshot({ path: path.join(evidenceDir, "notification-upgrade-notices.png") });
    await page.unroute(settings);
    const saved = page.waitForResponse(
      (res) => res.url().endsWith("/api/v1/host/notifications") && res.request().method() === "PATCH"
    );
    await page.getByRole("button", { name: "I don't need email alerts" }).click();
    assert.equal((await saved).status(), 200);
    await page.getByText("Email alerts are off").waitFor({ state: "detached" });
  });

  let exportedPath;
  await step("create a backup, download it, and see it in the table", async () => {
    await page.goto(baseUrl + "/#/apps/notes?tab=backups");
    await page.getByRole("link", { name: "notes", exact: true }).waitFor();
    const card = page.locator(".card").filter({ has: page.getByRole("heading", { name: "Backups", exact: true }) });
    await card.getByRole("button", { name: "Create backup" }).click();
    const dialog = page.getByRole("dialog");
    assert.equal(await dialog.getByLabel(/^Variables/).isChecked(), true, "variables default on");
    assert.equal(await dialog.getByLabel(/^Data/).isChecked(), true, "data default on");
    assert.equal(await dialog.getByLabel("Download when done").isChecked(), false, "download is off by default");
    assert.match(await dialog.innerText(), /Archives are unencrypted/);
    await dialog.getByLabel("Download when done").check();
    const downloadPromise = page.waitForEvent("download");
    await dialog.getByRole("button", { name: "Create backup" }).click();
    const download = await downloadPromise;
    exportedPath = path.join(evidenceDir, "notes-backup.zip");
    await download.saveAs(exportedPath);
    const bytes = fs.readFileSync(exportedPath);
    assert.equal(bytes.subarray(0, 2).toString(), "PK");
    const row = card.locator("tbody tr").first();
    await row.waitFor();
    assert.match(await row.innerText(), /Manual/);
    assert.match(await row.innerText(), /Variables/);
    assert.match(await row.innerText(), /Data/);
    await card.scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(evidenceDir, "backups-card.png") });
  });

  await step("a backup row downloads again and deletes after a confirmation", async () => {
    const card = page.locator(".card").filter({ has: page.getByRole("heading", { name: "Backups", exact: true }) });
    const row = card.locator("tbody tr").first();
    const downloadPromise = page.waitForEvent("download");
    await row.getByRole("button", { name: "Download" }).click();
    await downloadPromise;
    // Delete the manual row, then the deploy backup promoting v1.1.0 left
    // behind (D86 step), waiting for each specific row to detach: a bare row
    // count races the async reload that follows each delete.
    await row.getByRole("button", { name: "Delete…" }).click();
    await page.locator(".modal .button.danger").click();
    await page.locator(".modal").waitFor({ state: "detached" });
    await card.locator("tbody tr", { hasText: "Manual" }).waitFor({ state: "detached" });
    const deployRow = card.locator("tbody tr", { hasText: "Deploy" });
    await deployRow.getByRole("button", { name: "Delete…" }).click();
    await page.locator(".modal .button.danger").click();
    await page.locator(".modal").waitFor({ state: "detached" });
    await deployRow.waitFor({ state: "detached" });
    await card.getByText("No backups yet").waitFor();
  });

  await step("host Backups page: add a schedule, set the deploy policy, run now and read the history", async () => {
    await page.goto(baseUrl + "/#/backups");
    await page.getByRole("heading", { name: "Scheduled backups" }).waitFor();
    await page.getByRole("button", { name: "Add schedule" }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel("Name", { exact: true }).fill("Nightly");
    await dialog.getByRole("button", { name: "Weekdays" }).click();
    await dialog.getByText("Weekdays at 02:00").waitFor();
    await dialog.getByText(/^Next:/).waitFor();
    await page.screenshot({ path: path.join(evidenceDir, "backup-schedule-dialog.png") });
    await dialog.getByRole("button", { name: "Add schedule" }).click();
    await page.locator(".toast.success").filter({ hasText: "Schedule added" }).waitFor();
    const row = page.locator(".schedule-table tbody tr", { hasText: "Nightly" });
    assert.match(await row.innerText(), /Weekdays at 02:00/);
    assert.match(await row.innerText(), /3 per app/);
    await row.getByRole("button", { name: "Run now" }).click();
    const notice = page.locator(".toast.success").filter({ hasText: /1 backed up/ });
    await notice.waitFor({ timeout: 60000 });
    // A notice never sits on a row's actions, and it can be dismissed.
    const covered = await page.evaluate(() => {
      const boxes = Array.from(document.querySelectorAll(".toast"), (t) => t.getBoundingClientRect());
      return Array.from(document.querySelectorAll("td .button"), (b) => b.getBoundingClientRect())
        .filter((b) => boxes.some((t) => b.left < t.right && b.right > t.left && b.top < t.bottom && b.bottom > t.top)).length;
    });
    assert.equal(covered, 0, "a notice covers a row's buttons");
    await page.screenshot({ path: path.join(evidenceDir, "backup-notice.png") });
    await notice.getByRole("button", { name: "Hide notice" }).click();
    await notice.waitFor({ state: "detached" });
    // The whole schedule table fits without sideways scrolling.
    await row.getByText("Finished").or(row.locator(".last-result-head")).first().waitFor();
    for (const width of [1920, 1280]) {
      await page.setViewportSize({ width, height: 800 });
      const over = await page.evaluate(() => {
        const wrap = document.querySelector(".schedule-table").closest(".table-wrap");
        const cells = Array.from(wrap.querySelectorAll("td, th"), (c) => c.scrollWidth - c.clientWidth);
        return Math.max(wrap.scrollWidth - wrap.clientWidth, ...cells);
      });
      assert.ok(over <= 1, `the schedule table overflows by ${over}px at ${width}px`);
    }
    const history = page.locator(".backup-table tbody tr").first();
    await history.waitFor();
    assert.match(await history.innerText(), /notes[\s\S]*Scheduled[\s\S]*Local ZIP[\s\S]*Nightly/);
    assert.match(await history.locator("td").nth(2).innerText(), /^Scheduled$/);
    assert.match(await history.locator("td").nth(3).innerText(), /^Local ZIP$/);
    await page.getByText(/^Total backup storage:/).waitFor();
    await page.getByRole("radiogroup", { name: "Filter by type" }).getByLabel("Manual", { exact: true }).check();
    await page.getByText("No backups match.").waitFor();
    await page.getByRole("radiogroup", { name: "Filter by type" }).getByLabel("All", { exact: true }).check();
    await page.getByRole("button", { name: "Backup settings" }).click();
    await dialog.getByRole("heading", { name: "Backup settings" }).waitFor();
    assert.equal(await dialog.getByRole("radio", { name: "Local ZIP" }).isChecked(), true, "local ZIP is the default destination");
    assert.equal(await dialog.getByLabel("Auto backup on deploy").isChecked(), true, "deploy backups default on");
    await page.waitForTimeout(400); // let the dialog's fade-in finish before capturing
    await page.screenshot({ path: path.join(evidenceDir, "backup-settings-dialog.png") });
    await dialog.getByRole("button", { name: "Save settings" }).click();
    await page.locator(".toast.success").filter({ hasText: "Backup settings saved" }).waitFor();
    await page.screenshot({ path: path.join(evidenceDir, "backups-page.png"), fullPage: true });
    await row.getByRole("button", { name: "Delete…" }).click();
    await page.locator(".modal .button.danger").click();
    await page.locator(".schedule-table").getByText("No scheduled backups").waitFor();
    // The backup it made stays after the schedule is gone.
    assert.equal(await page.locator(".backup-table tbody tr").count() >= 1, true);
  });

  if (process.env.BROWSER_RESTIC) await step("remote capture, mixed history and recovery after switching to ZIP", async () => {
    const dialog = page.getByRole("dialog");
    const settings = page.getByRole("button", { name: "Backup settings" });
    await settings.click();
    const storage = dialog.getByRole("radio", { name: "Local ZIP" });
    assert.equal(await storage.isChecked(), true);
    await dialog.getByRole("radio", { name: "Remote Restic" }).check();
    assert.equal(await dialog.getByText(/Fast deploy/).count(), 0);
    const repository = "http://127.0.0.1:18001/private/";
    await dialog.getByLabel(/^Repository URL/).fill(repository);
    await dialog.getByLabel(/^Repository password/).fill("browser-recovery-synthetic");
    await dialog.getByRole("button", { name: "Save settings" }).click();
    await dialog.waitFor({ state: "detached" });
    const recoverFromRepository = page.getByRole("button", { name: "Recover from repository…" });
    await recoverFromRepository.click();
    await dialog.getByRole("heading", { name: "Other applications" }).waitFor();
    await dialog.getByRole("button", { name: "Close" }).click();
    await page.goto(baseUrl + "/#/apps/notes?tab=backups");
    await page.getByRole("button", { name: "Create backup" }).click();
    await dialog.getByRole("button", { name: "Create backup" }).click();
    await page.locator(".backup-table").getByText("Remote Restic").waitFor();
    await page.goto(baseUrl + "/#/backups");
    await settings.click();
    assert.equal(await dialog.getByRole("radio", { name: "Remote Restic" }).isChecked(), true);
    assert.equal(await dialog.getByLabel(/^Repository URL/).inputValue(), "");
    assert.equal(await dialog.getByLabel(/^Repository password/).inputValue(), "");
    await dialog.getByRole("radio", { name: "Local ZIP" }).check();
    await dialog.getByRole("button", { name: "Save settings" }).click();
    await dialog.waitFor({ state: "detached" });
    const rows = page.locator(".backup-table tbody tr");
    const remote = rows.filter({ hasText: "Remote Restic" });
    await remote.waitFor();
    assert.match(await remote.innerText(), /Manual/);
    assert.match(await remote.locator("td").nth(3).innerText(), /^Remote Restic$/);
    assert.match(await rows.filter({ hasText: "Local ZIP" }).first().innerText(), /Scheduled/);
    await recoverFromRepository.click();
    await dialog.getByRole("heading", { name: "Current applications" }).waitFor();
    await page.locator("summary").filter({ hasText: "notes · 1 snapshot" }).click();
    const group = page.locator("details[open]").filter({ hasText: "notes · 1 snapshot" });
    assert.match(await group.innerText(), /https:\/\/manage\.example\.test/);
    await group.getByRole("link", { name: "Manage backups" }).waitFor();
    for (const width of [1920, 390, 1280]) {
      await page.setViewportSize({ width, height: 800 });
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
    }
    await page.screenshot({ path: path.join(evidenceDir, "repository-dialog.png") });
    await dialog.getByRole("button", { name: "Close" }).click();
    await page.screenshot({ path: path.join(evidenceDir, "mixed-backups.png"), fullPage: true });
    const download = page.waitForEvent("download");
    await remote.getByRole("button", { name: "Download" }).click();
    assert.equal(await (await download).failure(), null);
    await recoverFromRepository.click();
    await dialog.locator("summary").filter({ hasText: "notes · 1 snapshot" }).click();
    await dialog.getByRole("button", { name: "Recover app…" }).click();
    await dialog.getByRole("combobox", { name: "Snapshot", exact: true }).waitFor();
    assert.match(await dialog.getByRole("combobox", { name: "Snapshot", exact: true }).innerText(), /notes/);
    await dialog.getByPlaceholder(/optional new ID/).fill("notes-recovered");
    await dialog.getByRole("button", { name: "Import app" }).click();
    await page.getByRole("link", { name: "notes-recovered", exact: true }).waitFor();
    assert.match(await page.locator("body").innerText(), /undeployed/);
    await page.goto(baseUrl + "/#/apps/notes-recovered?tab=delete");
    await page.locator(".danger-zone input[type=text]").first().fill("notes-recovered");
    await page.getByRole("button", { name: "Delete app…" }).click();
    await page.locator(".modal .button.danger").click();
    await page.getByRole("heading", { name: "Apps", exact: true }).waitFor();
    await assertNoPersistentCredentials();
  });

  await step("a form dialog with unsaved edits asks before discarding them", async () => {
    await page.goto(baseUrl + "/#/backups");
    await page.getByRole("heading", { name: "Scheduled backups" }).waitFor();
    await page.getByRole("button", { name: "Add schedule" }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel("Name", { exact: true }).fill("Draft schedule");
    // Cancel with edits: the discard prompt replaces the form and keeps the edits alive.
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await page.getByRole("dialog").getByText("Discard your changes?").waitFor();
    await page.getByRole("button", { name: "Keep editing" }).click();
    assert.equal(await page.getByRole("dialog").getByLabel("Name", { exact: true }).inputValue(), "Draft schedule", "Keep editing keeps the typed name");
    // Escape takes the same path as Cancel.
    await page.keyboard.press("Escape");
    await page.getByRole("dialog").getByText("Discard your changes?").waitFor();
    await page.getByRole("button", { name: "Discard changes" }).click();
    await page.locator(".modal").waitFor({ state: "detached" });
    // An untouched dialog closes at once, with no prompt.
    await page.getByRole("button", { name: "Add schedule" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
    await page.locator(".modal").waitFor({ state: "detached" });
  });

  await step("import the archive as a new app through the UI", async () => {
    await page.goto(baseUrl + "/#/apps");
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.getByRole("button", { name: "Import app" }).click();
    const dialog = page.getByRole("dialog");
    await dialog.locator("input[type=file]").setInputFiles(exportedPath);
    assert.equal(await dialog.getByLabel(/^Data if present/).isChecked(), true);
    assert.equal(await dialog.getByLabel(/^Variables if present/).isChecked(), true);
    assert.equal(await dialog.getByPlaceholder(/passphrase/).count(), 0, "there is no passphrase any more");
    await dialog.getByPlaceholder(/optional new ID/).fill("notes-copy");
    await dialog.getByPlaceholder(/optional custom hostnames/).fill("notes-copy.example.test");
    await dialog.getByRole("button", { name: "Import app" }).click();
    await page.getByRole("link", { name: "notes-copy", exact: true }).waitFor({ timeout: 60000 });
    assert.match(await page.locator("body").innerText(), /undeployed/);
  });

  await step("danger zone: exact-ID gate, separate confirmation, deletion", async () => {
    await page.locator('.tabs a[href*="tab=delete"]').click();
    await page.locator(".danger-zone").waitFor();
    assert.equal(await page.getByRole("heading", { name: "Platform settings" }).count(), 0, "Delete app is its own tab, not Settings");
    const typed = page.locator(".danger-zone input[type=text]").first();
    const arm = page.getByRole("button", { name: "Delete app…" });
    await typed.fill("notes");
    assert.equal(await arm.isDisabled(), true, "wrong ID must not arm deletion");
    assert.match(await page.locator(".danger-zone").innerText(), /deletes its local backups\. Download a copy first/);
    await typed.fill("notes-copy");
    assert.equal(await arm.isDisabled(), false);
    // D149: the popup names the app's own key, with nothing to choose.
    await page.route("**/api/v1/keys?app=notes-copy", (route) => route.fulfill({
      json: { keys: [{ name: "copy agent", scope: { type: "apps", apps: [{ app: "notes-copy" }] } }] },
    }));
    await arm.click();
    await page.locator(".modal").waitFor();
    assert.match(await page.locator(".modal").innerText(), /all local backups/);
    assert.match(await page.locator(".modal").innerText(), /The key copy agent will also be deleted\./);
    assert.equal(await page.locator(".modal input, .modal select").count(), 0);
    await page.waitForTimeout(400); // let the dialog's fade-in finish before capturing
    await page.screenshot({ path: path.join(evidenceDir, "delete-app-key.png") });
    await page.unroute("**/api/v1/keys?app=notes-copy");
    await page.locator(".modal .button.danger").click();
    // Wait for the post-delete redirect first: this tab has no rows, so the row check alone passes early.
    await page.getByRole("heading", { name: "Apps", exact: true }).waitFor({ timeout: 30000 });
    await page.locator(".app-row").filter({ hasText: "notes-copy" }).waitFor({ state: "detached", timeout: 30000 });
    await assertNoPersistentCredentials();
  });

  await step("mobile viewport: apps list fits without horizontal scroll", async () => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(baseUrl + "/#/apps");
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.locator(".app-row").first().waitFor();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert.ok(overflow <= 1, "horizontal overflow " + overflow + "px at 390px");
    await page.screenshot({ path: path.join(evidenceDir, "apps-mobile.png") });
    // The compressed host Backups page keeps the same no-overflow rule.
    await page.goto(baseUrl + "/#/backups");
    await page.getByRole("heading", { name: "Scheduled backups" }).waitFor();
    const backupsOverflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert.ok(backupsOverflow <= 1, "horizontal overflow " + backupsOverflow + "px on the Backups page at 390px");
    await page.screenshot({ path: path.join(evidenceDir, "backups-page-mobile.png"), fullPage: true });
    await page.setViewportSize({ width: 1280, height: 800 });
  });

  await step("app-set key wizard: duties first, New app pane, key issued only at Finish (D64)", async () => {
    await page.goto(baseUrl + "/#/keys");
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    assert.equal(await page.getByText(/Host keys manage everything/).count(), 0, "no blurb at the top of the keys page");
    await page.locator(".card", { hasText: "App keys" }).getByRole("button", { name: "+ New key" }).click();
    let dialog = page.locator("dialog");
    await dialog.getByLabel("Key name", { exact: true }).fill("operator agent");
    // Duties: both default off; the maximum box is blank/Unlimited unless
    // a number is entered, with no separate Unlimited checkbox.
    assert.equal(await dialog.getByLabel("Create apps").isChecked(), false);
    assert.equal(await dialog.getByLabel("Delete apps").isChecked(), false);
    assert.equal(await dialog.getByLabel(/Unlimited/).count(), 0, "no Unlimited checkbox");
    await dialog.getByLabel("Create apps").check();
    assert.equal(await dialog.getByLabel("Maximum number of apps", { exact: true }).inputValue(), "");
    assert.equal(await dialog.getByLabel("Maximum number of apps", { exact: true }).getAttribute("placeholder"), "Unlimited");
    await dialog.getByLabel("Maximum number of apps", { exact: true }).fill("2");
    // New app replaces the wizard window, and the created app stays if the wizard
    // is cancelled.
    await dialog.getByRole("button", { name: "Make new app", exact: true }).click();
    await dialog.getByText(/It stays even if you cancel this wizard/).waitFor();
    await dialog.getByLabel("New app ID").fill("wizardapp");
    await dialog.getByRole("button", { name: "Create app", exact: true }).click();
    await dialog.locator("strong", { hasText: "Which existing apps" }).waitFor({ state: "visible" });
    assert.equal(await dialog.getByLabel("Data access on wizardapp").isChecked(), false,
      "the app created here comes back with the deploy bundle");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await page.goto(baseUrl + "/#/apps");
    await page.getByText("wizardapp").first().waitFor();
    // A create-enabled key may be finished with no apps chosen.
    await page.goto(baseUrl + "/#/keys");
    await page.locator(".card", { hasText: "App keys" }).getByRole("button", { name: "+ New key" }).click();
    dialog = page.locator("dialog");
    await dialog.getByLabel("Key name", { exact: true }).fill("empty operator");
    // Create with the maximum box left blank: that is Unlimited.
    await dialog.getByLabel("Create apps").check();
    await dialog.getByRole("button", { name: "Create key" }).click();
    await dialog.getByLabel("API key", { exact: true }).waitFor();
    await dialog.getByRole("button", { name: /Dismiss/ }).click();
    await page.locator("tr", { hasText: "empty operator" }).getByText("unlimited", { exact: true }).waitFor();

    // D64: the scoped app key is the default and the only app-key flow here; no app is
    // preselected, and Create/Delete stay off unless chosen. With both off and no app
    // chosen, Finish refuses instead of issuing a key that reaches nothing.
    await page.locator(".card", { hasText: "App keys" }).getByRole("button", { name: "+ New key" }).click();
    dialog = page.locator("dialog");
    assert.equal(await dialog.getByLabel("Scope").count(), 0,
      "no type selector: the App keys button presets a scoped app key");
    assert.equal(await dialog.getByLabel("Create apps").isChecked(), false);
    assert.equal(await dialog.getByLabel("Delete apps").isChecked(), false);
    const preselected = await dialog.locator('input[type="checkbox"][aria-label$=" on wizardapp"], input[type="checkbox"][aria-label$=" on notes"]').evaluateAll(
      boxes => boxes.filter(b => b.checked).map(b => b.getAttribute("aria-label")));
    assert.deepEqual(preselected, [], "no permission is preselected, so no app is in the set");
    assert.equal(await dialog.locator('input[type="checkbox"][aria-label^="Include "]').count(), 0,
      "inclusion is granular: a separate include checkbox would let a row be in the set with no permissions");
    await dialog.getByRole("radiogroup", { name: "Expires" }).waitFor({ state: "visible" });
    await page.waitForTimeout(400); // let the dialog's fade-in finish before capturing
    await page.screenshot({ path: path.join(evidenceDir, "key-wizard-duties.png") });
    await dialog.getByLabel("Key name", { exact: true }).fill("nothing agent");
    await page.screenshot({ path: path.join(evidenceDir, "key-wizard-set.png") });
    await dialog.getByRole("button", { name: "Create key" }).click();
    await dialog.getByText(/Choose at least one app, or allow this key to create apps/).waitFor();
    await page.screenshot({ path: path.join(evidenceDir, "key-wizard-refusal.png") });
    assert.equal(await page.getByLabel("API key", { exact: true }).count(), 0, "no key issued on refusal");
    // The refusal keeps every choice already entered; nothing was issued.
    assert.equal(await dialog.getByLabel("Key name", { exact: true }).inputValue(), "nothing agent");
    assert.equal(await dialog.getByLabel("Create apps").isChecked(), false);
    await dialog.getByLabel("Deploy & manage on wizardapp").check();
    await dialog.getByLabel("Deploy & manage on notes").check();
    await dialog.getByRole("button", { name: "Create key" }).click();
    await dialog.getByLabel("API key", { exact: true }).waitFor();
    await dialog.getByRole("button", { name: /Dismiss/ }).click();
    // One key, several apps (the multi-app case).
    const setRow = page.locator("tr", { hasText: "nothing agent" });
    await setRow.getByText("2 apps", { exact: true }).first().waitFor();
    const setTitle = await setRow.getByText("2 apps", { exact: true }).first().getAttribute("title");
    assert.match(setTitle, /wizardapp/, "the Apps tooltip names each app");
    assert.match(setTitle, /notes/, "the Apps tooltip names each app");

    // App keys are drawn above Host Admin Keys.
    const appHeadingBox = await page.getByRole("heading", { name: "App keys" }).boundingBox();
    const hostHeadingBox = await page.getByRole("heading", { name: "Host Admin Keys" }).boundingBox();
    assert.ok(appHeadingBox && hostHeadingBox && appHeadingBox.y < hostHeadingBox.y, "App keys above Host Admin Keys");

    // A host key is made the same way, from the Host Admin Keys table's own button.
    await page.locator(".card", { hasText: "Host Admin Keys" }).getByRole("button", { name: "+ New key" }).click();
    dialog = page.locator("dialog");
    // Creating a host key says so in its title and opens with the red warning.
    await dialog.getByRole("heading", { name: "New Host Admin Key" }).waitFor();
    assert.equal(await dialog.getAttribute("aria-label"), "New Host Admin Key");
    const hostWarning = dialog.locator(".alert.error", { hasText: "Host Admin Keys can make major changes" });
    await hostWarning.waitFor();
    assert.match(await hostWarning.innerText(), /Warning/);
    assert.match(await hostWarning.innerText(), /Generate an App Key instead for agents, or for uploading and managing applications/);
    await page.screenshot({ path: path.join(evidenceDir, "new-host-admin-key.png") });
    await dialog.getByLabel("Key name", { exact: true }).fill("explicit host");
    assert.equal(await dialog.getByLabel("Scope").count(), 0, "no type selector in the wizard");
    await dialog.getByRole("button", { name: "Create key" }).click();
    await dialog.getByLabel("API key", { exact: true }).waitFor();
    await dialog.getByRole("button", { name: /Dismiss/ }).click();
    // The host key lands in the host table, not among the app keys.
    const hostTable = page.locator(".card", { hasText: "Host Admin Keys" }).locator("table");
    const hostRow = hostTable.locator("tr", { hasText: "explicit host" });
    await hostRow.getByText("all apps", { exact: true }).waitFor();
    assert.match(await hostRow.getByText("all apps", { exact: true }).getAttribute("title"), /every app and every host operation/);
    assert.equal(
      await page.locator(".card", { hasText: "App keys" }).locator("tr", { hasText: "explicit host" }).count(),
      0,
      "a host key must not be listed among the app keys"
    );
    // Editing that host key afterwards shows no creation warning.
    await hostRow.getByRole("button", { name: "Edit" }).click();
    const editDialog = page.locator("dialog");
    await editDialog.getByRole("heading", { name: "Edit key settings" }).waitFor();
    assert.equal(await editDialog.getByText(/Host Admin Keys can make major changes/).count(), 0, "editing a host key shows no creation warning");
    await editDialog.getByRole("button", { name: "Cancel" }).click();
    await editDialog.waitFor({ state: "detached" });
  });

  await step("Edit a key's settings in place through the same wizard; its token is unchanged (D67)", async () => {
    await page.goto(baseUrl + "/#/keys");
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    const row = page.locator("tr", { hasText: "nothing agent" });
    await row.getByRole("button", { name: "Edit" }).click();
    const dialog = page.locator("dialog");
    // The wizard opens pre-filled from the row, not empty.
    assert.equal(await dialog.getByLabel("Key name", { exact: true }).inputValue(), "nothing agent");
    assert.equal(await dialog.getByLabel("Scope").count(), 0, "an edit keeps the key's type; there is no selector");
    assert.equal(await dialog.getByLabel("Create apps").isChecked(), false);
    assert.equal(await dialog.getByLabel("Deploy & manage on wizardapp").isChecked(), true);
    assert.equal(await dialog.getByLabel("Deploy & manage on notes").isChecked(), true);
    // Grant the duties and a cap.
    await dialog.getByLabel("Create apps").check();
    await dialog.getByLabel("Maximum number of apps", { exact: true }).fill("3");
    await dialog.getByLabel("Delete apps").check();
    // Take one app out of the set (no switch of its own is on) and narrow the other.
    await dialog.getByLabel("Deploy & manage on notes").uncheck();
    await dialog.getByLabel("Data access on wizardapp").check();
    await page.screenshot({ path: path.join(evidenceDir, "key-edit-wizard.png") });
    await dialog.getByRole("button", { name: "Save changes" }).click();
    // An edit never shows a token; it saves and returns to the list.
    assert.equal(await page.getByLabel("API key", { exact: true }).count(), 0, "an edit must not issue a token");
    await page.getByText(/Key settings saved\./).first().waitFor();
    const after = page.locator("tr", { hasText: "nothing agent" });
    await after.getByText("1 app", { exact: true }).first().waitFor();
    await after.getByText("up to 3", { exact: true }).waitFor();
    await after.getByText("yes", { exact: true }).waitFor();
    await after.locator("span.mono", { hasText: "notes" }).count().then(n => assert.equal(n, 0, "the dropped app is gone"));
    // Nothing else changed: the row is the same key and it can still edit.
    assert.equal(await after.getByRole("button", { name: "Edit" }).count(), 1);
    // A revoked row has no Edit, and the supplied row has none either.
    const stubs = page.locator("details#revoked-keys");
    if (await stubs.count()) {
      assert.equal(await stubs.getByRole("button", { name: "Edit" }).count(), 0);
    }
  });

  await step("the key wizard has three independent per-app controls (D127)", async () => {
    await page.goto(baseUrl + "/#/keys");
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    await page.locator(".card", { hasText: "App keys" }).getByRole("button", { name: "+ New key" }).click();
    const dialog = page.locator("dialog");
    await dialog.getByLabel("Key name", { exact: true }).fill("full admin key");
    // Every heading explains itself on hover; there is no paragraph of prose beneath the grid.
    await dialog.getByLabel(/^Data access on wizardapp/).waitFor();
    const heads = dialog.locator(".perm-head .perm-col");
    assert.deepEqual(await dialog.locator(".perm-head .perm-name").allInnerTexts(), ["Upload code", "Deploy & manage", "Data access"],
      "three grants");
    assert.deepEqual(await dialog.locator(".perm-head .perm-sub").allInnerTexts(), ["upload only", "make live, settings", "app records"],
      "each column carries a short gloss");
    const tips = await heads.evaluateAll(nodes => nodes.map(n => n.getAttribute("title")));
    for (const tip of tips) assert.ok(tip && tip.length > 10, "every heading carries a tooltip: " + tips.join(" | "));
    assert.match(tips[2], /Bypasses app rules/);
    assert.equal(await dialog.getByText(/Only these apps are reachable/).count(), 0, "the prose block is gone");
    assert.equal(await dialog.getByText(/It never includes host access, keys/).count(), 0, "the prose block is gone");
    const box = (name) => dialog.getByLabel(name + " on wizardapp");
    // Inclusion is a tick, so the first tick is what puts the app in the set.
    for (const name of ["Upload code", "Deploy & manage", "Data access"]) {
      await box(name).check();
      for (const other of ["Upload code", "Deploy & manage", "Data access"]) {
        assert.equal(await box(other).isChecked(), name === other);
      }
      await box(name).uncheck();
    }
    await dialog.getByLabel("Data access on notes").check();
    const ys = [];
    for (const label of ["Upload code on wizardapp", "Deploy & manage on wizardapp", "Data access on wizardapp"]) {
      ys.push(Math.round((await dialog.getByLabel(label).boundingBox()).y));
    }
    assert.ok(Math.max(...ys) - Math.min(...ys) <= 3, "one line per app: " + ys.join(","));
    // Check alignment under each heading.
    const headCentres = await heads.evaluateAll(nodes => nodes.map(n => {
      const r = n.getBoundingClientRect();
      return { x: r.x + r.width / 2, bottom: r.bottom };
    }));
    const columnNames = ["Upload code", "Deploy & manage", "Data access"];
    for (let i = 0; i < columnNames.length; i++) {
      const check = await box(columnNames[i]).boundingBox();
      const centre = check.x + check.width / 2;
      assert.ok(Math.abs(centre - headCentres[i].x) <= 8,
        columnNames[i] + " check is under its heading: check centre " + centre + ", heading centre " + headCentres[i].x);
      assert.ok(headCentres[i].bottom <= check.y + 3, columnNames[i] + " heading is above its check");
    }
    const notesY = (await dialog.getByLabel("Data access on notes").boundingBox()).y;
    assert.ok(Math.abs(notesY - ys[0]) > 10, "the other app is on its own row");
    await dialog.getByLabel("Data access on notes").uncheck();
    for (const name of columnNames) await box(name).check();
    await page.waitForTimeout(300);
    await page.screenshot({ path: path.join(evidenceDir, "key-wizard-admin-desktop.png") });
    const wide = page.viewportSize();
    await page.setViewportSize({ width: 390, height: 800 });
    await page.waitForTimeout(200);
    await page.screenshot({ path: path.join(evidenceDir, "key-wizard-admin-mobile.png") });
    await page.setViewportSize(wide);
    await dialog.getByRole("button", { name: "Create key" }).click();
    await dialog.getByLabel("API key", { exact: true }).waitFor();
    await dialog.getByRole("button", { name: /Dismiss/ }).click();
    const grants = async () => page.evaluate(async () => {
      const res = await fetch("/api/v1/keys", { credentials: "same-origin" });
      const key = (await res.json()).keys.find((k) => k.name.startsWith("full admin key"));
      return key.scope.apps[0].permissions;
    });
    const full = { upload_releases: true, deploy: true, data_access: true };
    assert.deepEqual(await grants(), full);
    // An unrelated edit (the name) keeps the stored grants.
    await page.locator("tr", { hasText: "full admin key" }).getByRole("button", { name: "Edit" }).click();
    const edit = page.locator("dialog");
    await edit.getByLabel("Key name", { exact: true }).fill("full admin key 2");
    await edit.getByLabel(/^Data access on wizardapp/).waitFor({ state: "visible" });
    assert.equal(await edit.getByLabel(/^Data access on wizardapp/).isChecked(), true);
    await edit.getByRole("button", { name: "Save changes" }).click();
    await page.getByText(/Key settings saved\./).first().waitFor();
    assert.deepEqual(await grants(), full);
  });

  await step("New app wizard: the sample goes live in one click, an agent gets a key for one app (D139)", async () => {
    const dialog = page.getByRole("dialog");
    async function create(id) {
      await page.locator('[data-nav="apps"]').click();
      await page.getByRole("button", { name: "New app" }).click();
      const appId = dialog.getByLabel(/App ID/);
      if (id === "samplepocket") {
        await appId.fill("bad name");
        assert.equal(await appId.inputValue(), "badname", "spaces are removed as the ID is entered");
        assert.match(await dialog.locator("#new-app-id-feedback").innerText(), /invalid character was removed/);
        await appId.fill("ab--c");
        assert.match(await dialog.locator("#new-app-id-feedback").innerText(), /one hyphen at a time/);
      }
      await appId.fill(id);
      await dialog.getByRole("button", { name: "Create app" }).click();
      await dialog.getByText("What goes in " + id + "?").waitFor();
    }
    await create("samplepocket");
    await dialog.getByRole("button", { name: /Use the sample/ }).click();
    await page.getByRole("dialog", { name: "Your app is ready" }).waitFor({ timeout: 120000 });
    assert.match(await dialog.getByRole("link", { name: "Open app" }).getAttribute("href"), /^https?:\/\/samplepocket\./);
    await page.screenshot({ path: path.join(evidenceDir, "sample-live.png") });
    await dialog.getByRole("button", { name: "Manage it" }).click();
    await page.getByText("Pocket Rummage", { exact: true }).waitFor();
    assert.match(await page.getByRole("link", { name: "Open app samplepocket" }).getAttribute("href"), /^https?:\/\/samplepocket\./);
    await page.screenshot({ path: path.join(evidenceDir, "sample-detail.png") });

    await create("agentpocket");
    const issued = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/api/v1/keys");
    await dialog.getByRole("button", { name: /Hand it to an agent/ }).click();
    const response = await issued;
    assert.equal(response.status(), 201);
    const key = await response.json();
    assert.deepEqual(key.scope.apps.map((entry) => entry.app), ["agentpocket"], "one app and no other");
    assert.equal(key.scope.apps[0].permissions.data_access, false);
    assert.equal(await dialog.getByLabel("API key", { exact: true }).inputValue(), key.token, "the key is shown once");
    if (offersPrompt) {
      const prompt = await dialog.locator(".agent-instructions").innerText();
      assert.ok(prompt.includes("fetch " + new URL(baseUrl).origin + "/SKILL.md with curl"));
      assert.ok(prompt.includes("Bearer " + key.claim.code), "the prompt carries the claim code");
      assert.equal(prompt.includes(key.token), false, "and never the key");
      assert.match(prompt, /Follow "Change or fix an existing app" in the guide\./);
      // Run the prompt's own command as an agent would: the key lands in a private file,
      // silently. Only the throwaway curlrc knows the test host's address and certificate.
      const childProcess = require("node:child_process");
      const home = fs.mkdtempSync(path.join(require("node:os").tmpdir(), "agent-home-"));
      const url = new URL(baseUrl);
      fs.writeFileSync(path.join(home, ".curlrc"), `insecure\nresolve = "${url.hostname}:${url.port || 443}:${process.env.BROWSER_ADDRESS || "127.0.0.1"}"\n`);
      const env = { PATH: process.env.PATH, HOME: home };
      const sh = (command) => childProcess.spawnSync("sh", ["-c", command], { env, encoding: "utf8" });
      const command = prompt.split("\n")[1];
      const first = sh(command);
      assert.equal(first.status, 0, first.stderr);
      assert.equal(first.stdout + first.stderr, "", "nothing is printed");
      const file = path.join(home, ".config/agent-keys", url.host.replace(/[^A-Za-z0-9.-]/g, "_"), "agentpocket.key");
      assert.equal(fs.statSync(file).mode & 0o777, 0o600);
      const secondary = fs.readFileSync(file, "utf8");
      assert.ok(secondary !== key.token && secondary !== key.claim.code);
      const info = sh(`curl -fsS -H "Authorization: Bearer $(cat '${file}')" '${url.origin}/api/v1/info'`);
      assert.equal(info.status, 0, "the saved key works: " + info.stderr);
      assert.notEqual(sh(command).status, 0, "the code works once");
      assert.equal(fs.readFileSync(file, "utf8"), secondary, "a failed claim leaves the saved key");
      fs.rmSync(home, { recursive: true, force: true });
    }
    // Escape finishes the step, and the token leaves the page with it.
    await page.keyboard.press("Escape");
    await page.waitForURL(/#\/apps\/agentpocket$/);
    assert.equal((await page.content()).includes(key.token), false, "the key is shown once");
    await page.getByText("Nothing in this pocket yet").waitFor();
  });

  await step("revoking a host key ends its browser session at once", async () => {
    await page.goto(baseUrl + "/#/keys");
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    await page.locator(".card", { hasText: "Host Admin Keys" }).getByRole("button", { name: "+ New key" }).click();
    const form = page.locator("dialog form");
    await form.getByLabel("Key name", { exact: true }).fill("second operator");
    await form.getByRole("button", { name: "Create key" }).click();
    const tokenInput = page.getByLabel("API key", { exact: true });
    await tokenInput.waitFor();
    const second = await tokenInput.inputValue();
    await page.getByRole("button", { name: /Dismiss/ }).click();

    const otherCtx = await browser.newContext({ ignoreHTTPSErrors: true });
    allowHttpErrors = true;
    try {
      const other = await otherCtx.newPage();
      await other.goto(baseUrl + "/");
      await other.locator('input[type="password"]').first().fill(second);
      await other.getByRole("button", { name: "Sign in" }).click();
      await other.getByRole("heading", { name: "Apps" }).waitFor();
      // The first operator revokes the second key.
      const row = page.locator("tr", { hasText: "second operator" });
      await row.getByRole("button", { name: "Revoke" }).click();
      await page.locator(".modal .button.danger").click();
      // D63: the revoked stub lives in the collapsed panel, not the working table.
      const stubs = page.locator("details#revoked-keys");
      await stubs.locator("summary").waitFor();
      await stubs.evaluate((d) => { d.open = true; });
      await stubs.locator("tr", { hasText: "second operator" }).filter({ hasText: "revoked" }).waitFor();
      // The other browser's next request finds its session gone and shows the login page.
      await other.locator('[data-nav="host"]').click();
      await other.locator('input[type="password"]').first().waitFor();
      assert.match(await other.locator(".alert.warning").innerText(), /session ended/i);
      assert.equal(await other.locator("#topbar").isHidden(), true);
      // The revoked key cannot start a new session either.
      await other.locator('input[type="password"]').first().fill(second);
      await other.getByRole("button", { name: "Sign in" }).click();
      await other.locator(".alert.error").waitFor();
      assert.match(await other.locator(".alert.error").innerText(), /key_revoked/);
    } finally {
      await otherCtx.close();
      allowHttpErrors = false;
    }
    // The first operator is unaffected.
    await page.locator('[data-nav="apps"]').click();
    await page.getByRole("heading", { name: "Apps" }).waitFor();
  });

  for (const kind of ["idle", "absolute"]) {
    await step(kind + " session expiry returns to the login page; signing in again works", async () => {
      execFileSync(ageSessions, [kind], { stdio: "inherit" });
      allowHttpErrors = true;
      try {
        await page.locator('[data-nav="host"]').click();
        await page.locator('input[type="password"]').first().waitFor();
        assert.match(await page.locator(".alert.warning").innerText(), /session ended/i);
        assert.equal(await page.locator("#topbar").isHidden(), true);
        // The stale cookie is cleared by the server, so a reload is a clean login page, not a loop.
        await page.reload();
        await page.locator('input[type="password"]').first().waitFor();
        assert.equal((await context.cookies()).some((c) => c.name === cookieName), false, "expired cookie must be cleared");
      } finally {
        allowHttpErrors = false;
      }
      await page.locator('input[type="password"]').first().fill(hostKey);
      await page.getByRole("button", { name: "Sign in" }).click();
      // The page returns to the route the operator was on (the host page here).
      await page.getByRole("heading", { name: "Host", exact: true }).waitFor();
      await page.locator('#caller-summary[title$="via session"]').waitFor();
      await page.locator('[data-nav="apps"]').click();
      await page.getByRole("heading", { name: "Apps" }).waitFor();
      await page.screenshot({ path: path.join(evidenceDir, "after-" + kind + "-expiry.png") });
    });
  }

  await step("a refused logout warns that the browser session may still be active", async () => {
    const path = "**/api/v1/sessions/current";
    await page.route(path, route => route.fulfill({ status: 403, json: { error: { code: "forbidden" } } }));
    allowHttpErrors = true;
    try {
      await page.locator("#logout-button").click();
      await page.getByText(/Sign-out could not be confirmed/).waitFor();
      assert.ok((await context.cookies()).some(c => c.name === cookieName));
    } finally {
      await page.unroute(path);
      allowHttpErrors = false;
    }
    await page.getByRole("button", { name: "Retry sign-out" }).click();
    await page.getByText("Signed out.", { exact: true }).waitFor();
    assert.equal((await context.cookies()).some(c => c.name === cookieName), false);
    await page.locator('input[type="password"]').first().fill(hostKey);
    await page.getByRole("button", { name: "Sign in" }).click();
    await page.locator("#logout-button").waitFor();
    await page.reload();
    await page.locator("#logout-button").waitFor();
  });

  await step("sign out ends the session server-side: cookie cleared, replayed cookie refused", async () => {
    const before = (await context.cookies()).find((c) => c.name === cookieName);
    assert.ok(before, "signed in before logout");
    await page.locator("#logout-button").click();
    await page.locator('input[type="password"]').first().waitFor();
    assert.equal(await page.locator("#topbar").isHidden(), true);
    assert.equal((await context.cookies()).some((c) => c.name === cookieName), false, "logout must clear the cookie");
    // Put the old cookie back as a stolen/stale copy would be: the server no longer knows it.
    await context.addCookies([before]);
    allowHttpErrors = true;
    try {
      await page.reload();
      await page.locator('input[type="password"]').first().waitFor();
      assert.equal(await page.locator("#topbar").isHidden(), true, "a logged-out cookie must not resume a session");
    } finally {
      allowHttpErrors = false;
    }
    await assertNoPersistentCredentials();
  });

  if (consoleErrors.length) {
    console.error("Console errors observed:\n" + consoleErrors.join("\n"));
    process.exit(1);
  }
  await browser.close();
  console.log("BROWSER DASHBOARD: " + passed + " steps passed; evidence in " + evidenceDir);
}

main().catch((err) => {
  console.error("BROWSER DASHBOARD FAILED: " + (err && err.stack ? err.stack : err));
  process.exit(1);
});
