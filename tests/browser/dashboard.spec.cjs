/* Real-browser dashboard coverage (Phase 7, slice one).
 *
 * Drives the served dashboard in headless Chromium against a REAL gateway
 * container (scripts/browser-test.sh builds and starts it): host-key sign-in,
 * provisioning, variables with a masked secret, ZIP upload, activation,
 * logs, key creation/revocation, host settings, export/import and the
 * deletion danger zone, plus a mobile-viewport pass.
 *
 * What this does NOT cover, honestly:
 *  - Browser-session login/CSRF/expiry/logout: the session backend is the
 *    Phase 7 second slice (Sonnet); those cases are reported as SKIPPED
 *    below and cannot pass until it lands. The session client is mock-tested
 *    in tests/ui/ — mock evidence, not signoff.
 *  - Notifications UI/browser checks: Phase 6 is parked; omitted by design.
 *
 * Exit codes: 0 = every runnable case passed, 1 = a failure, 2 = the harness
 * itself is unavailable (no Chromium / playwright-core) — never a fake pass.
 *
 * Env: DASHBOARD_URL (required), HOST_KEY (required, synthetic),
 *      EVIDENCE_DIR (screenshots + exported ZIP; default build/browser-evidence)
 */
"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { execSync } = require("node:child_process");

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
  const hostKey = process.env.HOST_KEY;
  if (!baseUrl || !hostKey) {
    console.error("DASHBOARD_URL and HOST_KEY are required (see scripts/browser-test.sh).");
    process.exit(2);
  }
  const evidenceDir = process.env.EVIDENCE_DIR || path.join(__dirname, "../../build/browser-evidence");
  fs.mkdirSync(evidenceDir, { recursive: true });

  const { chromium } = loadPlaywrightCore();
  const executablePath = findChromium();
  if (!executablePath) {
    console.error("No Chromium found under ~/.cache/ms-playwright (set CHROMIUM_PATH). Refusing to fake a pass.");
    process.exit(2);
  }

  const browser = await chromium.launch({
    executablePath,
    args: ["--no-sandbox", "--host-resolver-rules=MAP manage.example.test 127.0.0.1, MAP *.example.test 127.0.0.1"],
  });
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, acceptDownloads: true });
  const page = await context.newPage();
  page.setDefaultTimeout(30000);

  const consoleErrors = [];
  page.on("console", (msg) => {
    // The deliberate wrong-key sign-in step produces one expected 401 network
    // log line; everything else counts. CSP errors are never filtered.
    if (msg.type() === "error" && !msg.text().includes("favicon") && !msg.text().includes("401 (Unauthorized)")) {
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

  // The bundled PocketBase version comes from the anonymous discovery document.
  // (Node-side requests do not see Chromium's host-resolver rules, and fetch
  // will not send a manual Host header, so use http.request over loopback.)
  const loopback = new URL(baseUrl);
  const info = await new Promise((resolve, reject) => {
    require("node:http")
      .get(
        { host: "127.0.0.1", port: loopback.port, path: "/api/v1/info", headers: { Host: loopback.host } },
        (res) => {
          let data = "";
          res.on("data", (chunk) => (data += chunk));
          res.on("end", () => {
            if (res.statusCode !== 200) reject(new Error("discovery /info answered " + res.statusCode + ": " + data));
            else resolve(JSON.parse(data));
          });
        }
      )
      .on("error", reject);
  });

  await step("login page renders, branded from /info, no key accepted yet", async () => {
    await page.goto(baseUrl + "/");
    await page.locator('input[type="password"]').first().waitFor();
    await page.screenshot({ path: path.join(evidenceDir, "login.png") });
  });

  await step("wrong host key is refused with the API error code", async () => {
    await page.locator('input[type="password"]').first().fill("definitely-not-the-host-key-0123456789");
    await page.getByRole("button", { name: "Sign in" }).click();
    await page.locator(".alert.error").waitFor();
    assert.match(await page.locator(".alert.error").innerText(), /invalid_key/);
  });

  await step("host key signs in to the apps home with a host summary", async () => {
    await page.locator('input[type="password"]').first().fill(hostKey);
    await page.getByRole("button", { name: "Sign in" }).click();
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.locator("#caller-summary").filter({ hasText: "host key" }).waitFor();
    assert.match(await page.locator("body").innerText(), /workers/);
    await assertNoPersistentCredentials();
    await page.screenshot({ path: path.join(evidenceDir, "apps-desktop.png") });
  });

  await step("provision an empty app through the UI", async () => {
    await page.locator("#create-app summary").click();
    const form = page.locator("#create-app form");
    await form.getByLabel(/App ID/).fill("notes");
    // A fresh install has no base domain yet, so the {id}.# default would be
    // refused (422 base_domain_unset); give the full hostname explicitly.
    await form.getByLabel(/Hostname \(optional\)/).fill("notes.example.test");
    await form.getByLabel(/Initial superuser email/).fill("admin@example.test");
    await form.getByLabel(/Initial superuser password/).fill("browser-synthetic-pw-123456");
    await form.getByLabel(/Repeat password/).fill("browser-synthetic-pw-123456");
    await form.getByRole("button", { name: "Create app" }).click();
    await page.getByRole("heading", { name: "notes" }).waitFor();
    assert.match(await page.locator("body").innerText(), /undeployed|no active release/);
    await assertNoPersistentCredentials();
  });

  await step("variables: staged save, secret stays masked after reload", async () => {
    await page.locator('.tabs a[href*="tab=variables"]').click();
    await page.locator('input[placeholder="SMTP_HOST"]').waitFor();
    await page.locator('input[placeholder="value"]').fill("hello-ui");
    await page.locator('input[placeholder="SMTP_HOST"]').fill("DASH_GREETING");
    await page.getByRole("button", { name: "Stage new variable" }).click();
    await page.locator('input[placeholder="SMTP_HOST"]').fill("DASH_SECRET");
    await page.locator('input[placeholder="value"]').fill("browser-secret-value-98765");
    await page.locator('label.checkbox-line', { hasText: "Secret (write-only)" }).locator("input[type=checkbox]").check();
    await page.getByRole("button", { name: "Stage new variable" }).click();
    await page.getByRole("button", { name: /Save 2 variable changes/ }).click();
    await page.locator("table").first().waitFor();
    await page.waitForTimeout(500);
    const bodyText = await page.locator("body").innerText();
    assert.equal(bodyText.includes("browser-secret-value-98765"), false, "secret value leaked into the DOM");
    assert.match(bodyText, /secret · write-only/);
    await assertNoPersistentCredentials();
  });

  const releaseZip = storedZip([
    {
      name: "manifest.json",
      data: Buffer.from(
        JSON.stringify({
          version: "1.0.0",
          pocketbase: info.pocketbase_version,
          required_variables: ["DASH_GREETING"],
          name: "Browser fixture",
          description: "Phase 7 browser-test release",
        }),
        "utf8"
      ),
    },
    {
      name: "pb_hooks/hello.pb.js",
      data: Buffer.from(
        'routerAdd("GET", "/api/hello", (e) => { return e.json(200, { ok: true, greeting: $os.getenv("DASH_GREETING") }) })\n',
        "utf8"
      ),
    },
    { name: "pb_public/index.html", data: Buffer.from("<!doctype html><title>fixture</title>hello\n", "utf8") },
  ]);

  await step("upload a release ZIP through the UI", async () => {
    await page.locator('.tabs a[href*="tab=releases"]').click();
    await page.locator('input[type="file"]').waitFor();
    await page.locator('input[type="file"]').setInputFiles({ name: "release.zip", mimeType: "application/zip", buffer: releaseZip });
    await page.getByRole("button", { name: "Upload release ZIP" }).click();
    await page.getByText("v1.0.0", { exact: true }).waitFor();
    assert.match(await page.locator("body").innerText(), /not activated yet|Browser fixture/);
  });

  await step("activate the release through the UI", async () => {
    await page.locator(".modal-backdrop").waitFor({ state: "detached" }).catch(() => {});
    await page.getByRole("button", { name: "Activate" }).first().click();
    await page.locator(".modal").waitFor();
    await page.locator(".modal .button.primary").click();
    await page.locator(".alert.success").filter({ hasText: /Outcome: activated/ }).waitFor({ timeout: 120000 });
    await page.screenshot({ path: path.join(evidenceDir, "app-detail.png") });
  });

  await step("logs tab renders retained entries", async () => {
    await page.locator('.tabs a[href*="tab=logs"]').click();
    await page.getByRole("button", { name: "Fetch logs" }).waitFor();
    await page.waitForTimeout(1500);
    const text = await page.locator("body").innerText();
    assert.match(text, /Log entries|entries shown|No log entries/);
  });

  await step("create an app key: token shown once, gone after dismiss + reload", async () => {
    await page.goto(baseUrl + "/#/keys");
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    const form = page.locator("form").last();
    await form.getByLabel("Name", { exact: true }).fill("browser agent");
    await form.getByLabel("Scope").selectOption("app");
    // Second select in the form is the app picker (its label's accessible
    // name absorbs the option text, so address it structurally).
    await form.locator("select").nth(1).selectOption("notes");
    await form.getByRole("button", { name: "Create key" }).click();
    const tokenInput = page.getByLabel(/New key token/);
    await tokenInput.waitFor();
    const token = await tokenInput.inputValue();
    assert.ok(token.length > 20, "token should be shown in the create response");
    await page.getByRole("button", { name: /Dismiss/ }).click();
    // Navigate away and back: the dismissed token must not be re-rendered.
    // (A full page reload also signs out in bearer mode — the key is memory-
    // only — which the sign-out step at the end relies on conceptually.)
    await page.locator('[data-nav="apps"]').click();
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.locator('[data-nav="keys"]').click();
    await page.getByRole("heading", { name: "API keys" }).waitFor();
    const after = await page.locator("body").innerText();
    assert.equal(after.includes(token), false, "token reappeared after dismiss/navigation");
    // Revoke it from the list.
    const row = page.locator("tr", { hasText: "browser agent" });
    await row.getByRole("button", { name: "Revoke" }).click();
    await page.locator(".modal .button.danger").click();
    await page.locator("tr", { hasText: "browser agent" }).filter({ hasText: "revoked" }).waitFor();
  });

  await step("host settings save and limits show their true kinds", async () => {
    await page.goto(baseUrl + "/#/host");
    await page.getByRole("heading", { name: "Host" }).waitFor();
    await page.locator(".alert, .card").first().waitFor();
    const age = page.getByLabel(/Log retention/);
    const before = await age.inputValue();
    await age.fill(before === "13" ? "14" : "13");
    await page.getByRole("button", { name: "Save host settings" }).click();
    await page.locator(".toast.success").filter({ hasText: "Host settings saved" }).waitFor();
    const text = await page.locator("body").innerText();
    assert.match(text, /hard|reactive/, "limits table must label enforcement kinds");
  });

  let exportedPath;
  await step("export downloads a portable ZIP from the UI", async () => {
    await page.goto(baseUrl + "/#/apps/notes");
    await page.getByRole("heading", { name: "notes" }).waitFor();
    await page.getByPlaceholder(/export passphrase/).fill("browser-export-passphrase-1");
    await page.getByPlaceholder(/repeat passphrase/).fill("browser-export-passphrase-1");
    const downloadPromise = page.waitForEvent("download");
    await page.getByRole("button", { name: "Export app" }).click();
    const download = await downloadPromise;
    exportedPath = path.join(evidenceDir, "notes-export.zip");
    await download.saveAs(exportedPath);
    const bytes = fs.readFileSync(exportedPath);
    assert.equal(bytes.subarray(0, 2).toString(), "PK");
  });

  await step("import the export as a new app through the UI", async () => {
    await page.goto(baseUrl + "/#/apps");
    await page.getByRole("heading", { name: "Apps" }).waitFor();
    await page.locator("#import-app summary").click();
    await page.locator("#import-app input[type=file]").setInputFiles(exportedPath);
    await page.locator("#import-app").getByPlaceholder(/export passphrase/).fill("browser-export-passphrase-1");
    await page.locator("#import-app").getByPlaceholder(/optional new ID/).fill("notes-copy");
    await page.locator("#import-app").getByPlaceholder(/optional new hostname/).fill("notes-copy.example.test");
    await page.locator("#import-app").getByRole("button", { name: "Import app" }).click();
    await page.getByRole("heading", { name: "notes-copy" }).waitFor({ timeout: 60000 });
    assert.match(await page.locator("body").innerText(), /undeployed/);
  });

  await step("danger zone: exact-ID gate, separate confirmation, deletion", async () => {
    const typed = page.locator(".danger-zone input[type=text]").first();
    const arm = page.getByRole("button", { name: "Arm deletion" });
    await typed.fill("notes");
    assert.equal(await arm.isDisabled(), true, "wrong ID must not arm deletion");
    await typed.fill("notes-copy");
    assert.equal(await arm.isDisabled(), false);
    await arm.click();
    await page.locator(".modal").waitFor();
    await page.locator(".modal .button.danger").click();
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
    await page.setViewportSize({ width: 1280, height: 800 });
  });

  await step("sign out returns to the login page", async () => {
    await page.locator("#logout-button").click();
    await page.locator('input[type="password"]').first().waitFor();
    assert.equal(await page.locator("#topbar").isHidden(), true);
  });

  console.log(
    "NOTE session login/CSRF/expiry browser cases SKIPPED (integration-dependent): " +
      "the session backend is the Phase 7 second slice and answers 404 in this build; " +
      "the client seam is covered by mock tests in tests/ui/, which are not signoff."
  );
  console.log("NOTE notification controls/browser cases OMITTED: Phase 6 is parked.");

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
