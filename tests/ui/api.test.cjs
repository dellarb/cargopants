/* Unit tests for the dashboard API client transports (src/dashboard/api.js).
 *
 * These are MOCK-fetch tests: they prove the bearer/session client logic
 * against the D10 contract shapes, with no server and no browser. They are
 * not browser evidence and not signoff for the session backend — the session
 * endpoints are the second slice's work. Real-browser coverage is the
 * Playwright spec in tests/browser/, run separately against a real gateway.
 *
 * Run: scripts/test-ui.sh   (or: node --test tests/ui/)
 */
"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");

const api = require("../../src/dashboard/api.js");

function jsonResponse(status, body) {
  const text = JSON.stringify(body);
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => text,
    json: async () => body,
    headers: { get: () => null },
  };
}

function errorResponse(status, code, message = "boom") {
  return jsonResponse(status, { error: { code, message } });
}

function hostInfo(callerExtra) {
  const info = {
    product: "Example",
    api_version: "1",
    platform_version: "0",
    pocketbase_version: "0.43.1",
    links: { openapi: "/openapi.json", skill: "/SKILL.md" },
    caller: { key_id: "k_aaaaaaaaaaaaaaaa", scope: { type: "host" }, expires_at: null, via: "bearer" },
  };
  Object.assign(info.caller, callerExtra || {});
  return info;
}

function appInfo() {
  const info = hostInfo();
  info.caller = {
    key_id: "k_bbbbbbbbbbbbbbbb",
    scope: { type: "app", app: "notes" },
    expires_at: null,
    via: "bearer",
  };
  return info;
}

/** A fetch stub recording every call; `handler(path, init)` returns a response. */
function stubFetch(handler) {
  const calls = [];
  const fetchImpl = async (path, init) => {
    calls.push({ path, init: init || {} });
    return handler(path, init || {});
  };
  fetchImpl.calls = calls;
  return fetchImpl;
}

test("bearer login validates a host key via /info and sends it as a header", async () => {
  const fetchImpl = stubFetch(async (path) => {
    if (path === "/api/v1/info") return jsonResponse(200, hostInfo());
    return jsonResponse(200, { apps: [] });
  });
  const transport = new api.BearerTransport(fetchImpl);
  const info = await transport.login("host-token");
  assert.equal(api.isHostCaller(info), true);
  assert.equal(transport.isAuthenticated(), true);
  await transport.request("/api/v1/apps");
  const authed = fetchImpl.calls.at(-1);
  assert.equal(authed.init.headers.Authorization, "Bearer host-token");
  assert.equal(authed.path.includes("host-token"), false, "key must never be in a URL");
});

test("bearer login rejects a bad key and stays signed out", async () => {
  const fetchImpl = stubFetch(async () => errorResponse(401, "invalid_key", "the key is not valid"));
  const transport = new api.BearerTransport(fetchImpl);
  await assert.rejects(transport.login("wrong"), (err) => {
    assert.equal(err.code, "invalid_key");
    assert.equal(err.status, 401);
    return true;
  });
  assert.equal(transport.isAuthenticated(), false);
});

test("bearer login refuses an app-scoped key for the host dashboard", async () => {
  const fetchImpl = stubFetch(async () => jsonResponse(200, appInfo()));
  const transport = new api.BearerTransport(fetchImpl);
  await assert.rejects(transport.login("app-token"), (err) => {
    assert.equal(err.code, "forbidden_scope");
    return true;
  });
  assert.equal(transport.isAuthenticated(), false);
});

test("bearer login refuses an app-set key too (D60)", async () => {
  const info = hostInfo();
  info.caller = {
    key_id: "k_cccccccccccccccc",
    scope: { type: "apps", apps: [{ app: "notes", permissions: { deploy: true } }] },
    expires_at: null,
    via: "bearer",
  };
  const transport = new api.BearerTransport(stubFetch(async () => jsonResponse(200, info)));
  assert.equal(api.isAppCaller(info), true);
  assert.equal(api.isHostCaller(info), false);
  await assert.rejects(transport.login("app-set-token"), (err) => {
    assert.equal(err.code, "forbidden_scope");
    return true;
  });
  assert.equal(transport.isAuthenticated(), false);
});

test("a mid-session 401 clears credentials and notifies the shell once", async () => {
  let hits = 0;
  const fetchImpl = stubFetch(async (path) => {
    if (path === "/api/v1/info") return jsonResponse(200, hostInfo());
    return errorResponse(401, "key_revoked", "the key has been revoked");
  });
  const transport = new api.BearerTransport(fetchImpl);
  transport.onUnauthorized = () => {
    hits++;
  };
  await transport.login("host-token");
  await assert.rejects(transport.request("/api/v1/apps"), (err) => err.code === "key_revoked");
  assert.equal(hits, 1);
  assert.equal(transport.isAuthenticated(), false);
});

test("session login against a build without the endpoints fails honestly", async () => {
  const fetchImpl = stubFetch(async () => errorResponse(404, "not_found", "no such endpoint"));
  const transport = new api.SessionTransport(fetchImpl);
  await assert.rejects(transport.login("host-token"), (err) => {
    assert.equal(err.code, "sessions_unavailable");
    assert.match(err.message, /does not serve browser sessions/);
    return true;
  });
  assert.equal(transport.isAuthenticated(), false);
  const posted = fetchImpl.calls[0];
  assert.equal(posted.path, "/api/v1/sessions");
  assert.deepEqual(JSON.parse(posted.init.body), { key: "host-token" });
});

test("session transport sends CSRF on writes only and logs out via DELETE", async () => {
  const fetchImpl = stubFetch(async (path, init) => {
    if (path === "/api/v1/sessions" && init.method === "POST") {
      return jsonResponse(201, { csrf_token: "csrf-1", expires_at: "2999-01-01T00:00:00Z", idle_timeout_seconds: 86400 });
    }
    if (path === "/api/v1/info") return jsonResponse(200, hostInfo());
    return jsonResponse(200, {});
  });
  const transport = new api.SessionTransport(fetchImpl);
  await transport.login("host-token");
  assert.equal(transport.isAuthenticated(), true);

  await transport.request("/api/v1/apps");
  assert.equal(fetchImpl.calls.at(-1).init.headers["X-CSRF-Token"], undefined, "GET needs no CSRF");

  await transport.request("/api/v1/apps", { method: "POST", body: { id: "notes" } });
  const write = fetchImpl.calls.at(-1);
  assert.equal(write.init.headers["X-CSRF-Token"], "csrf-1");
  assert.equal(write.init.credentials, "same-origin");

  await transport.logout();
  const out = fetchImpl.calls.at(-1);
  assert.equal(out.path, "/api/v1/sessions/current");
  assert.equal(out.init.method, "DELETE");
  assert.equal(out.init.headers["X-CSRF-Token"], "csrf-1");
  assert.equal(transport.isAuthenticated(), false);
});

test("logout clears local state but reports unconfirmed session deletion", async () => {
  const transport = new api.SessionTransport(async () => { throw new Error("offline"); });
  transport.csrfToken = "csrf";
  await assert.rejects(transport.logout(), { code: "network_error" });
  assert.equal(transport.isAuthenticated(), false);
  await assert.rejects(transport.logout(), { code: "missing_csrf" });
});

test("session restore after a reload recovers the CSRF token from discovery", async () => {
  const withSession = () =>
    hostInfo({ via: "session", csrf_token: "csrf-restored", session_expires_at: "2999-01-01T00:00:00Z" });
  const fetchImpl = stubFetch(async (path) => {
    if (path === "/api/v1/info") return jsonResponse(200, withSession());
    return jsonResponse(200, {});
  });
  const transport = new api.SessionTransport(fetchImpl);
  assert.ok(await transport.restore());
  assert.equal(transport.isAuthenticated(), true);
  await transport.request("/api/v1/host/settings", { method: "PATCH", body: { max_active_workers: 3 } });
  assert.equal(fetchImpl.calls.at(-1).init.headers["X-CSRF-Token"], "csrf-restored");

  // No cookie (anonymous discovery) or a bearer caller: nothing to resume.
  for (const doc of [{ product: "x" }, hostInfo()]) {
    const t = new api.SessionTransport(stubFetch(async () => jsonResponse(200, doc)));
    assert.equal(await t.restore(), null);
    assert.equal(t.isAuthenticated(), false);
  }
});

test("a rejected session clears credentials and notifies the shell after local expiry", async () => {
  let hits = 0;
  const fetchImpl = stubFetch(async (path, init) => {
    if (path === "/api/v1/sessions" && init.method === "POST") {
      return jsonResponse(201, { csrf_token: "c", expires_at: "2999-01-01T00:00:00Z" });
    }
    if (path === "/api/v1/info") return jsonResponse(200, hostInfo());
    return errorResponse(401, "session_expired", "the dashboard session has ended; sign in again");
  });
  const transport = new api.SessionTransport(fetchImpl);
  transport.onUnauthorized = () => {
    hits++;
  };
  await transport.login("host-token");
  transport.expiresAt = "2000-01-01T00:00:00Z";
  await assert.rejects(transport.request("/api/v1/apps", {
    headers: { "X-Session-Activity": "passive" },
    signal: new AbortController().signal,
    cache: "no-store",
  }), (err) => err.code === "session_expired");
  assert.equal(fetchImpl.calls.at(-1).init.headers["X-Session-Activity"], "passive");
  assert.equal(fetchImpl.calls.at(-1).init.cache, "no-store");
  assert.ok(fetchImpl.calls.at(-1).init.signal instanceof AbortSignal);
  assert.equal(hits, 1);
  assert.equal(transport.isAuthenticated(), false);
});

test("a session 401 sends the shell to login even when no CSRF token is held", async () => {
  // A page whose CSRF token was lost but whose cookie still rides along: isAuthenticated()
  // is false, yet the API answers and the session can time out. The shell must still be told.
  let hits = 0;
  const fetchImpl = stubFetch(async (path) => {
    if (path === "/api/v1/keys") return errorResponse(401, "session_expired", "the dashboard session has ended; sign in again");
    return errorResponse(401, "session_expired", "the dashboard session has ended; sign in again");
  });
  const transport = new api.SessionTransport(fetchImpl);
  transport.onUnauthorized = () => {
    hits++;
  };
  assert.equal(transport.isAuthenticated(), false);
  assert.equal(api.hasIdentity(transport), false);
  await assert.rejects(transport.request("/api/v1/keys"), (err) => err.code === "session_expired");
  assert.equal(hits, 1);
  // The bearer transport, with no key held, still reports nothing.
  const bearer = new api.BearerTransport(fetchImpl);
  bearer.onUnauthorized = () => {
    hits++;
  };
  await assert.rejects(bearer.request("/api/v1/keys"), (err) => err.code === "session_expired");
  assert.equal(hits, 1);
});

test("error bodies keep the stable code, details and state", async () => {
  const fetchImpl = stubFetch(async (path) => {
    if (path === "/api/v1/info") return jsonResponse(200, hostInfo());
    return jsonResponse(422, {
      error: {
        code: "activation_failed",
        message: "nope",
        details: { outcome: "failed", data_may_have_changed: true },
        state: { lifecycle: "deployed" },
      },
    });
  });
  const transport = new api.BearerTransport(fetchImpl);
  await transport.login("host-token");
  await assert.rejects(transport.request("/api/v1/apps/x/active", { method: "PUT", body: { version: "1" } }), (err) => {
    assert.equal(err.code, "activation_failed");
    assert.equal(err.details.outcome, "failed");
    assert.equal(err.state.lifecycle, "deployed");
    return true;
  });
});

test("pure helpers: bytes, dates, routes and caller checks", () => {
  assert.equal(api.formatBytes(512), "512 B");
  assert.equal(api.formatBytes(1536), "1.5 KiB");
  assert.equal(api.formatBytes(null), "—");
  assert.equal(api.utf8ByteLength("abc"), 3);
  assert.equal(api.utf8ByteLength("éé"), 4, "UTF-8 bytes, not characters");
  assert.deepEqual(api.parseRoute("#/apps"), { view: "apps", query: {} });
  assert.deepEqual(api.parseRoute("#/apps/notes?tab=logs"), { view: "app", id: "notes", tab: "logs", query: { tab: "logs" } });
  assert.equal(api.parseRoute("#/host").view, "host");
  assert.equal(api.parseRoute("#/keys").view, "keys");
  assert.equal(api.parseRoute("#/logs").view, "logs");
  assert.equal(api.parseRoute("").view, "apps");
  assert.equal(api.isHostCaller(hostInfo()), true);
  assert.equal(api.isHostCaller(appInfo()), false);
  assert.equal(api.isAppCaller(appInfo()), true);
  assert.match(api.formatDateTime("2999-01-01T00:00:00Z"), /2999/);
  // No zone suffix: every reading on a page shares the browser's zone, so the
  // repeated "GMT+N"/"UTC" tag is noise in a column of dates.
  assert.doesNotMatch(api.formatDateTime("2999-01-01T00:00:00Z"), /GMT|UTC|[A-Z]{2,5}[-+]\d/);
  assert.equal(api.formatDateTime(null), "—");
});

test("log rows become one copyable line each, platform and PocketBase shapes", () => {
  const platform = { time: "2026-12-15T21:14:56.000Z", level: "error", source: "lifecycle", message: "app.crashed", fields: { pid: 7 } };
  assert.equal(api.logLine(platform, true),
    '2026-12-15T21:14:56.000Z error lifecycle app.crashed {"pid":7}');
  // PocketBase's shape has `data`, no `source`, and may have an unknown level.
  const native = { time: "2026-12-15T21:14:56.000Z", level: null, message: "GET /api/", data: { status: 200 } };
  assert.equal(api.logLine(native, false),
    '2026-12-15T21:14:56.000Z - GET /api/ {"status":200}');
  // No fields object at all: no trailing brace of nothing, no crash.
  assert.equal(api.logLine({ time: "t", level: "info", message: "m", fields: {} }, true), "t info m");
  assert.equal(api.logsToText([platform, native], true).split("\n").length, 2);
  assert.equal(api.logsToText([], true), "");
});

test("formatDate is the date alone; formatAgo reads the age in two units at most", () => {
  assert.match(api.formatDate("2999-01-01T12:00:00Z"), /2999/);
  assert.doesNotMatch(api.formatDate("2999-01-01T12:00:00Z"), /:\d\d/, "no clock time in the date cell");
  assert.equal(api.formatDate(null), "—");

  const t = Date.parse("2026-12-14T12:00:00Z");
  const ago = (ms) => api.formatAgo(new Date(t - ms).toISOString(), t);
  const min = 60 * 1000, hour = 60 * min, day = 24 * hour;
  assert.equal(ago(20 * 1000), "just now");
  assert.equal(ago(-5 * 1000), "just now", "clock skew into the future is not an error");
  assert.equal(ago(12 * min), "12 min ago");
  assert.equal(ago(hour), "1 h ago");
  assert.equal(ago(3 * hour + 5 * min), "3 h 5 min ago");
  assert.equal(ago(day), "1 day ago");
  assert.equal(ago(2 * day + 4 * hour), "2 days 4 h ago");
  assert.equal(ago(2 * day + 4 * hour + 30 * min), "2 days 4 h ago", "minutes drop once days show");
  assert.equal(ago(45 * day), "45 days ago");
  assert.equal(api.formatAgo(null, t), "—");
});

test("app-set wizard duties: both default off, a blank maximum is Unlimited and a number caps (D64)", () => {
  assert.deepEqual(api.appSetDuties({}), { ok: true, management: null });
  assert.deepEqual(api.appSetDuties({ deleteApps: true }), { ok: true, management: { delete_apps: true } });
  assert.deepEqual(api.appSetDuties({ createApps: true, max: "5" }), { ok: true, management: { create_apps: true, max_apps: 5 } });
  // Blank (the grey "Unlimited" placeholder) needs no separate choice.
  for (const max of ["", "  ", undefined]) {
    assert.deepEqual(api.appSetDuties({ createApps: true, max }), {
      ok: true,
      management: { create_apps: true, unlimited: true },
    }, `max=${max}`);
  }
  assert.deepEqual(api.appSetDuties({ createApps: true, deleteApps: true }), {
    ok: true,
    management: { create_apps: true, unlimited: true, delete_apps: true },
  });
  // A non-blank bad maximum is refused with a message.
  for (const max of ["0", "-3", "2.5", "abc", "1000001"]) {
    const r = api.appSetDuties({ createApps: true, max });
    assert.equal(r.ok, false, `max=${max}`);
    assert.match(r.error, /maximum/i);
  }
  // A stale maximum is ignored while Create is off.
  assert.deepEqual(api.appSetDuties({ createApps: false, max: "9" }), { ok: true, management: null });
});

test("copy agent instructions: management URL, scope and the key, two lines", () => {
  const single = api.agentInstructions("https://manage.example.test", {
    type: "apps", apps: [{ app: "notes", permissions: { upload_releases: true, deploy: true } }],
  });
  assert.match(single, /Fetch https:\/\/manage\.example\.test\/SKILL\.md with curl,/, "the guide URL is exact");
  assert.match(single, /GET https:\/\/manage\.example\.test\/api\/v1\/info/, "/info first");
  assert.match(single, /Use the API key given with this message\. This key's scope: notes\./);
  assert.match(single, /Change or fix an existing app/);
  assert.match(single, /^Work on my PocketBase app/);
  assert.equal(single.split("\n").length, 2, "the prompt stays short");
  assert.equal(/Create an app, then deploy/.test(single), false, "no create path for a key that cannot create apps");
  assert.equal(/build the one I ask for/.test(single), false, "no build sentence for a key that cannot create apps");
  // With the token in hand it is quoted into the prompt, inline with the scope.
  const withKey = api.agentInstructions("https://manage.example.test", { type: "apps", apps: [{ app: "notes" }] }, "cph_abc123");
  assert.match(withKey, /Use the API key "cph_abc123"\. This key's scope: notes\. Follow "Change or fix an existing app" in the guide\.$/);
  // A creating key gets the create-then-deploy path, from /info and the Create apps duty.
  const creating = api.agentInstructions("https://manage.example.test/", {
    type: "apps", apps: [{ app: "notes" }], app_management: { create_apps: true, unlimited: true },
  });
  assert.match(creating, /Fetch https:\/\/manage\.example\.test\/SKILL\.md with curl,/, "a trailing slash is dropped");
  assert.match(creating, /If there's no app in this folder, build the one I ask for\./);
  assert.match(creating, /This key's scope: existing apps notes, plus apps it creates\./);
  assert.match(creating, /Create an app, then deploy/);
  assert.equal(/Change or fix an existing app/.test(creating), false, "a creating key is told the create path");
  const creatingEmpty = api.agentInstructions("https://m.test", { type: "apps", apps: [], app_management: { create_apps: true } });
  assert.match(creatingEmpty, /This key's scope: any app it creates\./);
  // Several apps are named; a one-app key names its app; a host key names everything.
  const multiple = api.agentInstructions("http://127.0.0.1:8080", { type: "apps", apps: [{ app: "notes" }, { app: "blog" }] });
  assert.match(multiple, /This key's scope: notes, blog\./);
  assert.match(api.agentInstructions("https://m.test", { type: "app", app: "notes" }), /This key's scope: notes\./);
  assert.match(api.agentInstructions("https://m.test", { type: "host" }), /This key's scope: every app \(host key\)\./);
  assert.ok(api.agentInstructions("", { type: "app", app: "notes" }).includes("Fetch <management URL>/SKILL.md with curl"));
  assert.equal(api.agentInstructions.length, 3, "(origin, scope, key)");
});

test("app-set wizard scope: zero apps only for a creating key; the cap counts the initial apps; no 32 ceiling", () => {
  const entry = (n) => ({ app: `app${n}`, permissions: { deploy: true } });
  assert.equal(api.appSetScope({}, []).ok, false);
  assert.equal(api.appSetScope({ deleteApps: true }, []).ok, false, "delete with no scope is nothing");
  assert.deepEqual(api.appSetScope({ createApps: true, max: "3" }, []), {
    ok: true,
    scope: { type: "apps", apps: [], app_management: { create_apps: true, max_apps: 3 } },
  });
  const over = api.appSetScope({ createApps: true, max: "2" }, [entry(1), entry(2), entry(3)]);
  assert.equal(over.ok, false);
  assert.match(over.error, /maximum is 2/);
  // A plain set carries no management block, and 40 apps is fine.
  const many = Array.from({ length: 40 }, (_, i) => entry(i));
  const plain = api.appSetScope({}, many);
  assert.equal(plain.ok, true);
  assert.equal(plain.scope.apps.length, 40);
  assert.equal("app_management" in plain.scope, false);
  assert.equal(api.appSetScope({ createApps: true }, many).scope.app_management.unlimited, true);
  // Validation failures are reported before anything could be issued.
  assert.equal(api.appSetScope({ createApps: true, max: "abc" }, many).ok, false);
});

/* D71: creating a human PocketBase superuser is a host action. The dashboard hides the
 * action for every other caller, and the server refuses them on the same route, so the
 * two can never disagree about who is offered it. */
/* The Open PocketBase Admin shortcut is a plain link, not an auth boundary: it is
 * offered only to a host caller and only when the effective PLATFORM_ADMIN_UI
 * policy permits it. An allow-list still offers it (restricted); off and an
 * unreadable policy never do. */
test("PocketBase Admin link: every host caller (D76), no other caller", () => {
  const vars = (value) => [{ name: "PLATFORM_ADMIN_UI", value }];
  assert.equal(api.adminUiPolicyKind(vars("on")), "on");
  assert.equal(api.adminUiPolicyKind(vars("  on  ")), "on");
  assert.equal(api.adminUiPolicyKind(vars("off")), "off");
  assert.equal(api.adminUiPolicyKind(vars("")), "off");
  assert.equal(api.adminUiPolicyKind(vars(null)), "off");
  assert.equal(api.adminUiPolicyKind([]), "off", "absent is the off default");
  assert.equal(api.adminUiPolicyKind(undefined), "off");
  assert.equal(api.adminUiPolicyKind(vars("203.0.113.0/24")), "allow-list");

  const host = hostInfo();
  const appSet = { caller: { key_id: "k_cccccccccccccccc", scope: { type: "apps", apps: [{ app: "notes" }] }, via: "session" } };
  // D76: a host always gets it, whatever the app's policy (or whether it could be read).
  for (const policy of ["on", "allow-list", "off", null, undefined]) {
    assert.deepEqual(api.pocketBaseAdminLink(host, policy), { visible: true, reason: null }, String(policy));
  }
  for (const info of [appInfo(), appSet, null, {}, { caller: {} }]) {
    for (const policy of ["on", "off"]) {
      assert.equal(api.pocketBaseAdminLink(info, policy).visible, false, "non-host callers never get the shortcut");
      assert.equal(api.pocketBaseAdminLink(info, policy).reason, "not-host");
    }
  }
});

/* One lifecycle rule behind the apps-table toggle and the detail top bar's
 * Start/Stop pair: a transition in flight, an undeployed or disabled-mode app
 * disables everything with the reason the row tooltip has always carried. */
test("lifecycle actions: toggle follows runtime; base rule disables with its reason", () => {
  const deployed = { lifecycle: "deployed", mode: "on-demand", health: "ok", active_version: "1" };
  const stopped = api.lifecycleActions({ ...deployed, runtime: "stopped" });
  assert.deepEqual(stopped.toggle, { action: "start", label: "Start", disabled: false, reason: null });
  assert.equal(stopped.start.disabled, false);
  assert.equal(stopped.stop.disabled, true);
  assert.match(stopped.stop.reason, /not running/);

  const running = api.lifecycleActions({ ...deployed, runtime: "running" });
  assert.deepEqual(running.toggle, { action: "stop", label: "Stop", disabled: false, reason: null });
  assert.equal(running.start.disabled, true);
  assert.match(running.start.reason, /already running/);
  assert.equal(running.stop.disabled, false);

  for (const runtime of ["starting", "stopping"]) {
    const busy = api.lifecycleActions({ ...deployed, runtime });
    assert.equal(busy.toggle.disabled, true, runtime);
    assert.equal(busy.toggle.reason, "App operation in progress.");
    assert.equal(busy.start.disabled, true, runtime);
    assert.equal(busy.stop.disabled, true, runtime);
  }

  const undeployed = api.lifecycleActions({ lifecycle: "undeployed", mode: "on-demand", runtime: "stopped", active_version: null });
  assert.equal(undeployed.toggle.disabled, true);
  assert.equal(undeployed.toggle.reason, "Activate a release to start this app.");
  assert.equal(undeployed.start.disabled, true);
  assert.equal(undeployed.stop.disabled, true);

  const disabledMode = api.lifecycleActions({ ...deployed, mode: "disabled", runtime: "stopped" });
  assert.deepEqual(disabledMode.toggle, { action: "enable", label: "Enable", disabled: false, reason: null });
  assert.equal(disabledMode.start.disabled, true);
  assert.match(disabledMode.start.reason, /enable it first/);
  assert.equal(disabledMode.enable.disabled, false);
  assert.equal(disabledMode.disable.disabled, true);
  assert.equal(stopped.enable.disabled, true);
  assert.equal(stopped.disable.disabled, false);
  assert.equal(stopped.disable.action, "disable");

  const noRelease = api.lifecycleActions({ ...deployed, runtime: "stopped", active_version: null });
  assert.equal(noRelease.toggle.disabled, true);
  // A missing state still yields a disabled toggle, never an enabled action.
  assert.equal(api.lifecycleActions(null).toggle.disabled, true);
  assert.equal(api.lifecycleActions(undefined).start.disabled, true);
});

test("only a host caller is offered human login creation (D71)", () => {
  assert.equal(api.isHostCaller(hostInfo()), true);
  assert.equal(api.isHostCaller(appInfo()), false);
  // An app-set key reaches several apps but is still not a host.
  const set = { caller: { key_id: "k_aaaaaaaaaaaaaaaa", scope: { type: "apps", apps: [{ app: "notes" }] }, via: "session" } };
  assert.equal(api.isHostCaller(set), false);
  // No session, no info, or a caller without a scope: never offered.
  assert.equal(api.isHostCaller(null), false);
  assert.equal(api.isHostCaller({}), false);
  assert.equal(api.isHostCaller({ caller: {} }), false);
  assert.equal(api.isHostCaller({ caller: { scope: {} } }), false);
});

test("the backup calendar writes and reads cron expressions (D83)", () => {
  const cal = (o) => Object.assign({ mode: "daily", minute: 0, hour: 3, days: [0, 1, 2, 3, 4, 5, 6], dom: 1 }, o);
  assert.equal(api.cronFromCalendar(cal({})), "0 3 * * *");
  assert.equal(api.cronFromCalendar(cal({ days: [5, 1, 3], minute: 30, hour: 22 })), "30 22 * * 1,3,5");
  assert.equal(api.cronFromCalendar(cal({ mode: "hourly", minute: 15 })), "15 * * * *");
  assert.equal(api.cronFromCalendar(cal({ mode: "monthly", dom: 14 })), "0 3 14 * *");
  assert.equal(api.cronFromCalendar({ mode: "custom", cron: "  */5   * * * * " }), "*/5 * * * *");
  // Everything the calendar writes opens again as the same calendar.
  for (const c of [cal({}), cal({ days: [1, 2, 3, 4, 5], hour: 2 }), cal({ mode: "hourly", minute: 7 }), cal({ mode: "monthly", dom: 28, minute: 5 })]) {
    const back = api.calendarFromCron(api.cronFromCalendar(c));
    assert.equal(api.cronFromCalendar(back), api.cronFromCalendar(c));
    assert.equal(back.mode, c.mode);
  }
  // What it cannot show is Custom, never a misread.
  for (const odd of ["*/15 * * * *", "0 3 1 * 1", "0 3 * 6 *", "61 3 * * *", "0 24 * * *", "0 3 * * 7", "nonsense"]) {
    assert.equal(api.calendarFromCron(odd).mode, "custom", odd);
  }
  assert.equal(api.calendarFromCron("@daily").mode, "daily");
});

test("backup schedules are described in plain words (D83)", () => {
  assert.equal(api.describeCron("0 3 * * *"), "Every day at 03:00");
  assert.equal(api.describeCron("0 2 * * 1,2,3,4,5"), "Weekdays at 02:00");
  assert.equal(api.describeCron("30 4 * * 0,6"), "Weekends at 04:30");
  assert.equal(api.describeCron("0 3 * * 0"), "Every Sun at 03:00");
  assert.equal(api.describeCron("0 3 * * 1,3,5"), "Every Mon, Wed, Fri at 03:00");
  assert.equal(api.describeCron("0 * * * *"), "Every hour, on the hour");
  assert.equal(api.describeCron("15 * * * *"), "Every hour at 15 minutes past");
  assert.equal(api.describeCron("0 3 1 * *"), "Day 1 of every month at 03:00");
  assert.equal(api.describeCron("*/10 * * * *"), "Every 10 minutes");
  assert.equal(api.describeCron("0 3 * 6 *"), "Custom schedule: 0 3 * 6 *");
  assert.equal(api.selectionSummary("all", []), "All apps");
  assert.equal(api.selectionSummary("include", ["a", "b"]), "a, b");
  assert.equal(api.selectionSummary("exclude", ["a"]), "All except a");
  assert.equal(api.parseRoute("#/backups").view, "backups");
});

test("schedule times show the host's wall clock, not the browser's (D83)", () => {
  assert.equal(api.formatHostTime("2026-12-15T02:00:00Z", 0), "15 Dec 2026, 02:00");
  assert.equal(api.formatHostTime("2026-06-30T22:30:00Z", 7200), "1 Jul 2026, 00:30");
  assert.equal(api.formatHostTime("2026-01-01T00:05:00Z", -18000), "31 Dec 2025, 19:05");
  assert.equal(api.formatHostTime(null, 0), "");
});

test("D84: only newer catalogue versions are offered, and only releases built for one", () => {
  const all = ["0.42.3", "0.43.1"];
  assert.deepEqual(api.newerRuntimes(all, "0.42.3"), ["0.43.1"]);
  assert.deepEqual(api.newerRuntimes(all, "0.43.1"), []);
  assert.deepEqual(api.newerRuntimes(all, "0.40.6"), [], "an unknown pin offers nothing");
  assert.deepEqual(api.newerRuntimes(undefined, "0.42.3"), []);
  const releases = [
    { version: "1", uploaded_at: "2026-01-01T00:00:00Z", manifest: { pocketbase: "0.42.3" } },
    { version: "2", uploaded_at: "2026-01-02T00:00:00Z", manifest: { pocketbase: "0.43.1" } },
    { version: "3", uploaded_at: "2026-01-03T00:00:00Z", manifest: { pocketbase: "0.43.1" } },
  ];
  assert.deepEqual(api.releasesFor(releases, "0.43.1").map((r) => r.version), ["3", "2"]);
  assert.deepEqual(api.releasesFor(releases, "9.9.9"), []);
});

/* sortRows works on drawn rows: each cell is exposed as a DOM-ish {children} list
 * and may carry a `data-sort` value (the raw timestamp or byte count behind the
 * text). These fakes are the only DOM the helper touches. */
function cell(text, dataSort) {
  return { textContent: text, getAttribute: (name) => (name === "data-sort" ? (dataSort === undefined ? null : dataSort) : null) };
}
function row(text, dataSort) {
  return { children: [cell(text, dataSort)], id: text };
}
const ids = (rows) => rows.map((r) => r.id);

test("a sortable column orders by size, not by its rendered text", () => {
  const rows = [row("34.6 MiB"), row("1.1 MiB"), row("988 KiB"), row("9.8 MiB")];
  // Text order would put "34.6" first and "988" below every MiB value.
  assert.deepEqual(ids(api.sortRows(rows, { index: 0, kind: "number" }, "asc")), ["988 KiB", "1.1 MiB", "9.8 MiB", "34.6 MiB"]);
  assert.deepEqual(ids(api.sortRows(rows, { index: 0, kind: "number" }, "desc")), ["34.6 MiB", "9.8 MiB", "1.1 MiB", "988 KiB"]);
});

test("percentages and plain counts sort numerically", () => {
  const rows = [row("100.0%"), row("0.0%"), row("34.5%")];
  assert.deepEqual(ids(api.sortRows(rows, { index: 0, kind: "number" }, "asc")), ["0.0%", "34.5%", "100.0%"]);
  const kept = [row("3 per app"), row("12 per app")];
  assert.deepEqual(ids(api.sortRows(kept, { index: 0, kind: "number" }, "asc")), ["3 per app", "12 per app"],
    "a trailing count still leads with its number");
  assert.deepEqual(ids(api.sortRows([row("10"), row("2"), row("1")], { index: 0, kind: "number" }, "asc")), ["1", "2", "10"]);
});

test("version labels sort by their numbers, so 0.1.10 follows 0.1.7", () => {
  const rows = [row("0.1.10"), row("0.1.7"), row("1.0.0"), row("0.2.0")];
  assert.deepEqual(ids(api.sortRows(rows, { index: 0, kind: "version" }, "asc")), ["0.1.7", "0.1.10", "0.2.0", "1.0.0"]);
  assert.deepEqual(ids(api.sortRows(rows, { index: 0, kind: "version" }, "desc")), ["1.0.0", "0.2.0", "0.1.10", "0.1.7"]);
});

test("a ranked column follows its own order, not the alphabet", () => {
  const spec = { index: 0, kind: "rank", order: ["running", "stopped", "disabled"] };
  const rows = [row("stopped"), row("disabled"), row("running")];
  assert.deepEqual(ids(api.sortRows(rows, spec, "asc")), ["running", "stopped", "disabled"]);
  assert.deepEqual(ids(api.sortRows(rows, spec, "desc")), ["disabled", "stopped", "running"]);
});

test("an unknown value stays last whichever way the column sorts", () => {
  const rows = [row("—"), row("2.3 MiB"), row("120 KiB")];
  const spec = { index: 0, kind: "number" };
  assert.deepEqual(ids(api.sortRows(rows, spec, "asc")), ["120 KiB", "2.3 MiB", "—"]);
  assert.deepEqual(ids(api.sortRows(rows, spec, "desc")), ["2.3 MiB", "120 KiB", "—"],
    "descending does not float the dash to the top");
});

test("a cell's data-sort value is what the column sorts by", () => {
  const rows = [row("9 Jan 2026", "2026-01-09T00:00:00Z"), row("15 Dec 2020", "2020-12-15T00:00:00Z"), row("—", "999")];
  assert.deepEqual(ids(api.sortRows(rows, { index: 0, kind: "text" }, "asc")), ["15 Dec 2020", "9 Jan 2026", "—"],
    "ISO timestamps order chronologically where their display text would not");
});

test("ties and text columns keep their order and ignore case", () => {
  const rows = [row("Banana"), row("apple"), row("Cherry")];
  assert.deepEqual(ids(api.sortRows(rows, { index: 0 }, "asc")), ["apple", "Banana", "Cherry"]);
  const same = [row("same"), row("same"), row("same")];
  assert.deepEqual(api.sortRows(same, { index: 0 }, "desc"), same, "a stable decor keeps equal rows in place");
});

test("a form control's snapshot tells an edited dialog from an untouched one", () => {
  const text = (value) => ({ type: "text", tagName: "INPUT", value });
  const box = (checked) => ({ type: "checkbox", tagName: "INPUT", checked });
  const sel = (picked) => ({ tagName: "SELECT", selectedValues: picked });
  assert.equal(api.controlSnapshot(text("Nightly")), "Nightly");
  assert.equal(api.controlSnapshot(box(true)), "1");
  assert.equal(api.controlSnapshot(box(false)), "0");
  assert.equal(api.controlSnapshot(sel([true, false])), "10");
  assert.equal(api.controlSnapshot({ type: "number", tagName: "INPUT", value: "" }), "");
  assert.equal(api.controlSnapshot(null), "");
  // Untouched: every control still holds its opening value.
  let controls = [text("Nightly"), box(true), sel([true, false])];
  let baseline = controls.map((c) => api.controlSnapshot(c));
  assert.equal(api.controlsDirty(controls, baseline), false);
  // Typing changes the text control.
  assert.equal(api.controlsDirty([text("Nightly 2"), box(true), sel([true, false])], baseline), true);
  // Unticking a checkbox counts as an edit too.
  assert.equal(api.controlsDirty([text("Nightly"), box(false), sel([true, false])], baseline), true);
  // So does changing the selected option.
  assert.equal(api.controlsDirty([text("Nightly"), box(true), sel([false, true])], baseline), true);
  // A disabled control cannot be edited, so it never makes the dialog dirty.
  assert.equal(api.controlsDirty([{ ...text("x"), disabled: true }, box(true), sel([true, false])], baseline), false);
  assert.equal(api.controlsDirty([], []), false);
});

test("older staged uploads offer rollback even if never activated", () => {
  const staged = { staged: true };
  const prior = { staged: false };
  assert.deepEqual(api.releaseActions([staged, prior, { active: true }, staged, prior]),
    ["Deploy", "Rollback", null, "Rollback", "Rollback"]);
  assert.deepEqual(api.releaseActions([staged, staged]), ["Deploy", "Deploy"]);
  assert.deepEqual(api.releaseActions([staged, staged, { active: true }]),
    ["Deploy", "Deploy", null]);
});

test("an app's scheduled jobs: next run in UTC, PocketBase's all-fields-match rule", () => {
  const from = Date.UTC(2026, 11, 18, 14, 2, 30); // Fri 18 Dec 2026 14:02:30 UTC
  const next = (expr) => { const t = api.nextCronRun(expr, from); return t === null ? null : new Date(t).toISOString(); };
  assert.equal(next("*/5 * * * *"), "2026-12-18T14:05:00.000Z");
  assert.equal(next("0 * * * *"), "2026-12-18T15:00:00.000Z");
  assert.equal(next("17 3 * * *"), "2026-12-19T03:17:00.000Z");
  assert.equal(next("30 9 * * 1"), "2026-12-21T09:30:00.000Z");
  assert.equal(next("@yearly"), "2027-01-01T00:00:00.000Z");
  assert.equal(next("0 0 1-7 * 1"), "2027-01-04T00:00:00.000Z", "day of month AND weekday");
  assert.equal(next("0 9-17/4 * * *"), "2026-12-18T17:00:00.000Z", "9, 13, 17");
  assert.equal(next("3 14 * * *"), "2026-12-18T14:03:00.000Z", "a minute later today");
  assert.equal(next("0 0 31 2 *"), null, "never fires");
  for (const bad of ["", "nonsense", "61 * * * *", "* * * *", "0 0 * * 7"]) assert.equal(api.nextCronRun(bad, from), null, bad);
  assert.equal(api.describeJobSchedule("17 3 * * *"), "Every day at 03:17 UTC");
  assert.equal(api.describeJobSchedule("*/5 * * * *"), "Every 5 minutes");
  assert.equal(api.describeJobSchedule("0 * * * *"), "Every hour, on the hour");
  assert.equal(api.describeJobSchedule("0 0 1-7 * 1"), "Custom schedule");
  assert.equal(api.describeJobSchedule("bogus"), "Unrecognised schedule");
});

test("durations read in two units at most", () => {
  const now = 1_000_000_000_000;
  assert.equal(api.formatUntil(now + 20_000, now), "in under a minute");
  assert.equal(api.formatUntil(now + 12 * 60_000, now), "in 12 min");
  assert.equal(api.formatUntil(now + (3 * 60 + 5) * 60_000, now), "in 3 h 5 min");
  assert.equal(api.formatUntil(now + (52 * 60) * 60_000, now), "in 2 days 4 h");
  assert.equal(api.formatUntil(null, now), "—");
  assert.equal(api.formatDuration(45), "45 s");
  assert.equal(api.formatDuration(3 * 3600 + 300), "3 h 5 min");
  assert.equal(api.formatDuration(86400), "1 day");
  assert.equal(api.formatDuration(null), "—");
});

test("one runtime status reading for the Apps table and the app header", () => {
  assert.deepEqual(api.runtimeStatus({ mode: "always-on", runtime: "running", health: "ok", lifecycle: "deployed" }), { text: "running", kind: "ok", detail: "" });
  assert.deepEqual(api.runtimeStatus({ mode: "disabled", runtime: "stopped", health: "ok", lifecycle: "deployed" }), { text: "disabled", kind: "", detail: "" });
  assert.deepEqual(api.runtimeStatus({ mode: "on-demand", runtime: "stopped", health: "start_failed", lifecycle: "undeployed" }), { text: "failed", kind: "", detail: "undeployed" });
  const idle = { mode: "on-demand", runtime: "stopped", health: "ok", lifecycle: "deployed" };
  assert.deepEqual(api.runtimeStatus(idle), { text: "ready", kind: "", detail: "" });
  assert.equal(api.runtimeStatus({ ...idle, mode: "always-on" }).text, "stopped");
  assert.equal(api.runtimeStatus({ ...idle, health: "unknown", lifecycle: "undeployed" }).text, "undeployed");
  // Open app is offered for a live release, sleeping or not, unless the app is disabled.
  assert.equal(api.canOpen({ ...idle, active_version: "1" }), true);
  assert.equal(api.canOpen({ ...idle, active_version: "1", mode: "disabled" }), false);
  assert.equal(api.canOpen({ ...idle, active_version: null }), false);
  // Health folds into the word: degraded while running reads as unhealthy, never green.
  assert.deepEqual(api.runtimeStatus({ mode: "always-on", runtime: "running", health: "degraded", lifecycle: "deployed" }), { text: "unhealthy", kind: "", detail: "Degraded" });
});

test("release selection keeps only native roots and distinguishes loose files", () => {
  const file = (webkitRelativePath) => ({ webkitRelativePath, size: 5 });
  const picked = api.releaseSelection([file("demo/pb_public/images/a.png"), file("demo/pb_data/data.db"), file("demo/.env"), file("demo/pocketbase")], "", []);
  assert.deepEqual(picked.replace, ["pb_public"]);
  assert.equal(picked.size, 5);
  assert.equal(picked.entries[0].path, "pb_public/images/a.png");
  assert.deepEqual(api.releaseSelection([file("pb_hooks/a.js")], "", []).replace, ["pb_hooks"]);
  const loose = api.releaseSelection([{ name: "a.js", size: 1 }], "pb_hooks/lib", []);
  assert.equal(loose.entries[0].path, "pb_hooks/lib/a.js");
  assert.deepEqual(loose.replace, []);
  for (const path of ["demo/pb_data/data.db", "demo/pb_public/.env", "pb_hooks/../a", "pb_hooks/pb_data/data.db"]) {
    assert.throws(() => api.releaseSelection([file(path)], "", []));
  }
});

test("release versions start at 1.0.0 and skip occupied patch numbers", () => {
  assert.equal(api.nextReleaseVersion([]), "1.0.0");
  assert.equal(api.nextReleaseVersion(["custom", "2.0.8", "2.0.9"].map(version => ({ version }))), "2.0.10");
});

test("dropped files pick the upload mode and open directories recursively", async () => {
  assert.equal(api.droppedUploadMode([{ name: "release-1.0.0.zip", size: 3 }]), "archive");
  assert.equal(api.droppedUploadMode([{ name: "demo.tar.gz", size: 3 }]), "archive");
  assert.equal(api.droppedUploadMode([{ name: "a.js", size: 3 }]), "files");
  assert.equal(api.droppedUploadMode([{ name: "a.zip", size: 3 }, { name: "b.zip", size: 3 }]), "files");
  assert.equal(api.droppedUploadMode([{ name: "a.zip", webkitRelativePath: "app/a.zip", size: 3 }]), "folder");
  assert.deepEqual(await api.droppedFiles(null), []);
  const dir = (name, children) => ({ name, isFile: false, isDirectory: true, createReader: () => {
    let done = false; // one page of children, then empty, as the browser does
    return { readEntries: (cb) => { const page = done ? [] : children; done = true; cb(page); } };
  } });
  const file = (name) => ({ name, isFile: true, isDirectory: false, file: (cb) => cb({ name, size: 7 }) });
  const dt = { files: [], items: [{ webkitGetAsEntry: () => dir("demo", [file("pb_hooks"), dir("pb_public", [file("index.html")])]) }] };
  const listed = (await api.droppedFiles(dt)).map((f) => f.webkitRelativePath).sort();
  assert.deepEqual(listed, ["demo/pb_hooks", "demo/pb_public/index.html"]);
  const loose = { files: [{ name: "a.js", size: 1 }], items: [] };
  assert.equal((await api.droppedFiles(loose))[0].name, "a.js");
  assert.equal((await api.droppedFiles(dt))[0].size, 7);
});

test("byte limits split into a unit and join back to whole bytes", () => {
  assert.deepEqual(api.splitBytes("1610612736"), { amount: "1.5", unit: "GiB" });
  assert.deepEqual(api.splitBytes("1099511627776"), { amount: "1", unit: "TiB" });
  assert.deepEqual(api.splitBytes("100000000"), { amount: "95.37", unit: "MiB" });
  assert.deepEqual(api.splitBytes("unlimited"), { amount: "", unit: "GiB" });
  assert.equal(api.joinBytes("1.5", "GiB"), "1610612736");
  assert.equal(api.joinBytes(" ", "MiB"), "unlimited");
  assert.equal(api.joinBytes("-1", "MiB"), "invalid");
});

test("a set host timezone shows and reads times in that zone, across daylight saving", () => {
  api.setTimeZone("Australia/Sydney");
  try {
    assert.equal(api.formatHostTime("2026-01-15T00:00:00Z", 0), "15 Jan 2026, 11:00");
    assert.equal(api.formatHostTime("2026-07-15T00:00:00Z", 0), "15 Jul 2026, 10:00");
    assert.equal(api.toLocalInput("2026-07-15T00:00:00Z"), "2026-07-15T10:00");
    assert.equal(api.fromLocalInput("2026-07-15T10:00").toISOString(), "2026-07-15T00:00:00.000Z");
    assert.equal(api.fromLocalInput("2026-01-15T11:00").toISOString(), "2026-01-15T00:00:00.000Z");
    assert.ok(isNaN(api.fromLocalInput("").getTime()));
    assert.match(api.formatDate("2026-01-15T20:00:00Z"), /16/);
  } finally {
    api.setTimeZone(null);
  }
  assert.equal(api.formatHostTime("2026-01-15T00:00:00Z", 0), "15 Jan 2026, 00:00");
});

test("deleting an app names only the live keys that reach nothing else", () => {
  const set = (name, apps, extra, create) => ({
    name,
    scope: { type: "apps", apps: apps.map((app) => ({ app })), app_management: create ? { create_apps: true } : undefined },
    ...extra,
  });
  const keys = [
    set("only", ["notes"]),
    { name: "single", scope: { type: "app", app: "notes" } },
    set("both", ["notes", "other"]),
    set("maker", ["notes"], {}, true),
    set("revoked", ["notes"], { revoked_at: "2000-01-01T00:00:00Z" }),
    set("expired", ["notes"], { expires_at: "2000-01-01T00:00:00Z" }),
    { name: "host", scope: { type: "host" } },
  ];
  assert.deepEqual(api.keysDeletedWithApp(keys, "notes", Date.now()).map((k) => k.name), ["only", "single"]);
});

test("an app ID typed or pasted with invalid characters is filtered, not refused as a whole (D1)", () => {
  // A pasted, dictated or autofilled "bad name" must become the valid ID, not an empty field.
  assert.equal(api.appIdFilter("bad name"), "badname");
  assert.equal(api.appIdFilter("Bad Name"), "adame");
  assert.equal(api.appIdFilter("notes"), "notes");
  assert.equal(api.appIdFilter("a".repeat(40)).length, 32);
  assert.equal(api.appIdFilter(""), "");
  assert.equal(api.appIdProblem("badname"), "");
  assert.match(api.appIdProblem("ab--c"), /one hyphen at a time/);
  assert.match(api.appIdProblem("ab"), /at least 3 characters/);
  assert.match(api.appIdProblem(""), /3–32 lowercase letters/);
});

test("D158: a version is shown with one leading v; the stored version is unchanged", () => {
  assert.equal(api.versionLabel("1.0.0"), "v1.0.0");
  assert.equal(api.versionLabel("v1.0.0"), "v1.0.0");
  assert.equal(api.versionLabel("V2.0.0"), "V2.0.0");
  assert.equal(api.versionLabel("2026-01-01-abc"), "v2026-01-01-abc");
  assert.equal(api.versionLabel("v"), "v");
  assert.equal(api.versionLabel(""), "v");
});

/* A tiny stored/deflated ZIP builder: the central directory is what zipSummary reads. */
function makeZip(entries) {
  const zlib = require("node:zlib");
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const [name, content, method] of entries) {
    const data = Buffer.from(content);
    const body = method === 8 ? zlib.deflateRawSync(data) : data;
    const local = Buffer.alloc(30 + name.length);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(method || 0, 8);
    local.writeUInt32LE(body.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.write(name, 30, "utf8");
    locals.push(local, body);
    const central = Buffer.alloc(46 + name.length);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(method || 0, 10);
    central.writeUInt32LE(body.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt32LE(offset, 42);
    central.write(name, 46, "utf8");
    centrals.push(central);
    offset += local.length + body.length;
  }
  const directory = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return new Uint8Array(Buffer.concat([...locals, directory, end]));
}

test("D158: a chosen ZIP shows its manifest version and layout", async () => {
  const manifest = JSON.stringify({ version: "2.3.0", pocketbase: "0.43.3", name: "Notes", description: "Small app" });
  const zip = makeZip([
    ["manifest.json", manifest, 8],
    ["pb_public/index.html", "<h1>hi</h1>", 8],
    ["pb_public/img/logo.png", "x", 0],
    ["pb_hooks/hello.pb.js", "//", 8],
    ["pb_data/secret.db", "no", 8],
    ["README.txt", "hi", 8],
  ]);
  const info = await api.zipSummary(zip);
  assert.equal(info.version, "2.3.0");
  assert.equal(info.pocketbase, "0.43.3");
  assert.equal(info.name, "Notes");
  const layout = api.zipLayout(info.entries);
  assert.deepEqual(layout.folders, { pb_public: 2, pb_hooks: 1, pb_migrations: 0 });
  assert.deepEqual(layout.other.sort(), ["README.txt", "pb_data/secret.db"]);
  // A stored manifest reads the same.
  const stored = await api.zipSummary(makeZip([["manifest.json", JSON.stringify({ version: "v9", pocketbase: "0.43.3" }), 0]]));
  assert.equal(stored.version, "v9");
  // Not a ZIP, or one without a root manifest: reported, never thrown.
  assert.equal(await api.zipSummary(new Uint8Array([1, 2, 3])), null);
  const missing = await api.zipSummary(makeZip([["pb_public/index.html", "x", 0]]));
  assert.equal(missing.version, null);
  assert.match(missing.error, /manifest\.json is missing/);
});
