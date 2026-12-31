/* Dashboard API client + transports.
 *
 * Two transports behind one interface:
 *  - BearerTransport (active): a host key pasted at login is validated against
 *    GET /api/v1/info and then held ONLY in this object in tab memory. Nothing
 *    credential-like is written to persistent browser storage, cookies set by
 *    script, or URLs. Closing the tab signs out.
 *  - SessionTransport (default): the D10 contract client — POST
 *    /api/v1/sessions {key}, HttpOnly cookie (invisible to script), CSRF token
 *    kept in memory (recovered from GET /api/v1/info after a reload),
 *    same-origin credentials, DELETE /api/v1/sessions/current on logout. It
 *    is selected when window.DASHBOARD_CONFIG.authMode is "session". Against a
 *    build without the endpoints it fails with a clear "not available" error.
 *
 * This file is a plain script in the browser and a CommonJS module under
 * Node (for the unit tests in tests/ui/). It must not touch the DOM.
 */
(function (root, factory) {
  "use strict";
  var api = factory();
  if (typeof module !== "undefined" && module.exports) {
    module.exports = api;
  }
  root.DashboardApi = api;
})(typeof window !== "undefined" ? window : globalThis, function () {
  "use strict";

  var INFO_PATH = "/api/v1/info";
  var SESSIONS_PATH = "/api/v1/sessions";
  var SESSION_CURRENT_PATH = "/api/v1/sessions/current";
  var MASK = "\u2022\u2022\u2022\u2022\u2022\u2022";

  /* Auth-state changes the shell shows as "signed out". The session transports also
   * report a cookie-only identity (the page lost its CSRF token), where
   * isAuthenticated() is false yet a live cookie still makes every request. */
  function hasIdentity(transport) {
    return Boolean(transport && (transport.isAuthenticated() || transport.caller));
  }

  /* One error shape everywhere: the API's {error:{code,message,details,state}}
   * plus a locally normalised network error. Branch on `code`, never message. */
  function ApiError(status, code, message, details, state) {
    Error.call(this, message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.message = message;
    this.details = details || null;
    this.state = state || null;
  }
  ApiError.prototype = Object.create(Error.prototype);
  ApiError.prototype.constructor = ApiError;

  function defaultFetch(input, init) {
    return fetch(input, init);
  }

  function messageOf(err) {
    if (err instanceof ApiError) {
      return err.code ? err.message + " (" + err.code + ")" : err.message;
    }
    return String((err && err.message) || err);
  }

  function isHostCaller(info) {
    return Boolean(info && info.caller && info.caller.scope && info.caller.scope.type === "host");
  }

  /* D149: the live keys that deleting `appId` removes, mirroring delete_app_rows. */
  function keysDeletedWithApp(keys, appId, now) {
    return (keys || []).filter(function (key) {
      if (key.revoked_at || (key.expires_at && Date.parse(key.expires_at) <= now)) return false;
      var scope = key.scope || {};
      if (scope.type === "app") return scope.app === appId;
      return scope.type === "apps" && (scope.apps || []).length === 1 && scope.apps[0].app === appId &&
        !(scope.app_management && scope.app_management.create_apps);
    });
  }

  /* D1 App ID entry: strip characters the API rejects and cap the length, so a
   * pasted, dictated or autofilled value like "bad name" becomes "badname"
   * instead of being refused as a whole. */
  function appIdFilter(text) {
    return String(text || "").replace(/[^a-z0-9-]/g, "").slice(0, 32);
  }

  /* Why the typed App ID cannot be used, or "" when it is valid. */
  function appIdProblem(id) {
    if (!id) return "Use 3–32 lowercase letters, digits or hyphens. Start with a letter and end with a letter or digit.";
    if (!/^[a-z]/.test(id)) return "Start with a lowercase letter.";
    if (id.length < 3) return "Use at least 3 characters.";
    if (id.length > 32) return "Use no more than 32 characters.";
    if (!/^[a-z][a-z0-9-]*[a-z0-9]$/.test(id)) return "End with a lowercase letter or digit.";
    if (id.slice(2, 4) === "--") return "Use only one hyphen at a time in positions 3–4.";
    return "";
  }

  function isAppCaller(info) {
    // D60: both app-key shapes are app-scoped; neither may become a host session.
    var type = info && info.caller && info.caller.scope && info.caller.scope.type;
    return type === "app" || type === "apps";
  }

  /* Effective PLATFORM_ADMIN_UI policy, classified from one app's variables:
   * "off" (the default, incl. absent/empty), "on", or "allow-list" (any other
   * stored value is an IP/CIDR list — the server validates entries on write). */
  function adminUiPolicyKind(variables) {
    var row = (variables || []).filter(function (v) { return v && v.name === "PLATFORM_ADMIN_UI"; })[0];
    var value = row && row.value !== null && row.value !== undefined ? String(row.value).trim() : "";
    if (!value || value === "off") return "off";
    if (value === "on") return "on";
    return "allow-list";
  }

  /* Whether the dashboard offers "Open PocketBase Admin" (D76). A host caller always
   * gets it, whatever PLATFORM_ADMIN_UI says: the click asks the server for a short
   * one-time grant (never an auth boundary here — the gateway and PocketBase decide).
   * Every other caller never does. */
  function pocketBaseAdminLink(info) {
    if (!isHostCaller(info)) return { visible: false, reason: "not-host" };
    return { visible: true, reason: null };
  }

  /* Start/Stop availability from one app's state — the single rule behind the
   * apps-table toggle and the detail top bar's Start/Stop pair. `toggle` is
   * the context-sensitive row button (Stop while running/starting, else
   * Start); `start`/`stop` spell both actions out for the top bar. A button
   * disabled by the base rule (not deployed, no active release, mode
   * disabled, or a transition already in flight) carries that reason; the
   * inapplicable member of the pair carries its own. */
  function lifecycleActions(state) {
    var st = state || {};
    var transitioning = st.runtime === "starting" || st.runtime === "stopping";
    var baseReason = st.lifecycle === "undeployed"
      ? "Activate a release to start this app."
      : st.mode === "disabled"
        ? "This app is disabled; enable it first."
        : "App operation in progress.";
    var baseDisabled = st.lifecycle !== "deployed" || !st.active_version || transitioning || st.mode === "disabled";
    var running = st.runtime === "running" || st.runtime === "starting";
    function entry(action, label, disabled, reason) {
      return { action: action, label: label, disabled: disabled, reason: disabled ? reason : null };
    }
    var off = st.mode === "disabled";
    return {
      /* A disabled app's row button enables it; Disable lives on the app page. */
      toggle: off
        ? entry("enable", "Enable", transitioning, "App operation in progress.")
        : entry(running ? "stop" : "start", running ? "Stop" : "Start", baseDisabled, baseReason),
      enable: entry("enable", "Enable", !off || transitioning, off ? "App operation in progress." : "App is not disabled."),
      disable: entry("disable", "Disable", off || transitioning, off ? "App is already disabled." : "App operation in progress."),
      start: entry("start", "Start", baseDisabled || running, baseDisabled ? baseReason : "App is already running."),
      stop: entry("stop", "Stop", baseDisabled || !running, baseDisabled ? baseReason : "App is not running."),
    };
  }

  /* Parse a fetch Response into JSON, or throw ApiError. responseType "blob"
   * returns {blob, filename} for downloads (export). */
  async function readResponse(res, options) {
    if (options.responseType === "blob") {
      if (!res.ok) throw await toApiError(res);
      var blob = await res.blob();
      var filename = null;
      var disp =
        res.headers && typeof res.headers.get === "function"
          ? res.headers.get("content-disposition")
          : null;
      if (disp) {
        var m = /filename="?([^";]+)"?/.exec(disp);
        if (m) filename = m[1];
      }
      return { blob: blob, filename: filename, status: res.status };
    }
    var text = await res.text();
    var body = null;
    if (text) {
      try {
        body = JSON.parse(text);
      } catch (e) {
        body = null;
      }
    }
    if (!res.ok) {
      var err = body && body.error ? body.error : {};
      throw new ApiError(
        res.status,
        err.code || "http_error",
        err.message || "request failed with status " + res.status,
        err.details || null,
        err.state || null
      );
    }
    return body;
  }

  async function toApiError(res) {
    try {
      var body = JSON.parse(await res.text());
      var err = body && body.error ? body.error : {};
      return new ApiError(
        res.status,
        err.code || "http_error",
        err.message || "request failed with status " + res.status,
        err.details || null,
        err.state || null
      );
    } catch (e) {
      return new ApiError(res.status, "http_error", "request failed with status " + res.status);
    }
  }

  var UNAUTHORIZED_CODES = {
    unauthorized: true,
    invalid_key: true,
    key_expired: true,
    key_revoked: true,
    key_disabled: true,
    session_expired: true,
  };

  /* Shared request plumbing. `authHeaders(method)` supplies transport headers;
   * `afterResponse(err)` lets a transport clear itself on auth failure. */
  function makeRequester(transport, fetchImpl, authHeaders, onAuthLost) {
    return async function request(path, options) {
      options = options || {};
      var method = (options.method || "GET").toUpperCase();
      var headers = {};
      var extra = authHeaders(method);
      for (var k in extra) headers[k] = extra[k];
      if (options.headers) for (var k2 in options.headers) headers[k2] = options.headers[k2];

      var body = options.body;
      var init = { method: method, headers: headers };
      if (options.signal) init.signal = options.signal;
      if (options.cache) init.cache = options.cache;
      if (body !== undefined && body !== null) {
        if (options.rawBody !== undefined) {
          init.body = options.rawBody;
          if (options.contentType) headers["Content-Type"] = options.contentType;
        } else if (typeof FormData !== "undefined" && body instanceof FormData) {
          init.body = body; // browser sets the multipart boundary
        } else if (options.responseType === "blob") {
          init.body = JSON.stringify(body);
          headers["Content-Type"] = "application/json";
        } else {
          init.body = JSON.stringify(body);
          headers["Content-Type"] = "application/json";
        }
      } else if (options.rawBody !== undefined) {
        init.body = options.rawBody;
        if (options.contentType) headers["Content-Type"] = options.contentType;
      }
      if (transport.credentials === "same-origin") init.credentials = "same-origin";

      var res;
      try {
        res = await fetchImpl(path, init);
      } catch (e) {
        if (options.signal && options.signal.aborted) throw e;
        throw new ApiError(0, "network_error", "could not reach the management API");
      }
      try {
        return await readResponse(res, options);
      } catch (err) {
        if (
          !(options.signal && options.signal.aborted) &&
          err instanceof ApiError &&
          err.status === 401 &&
          UNAUTHORIZED_CODES[err.code] &&
          (transport.caller ||
            transport.isAuthenticated() ||
            (transport.mode === "session" && transport.credentials === "same-origin"))
        ) {
          onAuthLost(err);
        }
        throw err;
      }
    };
  }

  function BaseTransport(fetchImpl) {
    this._fetch = fetchImpl || defaultFetch;
    this.caller = null; // caller object from /info
    this.info = null; // last /info document
    this.onUnauthorized = null; // set by the app shell
    this.credentials = null;
  }

  BaseTransport.prototype._authLost = function (err) {
    this.clear();
    if (typeof this.onUnauthorized === "function") this.onUnauthorized(err);
  };

  BaseTransport.prototype.clear = function () {
    this.caller = null;
    this.info = null;
  };

  BaseTransport.prototype.isAuthenticated = function () {
    return false;
  };

  BaseTransport.prototype.validate = async function () {
    var info = await this.request(INFO_PATH, { method: "GET" });
    this.info = info;
    this.caller = info && info.caller ? info.caller : null;
    return info;
  };

  /* --- Bearer transport: works against today's implemented API. --- */
  function BearerTransport(fetchImpl) {
    BaseTransport.call(this, fetchImpl);
    this.mode = "bearer";
    this._key = null; // tab memory only; never persisted, never in a URL
    this.request = makeRequester(
      this,
      this._fetch,
      function () {
        return this._key ? { Authorization: "Bearer " + this._key } : {};
      }.bind(this),
      this._authLost.bind(this)
    );
  }
  BearerTransport.prototype = Object.create(BaseTransport.prototype);
  BearerTransport.prototype.constructor = BearerTransport;

  BearerTransport.prototype.isAuthenticated = function () {
    return Boolean(this._key);
  };

  BearerTransport.prototype.clear = function () {
    this._key = null;
    BaseTransport.prototype.clear.call(this);
  };

  BearerTransport.prototype.login = async function (key) {
    var candidate = String(key || "").trim();
    if (!candidate) {
      throw new ApiError(400, "validation_failed", "paste your management key to sign in");
    }
    // Validate before storing: a wrong or app-scoped key never becomes state.
    this._key = candidate;
    try {
      var info = await this.validate();
    } catch (err) {
      this._key = null;
      throw err;
    }
    if (!isHostCaller(info)) {
      this._key = null;
      this.caller = null;
      this.info = null;
      if (isAppCaller(info)) {
        throw new ApiError(
          403,
          "forbidden_scope",
          "this is an app key; sign in with your management key"
        );
      }
      throw new ApiError(401, "unauthorized", "sign-in was not accepted by the platform");
    }
    return info;
  };

  BearerTransport.prototype.logout = async function () {
    this.clear(); // nothing to revoke server-side for a bearer key
  };

  /* --- Session transport: the D10 client. --- */
  function SessionTransport(fetchImpl) {
    BaseTransport.call(this, fetchImpl);
    this.mode = "session";
    this.credentials = "same-origin";
    this.csrfToken = null; // tab memory only
    this.expiresAt = null;
    this.request = makeRequester(
      this,
      this._fetch,
      function (method) {
        if (method === "GET" || method === "HEAD" || !this.csrfToken) return {};
        return { "X-CSRF-Token": this.csrfToken };
      }.bind(this),
      this._authLost.bind(this)
    );
  }
  SessionTransport.prototype = Object.create(BaseTransport.prototype);
  SessionTransport.prototype.constructor = SessionTransport;

  SessionTransport.prototype.isAuthenticated = function () {
    if (!this.csrfToken) return false;
    if (this.expiresAt && Date.parse(this.expiresAt) <= Date.now()) {
      this.clear();
      return false;
    }
    return true;
  };

  SessionTransport.prototype.clear = function () {
    this.csrfToken = null;
    this.expiresAt = null;
    BaseTransport.prototype.clear.call(this);
  };

  SessionTransport.prototype.login = async function (key) {
    var candidate = String(key || "").trim();
    if (!candidate) {
      throw new ApiError(400, "validation_failed", "paste your management key to sign in");
    }
    var res;
    try {
      res = await this._fetch(SESSIONS_PATH, {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ key: candidate }),
      });
    } catch (e) {
      throw new ApiError(0, "network_error", "could not reach the management API");
    }
    if (!res.ok) {
      var err = await toApiError(res);
      if (err.status === 404 && err.code === "not_found") {
        throw new ApiError(
          404,
          "sessions_unavailable",
          "this platform build does not serve browser sessions; " +
            "set the dashboard authMode to bearer to sign in with the key directly"
        );
      }
      throw err;
    }
    var session = await res.json();
    this.csrfToken = session.csrf_token || null;
    this.expiresAt = session.expires_at || null;
    var info = await this.validate();
    if (!isHostCaller(info)) {
      this.clear();
      throw new ApiError(
        403,
        "forbidden_scope",
        "this is an app key; sign in with your management key"
      );
    }
    return info;
  };

  /* Reload restore for session mode: the cookie may already identify us. */
  SessionTransport.prototype.restore = async function () {
    var info = await this.validate();
    var caller = info && info.caller;
    if (!isHostCaller(info) || caller.via !== "session" || !caller.csrf_token) {
      this.clear();
      return null;
    }
    // The cookie proved the session; /info hands back the CSRF token the reloaded page lost.
    this.csrfToken = caller.csrf_token;
    this.expiresAt = caller.session_expires_at || null;
    return info;
  };

  SessionTransport.prototype.logout = async function () {
    try {
      if (!this.csrfToken) throw new ApiError(0, "missing_csrf", "Cannot confirm sign-out");
      await this.request(SESSION_CURRENT_PATH, { method: "DELETE" });
    } finally {
      this.clear();
    }
  };

  function createTransport(mode, fetchImpl) {
    return mode === "session" ? new SessionTransport(fetchImpl) : new BearerTransport(fetchImpl);
  }

  /* --- Pure helpers (unit-tested under Node). --- */

  function utf8ByteLength(str) {
    if (typeof TextEncoder !== "undefined") return new TextEncoder().encode(str).length;
    return unescape(encodeURIComponent(str)).length;
  }

  /* D86: the release list arrives newest first, before any table sorting. */
  function releaseActions(releases) {
    var active = releases.findIndex(function (rel) { return rel.active; });
    return releases.map(function (rel, index) {
      if (rel.active) return null;
      return rel.staged && (active < 0 || index < active) ? "Deploy" : "Rollback";
    });
  }

  function formatBytes(n) {
    if (n === null || n === undefined) return "—";
    var num = Number(n);
    if (!isFinite(num)) return "—";
    if (num < 1024) return num + " B";
    var units = ["KiB", "MiB", "GiB", "TiB"];
    var v = num;
    var unit = "B";
    for (var i = 0; i < units.length && v >= 1024; i++) {
      v = v / 1024;
      unit = units[i];
    }
    return (v >= 100 ? Math.round(v) : Math.round(v * 10) / 10) + " " + unit;
  }

  var SIZE_UNITS = { MiB: 1048576, GiB: 1073741824, TiB: 1099511627776 };

  /* A stored limit (bytes, "unlimited" or "") as a number and unit for editing:
   * the largest unit that needs at most two decimals, else MiB rounded. */
  function splitBytes(stored) {
    var n = Number(stored);
    if (!stored || !isFinite(n)) return { amount: "", unit: "GiB" };
    var units = ["TiB", "GiB", "MiB"];
    for (var i = 0; i < units.length; i++) {
      var v = n / SIZE_UNITS[units[i]];
      if (v >= 1 && v * 100 === Math.floor(v * 100)) return { amount: String(v), unit: units[i] };
    }
    return { amount: String(Math.round((n / SIZE_UNITS.MiB) * 100) / 100), unit: "MiB" };
  }

  /* The reverse: whole bytes, "unlimited" for blank, "invalid" otherwise. */
  function joinBytes(amount, unit) {
    var text = String(amount).trim();
    if (text === "") return "unlimited";
    var n = Number(text);
    if (!isFinite(n) || n <= 0) return "invalid";
    return String(Math.round(n * SIZE_UNITS[unit]));
  }

  /* D144: the host setting `timezone`. Set, every time is shown and typed in it; null keeps
     the browser's zone (and the server's offset for schedule times). */
  var hostZone = null;

  function setTimeZone(zone) {
    hostZone = null;
    if (!zone) return;
    try {
      new Intl.DateTimeFormat("en-US", { timeZone: zone });
      hostZone = zone;
    } catch (e) {
      // A zone this browser does not know: keep its own.
    }
  }

  function zoned(options) {
    if (hostZone) options.timeZone = hostZone;
    return options;
  }

  // The wall clock of an instant in the host zone, as if it were UTC.
  function zoneWall(ms) {
    var p = {};
    new Intl.DateTimeFormat("en-US", {
      timeZone: hostZone, hourCycle: "h23", year: "numeric", month: "2-digit", day: "2-digit",
      hour: "2-digit", minute: "2-digit",
    }).formatToParts(new Date(ms)).forEach(function (part) { p[part.type] = Number(part.value); });
    return Date.UTC(p.year, p.month - 1, p.day, p.hour, p.minute);
  }

  /* An RFC 3339 timestamp as a `datetime-local` value. */
  function toLocalInput(iso) {
    var d = new Date(iso);
    if (isNaN(d.getTime())) return "";
    if (hostZone) return new Date(zoneWall(d.getTime())).toISOString().slice(0, 16);
    return d.getFullYear() + "-" + pad2(d.getMonth() + 1) + "-" + pad2(d.getDate()) +
      "T" + pad2(d.getHours()) + ":" + pad2(d.getMinutes());
  }

  /* A `datetime-local` value back to the instant it names; an invalid Date when it is not one. */
  function fromLocalInput(value) {
    if (!hostZone) return new Date(value);
    var wall = Date.parse(value + "Z");
    if (isNaN(wall)) return new Date(NaN);
    var guess = wall - (zoneWall(wall) - wall);
    return new Date(wall - (zoneWall(guess) - guess));
  }

  function formatDateTime(iso) {
    if (!iso) return "—";
    var d = new Date(iso);
    if (isNaN(d.getTime())) return String(iso);
    // Local time, no zone suffix: every reading on a page shares one zone, so
    // repeating "GMT+8" beside each one is noise rather than information.
    try {
      return d.toLocaleString(undefined, zoned({
        year: "numeric", month: "short", day: "numeric",
        hour: "2-digit", minute: "2-digit", second: "2-digit",
      }));
    } catch (e) {
      return d.toISOString().slice(0, 19).replace("T", " ");
    }
  }

  // Plain-text line for a log entry, for a copy-paste hand-off: the same fields the
  // table shows, with the timestamp in ISO form so it carries its zone.
  function logLine(entry, withSource) {
    var parts = [entry.time || "", entry.level || "-"];
    if (withSource && entry.source) parts.push(entry.source);
    parts.push(entry.message || "");
    var fields = withSource ? entry.fields : entry.data;
    var line = parts.join(" ");
    if (fields && Object.keys(fields).length) line += " " + JSON.stringify(fields);
    return line;
  }

  // Everything a log page shows, one entry per line, newest first.
  function logsToText(entries, withSource) {
    return (entries || []).map(function (entry) { return logLine(entry, withSource); }).join("\n");
  }

  // Date only, for a column where the time sits in the cell's tooltip.
  function formatDate(iso) {
    if (!iso) return "—";
    var d = new Date(iso);
    if (isNaN(d.getTime())) return String(iso);
    try {
      return d.toLocaleDateString(undefined, zoned({ year: "numeric", month: "short", day: "numeric" }));
    } catch (e) {
      return d.toISOString().slice(0, 10);
    }
  }

  // "just now", "12 min ago", "3 h 5 min ago", "2 days 4 h ago", "45 days ago".
  // Zero parts are dropped so the reading stays two units at most. `now` is injectable for tests.
  function formatAgo(iso, now) {
    if (!iso) return "—";
    var then = new Date(iso).getTime();
    if (!isFinite(then)) return String(iso);
    var secs = Math.floor(((now === undefined ? Date.now() : now) - then) / 1000);
    if (secs < 60) return "just now";
    var mins = Math.floor(secs / 60);
    if (mins < 60) return mins + " min ago";
    var hours = Math.floor(mins / 60);
    var restMins = mins % 60;
    if (hours < 24) return hours + " h" + (restMins ? " " + restMins + " min" : "") + " ago";
    var days = Math.floor(hours / 24);
    var restHours = hours % 24;
    if (days < 30) {
      var dayText = days + (days === 1 ? " day" : " days");
      return dayText + (restHours ? " " + restHours + " h" : "") + " ago";
    }
    return days + " days ago";
  }

  /* Hash routes: "#/apps", "#/apps/<id>?tab=logs", "#/host", "#/keys", "#/logs". */
  function parseRoute(hash) {
    var raw = String(hash || "").replace(/^#/, "");
    var q = raw.indexOf("?");
    var path = q >= 0 ? raw.slice(0, q) : raw;
    var query = {};
    if (q >= 0) {
      String(raw.slice(q + 1))
        .split("&")
        .forEach(function (pair) {
          if (!pair) return;
          var eq = pair.indexOf("=");
          var k = eq >= 0 ? pair.slice(0, eq) : pair;
          var v = eq >= 0 ? pair.slice(eq + 1) : "";
          try {
            query[decodeURIComponent(k)] = decodeURIComponent(v);
          } catch (e) {
            query[k] = v;
          }
        });
    }
    var parts = path.split("/").filter(function (p) {
      return p.length > 0;
    });
    function dec(s) {
      try {
        return decodeURIComponent(s);
      } catch (e) {
        return s;
      }
    }
    if (parts.length === 0) return { view: "apps", query: query };
    if (parts[0] === "apps" && parts.length === 1) return { view: "apps", query: query };
    if (parts[0] === "apps" && parts.length >= 2) {
      return { view: "app", id: dec(parts[1]), tab: query.tab || "releases", query: query };
    }
    if (parts[0] === "host") return { view: "host", query: query };
    if (parts[0] === "keys") return { view: "keys", query: query };
    if (parts[0] === "backups") return { view: "backups", query: query };
    if (parts[0] === "logs") return { view: "logs", query: query };
    return { view: "apps", query: query };
  }

  /* D83: the backup schedule calendar. The editor only writes a cron expression the server's
     own engine evaluates; these pure helpers turn calendar choices into that expression and
     read a stored one back, so an expression the calendar cannot show opens as Custom. */
  var WEEKDAY_NAMES = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

  function pad2(n) {
    return (n < 10 ? "0" : "") + n;
  }

  function cronFromCalendar(c) {
    if (c.mode === "custom") return String(c.cron || "").trim().replace(/\s+/g, " ");
    if (c.mode === "hourly") return c.minute + " * * * *";
    if (c.mode === "monthly") return c.minute + " " + c.hour + " " + c.dom + " * *";
    var days = (c.days || []).slice().sort();
    return c.minute + " " + c.hour + " * * " + (days.length === 0 || days.length === 7 ? "*" : days.join(","));
  }

  function calendarFromCron(cron) {
    var expr = String(cron || "").trim().replace(/\s+/g, " ");
    var custom = { mode: "custom", cron: expr, minute: 0, hour: 3, days: [0, 1, 2, 3, 4, 5, 6], dom: 1 };
    var macros = { "@hourly": "0 * * * *", "@daily": "0 0 * * *", "@midnight": "0 0 * * *", "@weekly": "0 0 * * 0", "@monthly": "0 0 1 * *" };
    var m = /^(\d{1,2}) (\d{1,2}) (\*|\d{1,2}) \* (\*|[0-6](?:,[0-6])*)$/.exec(macros[expr] || expr);
    var hourly = /^(\d{1,2}) \* \* \* \*$/.exec(macros[expr] || expr);
    var out = { mode: "daily", cron: expr, minute: 0, hour: 3, days: [0, 1, 2, 3, 4, 5, 6], dom: 1 };
    if (hourly && +hourly[1] < 60) {
      out.mode = "hourly";
      out.minute = +hourly[1];
      return out;
    }
    if (!m || +m[1] > 59 || +m[2] > 23) return custom;
    out.minute = +m[1];
    out.hour = +m[2];
    if (m[3] !== "*") {
      // A day of the month cannot combine with weekdays in the calendar.
      if (m[4] !== "*" || +m[3] < 1 || +m[3] > 31) return custom;
      out.mode = "monthly";
      out.dom = +m[3];
      return out;
    }
    out.days = m[4] === "*" ? [0, 1, 2, 3, 4, 5, 6] : m[4].split(",").map(Number);
    return out;
  }

  /* A plain-language reading of an expression, "Every day at 03:00". */
  function describeCron(cron) {
    var c = calendarFromCron(cron);
    var time = pad2(c.hour) + ":" + pad2(c.minute);
    if (c.mode === "custom") {
      var every = /^\*\/(\d+) \* \* \* \*$/.exec(c.cron);
      if (every) return "Every " + every[1] + " minutes";
      return "Custom schedule: " + c.cron;
    }
    if (c.mode === "hourly") return c.minute === 0 ? "Every hour, on the hour" : "Every hour at " + pad2(c.minute) + " minutes past";
    if (c.mode === "monthly") return "Day " + c.dom + " of every month at " + time;
    var d = c.days.slice().sort().join(",");
    if (d === "0,1,2,3,4,5,6") return "Every day at " + time;
    if (d === "1,2,3,4,5") return "Weekdays at " + time;
    if (d === "0,6") return "Weekends at " + time;
    return "Every " + c.days.slice().sort().map(function (n) { return WEEKDAY_NAMES[n].slice(0, 3); }).join(", ") + " at " + time;
  }

  /* An app's own scheduled jobs (PocketBase cronAdd). PocketBase evaluates them in UTC and
     a moment is due only when every field matches (day of month AND weekday, unlike
     classic cron), so the next run here follows the same rule. Returns epoch ms or null
     for an expression this reader cannot parse or that never fires within ~5 years. */
  var CRON_MACROS = {
    "@yearly": "0 0 1 1 *", "@annually": "0 0 1 1 *", "@monthly": "0 0 1 * *",
    "@weekly": "0 0 * * 0", "@daily": "0 0 * * *", "@midnight": "0 0 * * *", "@hourly": "0 * * * *",
  };

  function cronField(text, min, max) {
    var set = {};
    var ok = String(text).split(",").every(function (part) {
      var m = /^(\*|\d+(?:-\d+)?)(?:\/(\d+))?$/.exec(part);
      if (!m) return false;
      var lo = min;
      var hi = max;
      if (m[1] !== "*") {
        var range = m[1].split("-").map(Number);
        lo = range[0];
        hi = range.length > 1 ? range[1] : (m[2] ? max : range[0]);
      }
      var step = m[2] ? +m[2] : 1;
      if (lo < min || hi > max || lo > hi || step < 1) return false;
      for (var v = lo; v <= hi; v += step) set[v] = true;
      return true;
    });
    return ok ? set : null;
  }

  function parseCron(expr) {
    var raw = String(expr || "").trim().replace(/\s+/g, " ");
    var parts = (CRON_MACROS[raw] || raw).split(" ");
    if (parts.length !== 5) return null;
    var limits = [[0, 59], [0, 23], [1, 31], [1, 12], [0, 6]];
    var fields = parts.map(function (p, i) { return cronField(p, limits[i][0], limits[i][1]); });
    return fields.every(Boolean) ? { minute: fields[0], hour: fields[1], dom: fields[2], month: fields[3], dow: fields[4] } : null;
  }

  function nextCronRun(expr, fromMs) {
    var c = parseCron(expr);
    if (!c) return null;
    var d = new Date(Math.floor((fromMs === undefined ? Date.now() : fromMs) / 60000) * 60000 + 60000);
    var limit = d.getTime() + 5 * 366 * 86400000;
    while (d.getTime() <= limit) {
      if (!c.month[d.getUTCMonth() + 1]) {
        d = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 1));
      } else if (!c.dom[d.getUTCDate()] || !c.dow[d.getUTCDay()]) {
        d = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate() + 1));
      } else if (!c.hour[d.getUTCHours()]) {
        d = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCHours() + 1));
      } else if (!c.minute[d.getUTCMinutes()]) {
        d = new Date(d.getTime() + 60000);
      } else {
        return d.getTime();
      }
    }
    return null;
  }

  /* A job's schedule in words, in UTC (the zone PocketBase runs jobs in). */
  function describeJobSchedule(expr) {
    if (!parseCron(expr)) return "Unrecognised schedule";
    var text = describeCron(expr);
    if (/^Custom schedule/.test(text)) return "Custom schedule";
    return /\d\d:\d\d$/.test(text) ? text + " UTC" : text;
  }

  // Time until a moment: "in under a minute", "in 12 min", "in 3 h 5 min", "in 2 days 4 h".
  function formatUntil(ms, now) {
    if (ms === null || ms === undefined || !isFinite(ms)) return "—";
    var secs = Math.floor((ms - (now === undefined ? Date.now() : now)) / 1000);
    if (secs < 60) return "in under a minute";
    var mins = Math.floor(secs / 60);
    if (mins < 60) return "in " + mins + " min";
    var hours = Math.floor(mins / 60);
    var restMins = mins % 60;
    if (hours < 24) return "in " + hours + " h" + (restMins ? " " + restMins + " min" : "");
    var days = Math.floor(hours / 24);
    var restHours = hours % 24;
    return "in " + days + (days === 1 ? " day" : " days") + (restHours && days < 30 ? " " + restHours + " h" : "");
  }

  // Seconds as a compact duration: "45 s", "12 min", "3 h 5 min", "2 days 4 h".
  function formatDuration(seconds) {
    if (seconds === null || seconds === undefined || !isFinite(seconds) || seconds < 0) return "—";
    var s = Math.floor(seconds);
    if (s < 60) return s + " s";
    var mins = Math.floor(s / 60);
    if (mins < 60) return mins + " min";
    var hours = Math.floor(mins / 60);
    if (hours < 24) return hours + " h" + (mins % 60 ? " " + (mins % 60) + " min" : "");
    var days = Math.floor(hours / 24);
    return days + (days === 1 ? " day" : " days") + (hours % 24 ? " " + (hours % 24) + " h" : "");
  }

  /* The one reading of an app's runtime, shared by the Apps table and the app header:
     the word, its colour, and the qualifier shown beside it ("undeployed", "Start failed"). */
  /* Health folds into the runtime word: a stopped or disabled app shows no health
     (the stored reading is the last start attempt's), `start_failed` and `degraded` ride
     in the detail, and a running worker whose egress broker died is `unhealthy`. */
  function runtimeStatus(st) {
    var s = st || {};
    var off = s.mode === "disabled";
    var running = !off && s.runtime === "running";
    /* Only a healthy running app is green; every other state is plain neutral, so
       orange, amber and red stay reserved for things that need action (alerts). */
    var kind = running && s.health === "ok" ? "ok" : "";
    var text = off ? "disabled" : running ? (s.health === "degraded" ? "unhealthy" : "running") : s.runtime || "unknown";
    if (!off && text === "stopped") {
      /* A stopped on-demand app is ready: the next request wakes it. */
      if (s.health === "start_failed") text = "failed";
      else if (s.lifecycle === "undeployed") text = "undeployed";
      else if (s.lifecycle === "deployed" && s.mode === "on-demand") text = "ready";
    }
    var detail = s.lifecycle === "deployed" || s.lifecycle === text ? "" : s.lifecycle || "";
    if ((s.health === "start_failed" && text !== "failed") || s.health === "degraded") {
      detail = [detail, s.health === "start_failed" ? "Start failed" : "Degraded"].filter(Boolean).join(" · ");
    }
    return { text: text, kind: kind, detail: detail };
  }

  /* Whether an app has something to open: a live release and not disabled. A
     sleeping app counts, since opening it wakes it. */
  function canOpen(st) {
    return !!(st && st.active_version && st.mode !== "disabled");
  }

  /* Schedule and history times shown on the host's clock (the one cron expressions are read
     in), not the browser's: "15 Dec 2026, 02:00". `offsetSeconds` is the host's UTC offset. */
  function formatHostTime(iso, offsetSeconds) {
    var t = Date.parse(iso);
    if (isNaN(t)) return String(iso || "");
    var d = new Date(hostZone ? zoneWall(t) : t + (offsetSeconds || 0) * 1000);
    var months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    return d.getUTCDate() + " " + months[d.getUTCMonth()] + " " + d.getUTCFullYear() + ", " + pad2(d.getUTCHours()) + ":" + pad2(d.getUTCMinutes());
  }

  /* Which apps a policy covers, for a table cell. */
  function selectionSummary(selection, apps) {
    var list = apps || [];
    if (selection === "include") return list.join(", ");
    if (selection === "exclude") return "All except " + list.join(", ");
    return "All apps";
  }

  /* D64: the app-set key wizard's rules, kept pure so they are unit-tested. `duties` is
     {createApps, max (text), deleteApps}; both duties default off, and the maximum box
     is Unlimited when blank — entering a number caps the key instead. The API enforces
     the same rules. */
  var MAX_APP_CAP = 1000000;

  function appSetDuties(duties) {
    duties = duties || {};
    if (!duties.createApps) {
      return { ok: true, management: duties.deleteApps ? { delete_apps: true } : null };
    }
    var management = { create_apps: true };
    var text = String(duties.max === undefined || duties.max === null ? "" : duties.max).trim();
    if (text === "") {
      management.unlimited = true;
    } else {
      var n = /^[0-9]+$/.test(text) ? Number(text) : NaN;
      if (!(n >= 1 && n <= MAX_APP_CAP)) {
        return { ok: false, error: "Enter a maximum number of apps (1 to " + MAX_APP_CAP + "), or leave the box blank for Unlimited." };
      }
      management.max_apps = n;
    }
    if (duties.deleteApps) management.delete_apps = true;
    return { ok: true, management: management };
  }

  /* `selected` is [{app, permissions}]. A key that may create apps can start with none;
     the cap counts every app the key reaches, so the initial selection must fit it. */
  function appSetScope(duties, selected) {
    var d = appSetDuties(duties);
    if (!d.ok) return d;
    selected = selected || [];
    var creating = !!(d.management && d.management.create_apps);
    if (!selected.length && !creating) {
      return { ok: false, error: "Choose at least one app, or allow this key to create apps." };
    }
    if (d.management && d.management.max_apps && selected.length > d.management.max_apps) {
      return { ok: false, error: "You chose " + selected.length + " apps but the maximum is " + d.management.max_apps + "; the limit counts every app the key reaches." };
    }
    var scope = { type: "apps", apps: selected };
    if (d.management) scope.app_management = d.management;
    return { ok: true, scope: scope };
  }

  /* D159: the CLI's rule (D157) for where a key may travel: HTTPS anywhere; plain HTTP
     only to this machine ("local") or a literal private LAN address ("lan"). */
  function keyTransport(origin) {
    var url;
    try { url = new URL(origin); } catch (err) { return null; }
    var host = url.hostname;
    var local = host === "localhost" || /\.localhost$/.test(host) || /^127(\.\d+){3}$/.test(host) || host === "[::1]";
    var lan = /^(10(\.\d+){3}|192\.168(\.\d+){2}|172\.(1[6-9]|2\d|3[01])(\.\d+){2})$/.test(host) || /^\[f[cd][0-9a-f]{2}:/.test(host);
    if (url.protocol === "https:") return local ? "local" : lan ? "lan-tls" : "public";
    if (url.protocol === "http:") return local ? "local" : lan ? "lan" : null;
    return null;
  }

  /* D159: the agent prompt, built from the dashboard's own origin, the key's scope and the
     create or rotate response. It carries the one-time claim code, never the key. Empty when
     there is no claim or the origin may not carry a key. */
  function agentInstructions(origin, scope, issued) {
    var base = String(origin === undefined || origin === null ? "" : origin).replace(/\/+$/, "");
    var transport = keyTransport(base);
    var claim = issued && issued.claim;
    if (!claim || !transport) return "";
    scope = scope || {};
    var creating = !!(scope.type === "apps" && scope.app_management && scope.app_management.create_apps);
    var ids = (scope.apps || []).map(function (entry) { return entry && entry.app; }).filter(Boolean);
    if (scope.type === "app" && scope.app) ids = [String(scope.app)];
    var set = creating ? (ids.length ? "existing apps " + ids.join(", ") + ", plus apps it creates" : "any app it creates")
      : ids.length ? ids.join(", ") : "none yet";
    var path = creating ? "Create an app, then deploy" : "Change or fix an existing app";
    var dir = "~/.config/agent-keys/" + new URL(base).host.replace(/[^A-Za-z0-9.-]/g, "_");
    var file = dir + "/" + (!creating && ids.length === 1 ? ids[0] : issued.id) + ".key";
    var direct = transport === "public" ? "" : " --noproxy '*'";
    var command = "(umask 077; mkdir -p " + dir + " && curl -fsS" + direct + " -X POST -H 'Authorization: Bearer " + claim.code + "' -o " + file + " '" + base + "/api/v1/keys/claim')";
    var lines = [
      (creating ? "Deploy my PocketBase app. " : "Work on my PocketBase app. ")
        + "First run this once. It saves your API key to a private file without printing it (the claim code works once, until " + claim.expires_at + "):",
      command,
      "Then fetch " + base + "/SKILL.md with curl and GET " + base + "/api/v1/info, using KEY=\"$(cat " + file + ")\". Never print the key or put it in a URL, log or repository. If the claim fails, stop and ask me to rotate the key."
        + (creating ? " If there's no app in this folder, build the one I ask for." : ""),
      "This key's scope: " + set + ". Follow \"" + path + "\" in the guide.",
    ];
    if (transport === "lan") lines.push("Warning: this is plain HTTP on a private LAN, so the claim code and key travel unencrypted. Continue only on a trusted network.");
    return lines.join("\n");
  }

  /* The size a formatted value was made from (formatBytes: B, KiB, MiB, …), so a column
     of sizes sorts by size rather than by the text it is shown as. */
  var SIZE_UNITS = { B: 1, KiB: 1024, MiB: 1048576, GiB: 1073741824, TiB: 1099511627776 };

  function valueOfSizeText(text) {
    var match = /^([0-9]+(?:\.[0-9]+)?) (B|KiB|MiB|GiB|TiB)$/.exec(String(text).trim());
    return match ? Number(match[1]) * SIZE_UNITS[match[2]] : null;
  }

  /* The value a form control holds, for comparing two states of the same dialog.
     DOM-free: takes a control-shaped object ({type, tagName, checked, value,
     selectedValues}) so the unit tests can call it under Node. */
  function controlSnapshot(control) {
    if (!control) return "";
    var type = String(control.type || "").toLowerCase();
    if (type === "checkbox" || type === "radio") return control.checked ? "1" : "0";
    if (String(control.tagName || "").toUpperCase() === "SELECT") {
      var picked = control.selectedValues || [];
      return Array.prototype.map.call(picked, function (on) { return on ? "1" : "0"; }).join("");
    }
    return control.value === undefined || control.value === null ? "" : String(control.value);
  }

  /* True when any enabled control holds a value different from the one it opened
     with; `baseline` maps each control's index to its opening snapshot. A disabled
     control is ignored (it cannot be edited). */
  function controlsDirty(controls, baseline) {
    controls = controls || [];
    baseline = baseline || [];
    for (var i = 0; i < controls.length; i++) {
      if (controls[i] && controls[i].disabled) continue;
      if (controlSnapshot(controls[i]) !== baseline[i]) return true;
    }
    return false;
  }

  /* Every table sorts by any of its columns on a click in the header. Columns are
     told what a cell means (`asc` = smallest/false first) so the sort follows the
     data rather than the rendered text: sizes by byte value, percentages and counts
     by number, version labels by numeric segment, status by lifecycle rank, and an
     unknown value (`—`) last whichever way the column is ordered. A cell carrying
     `data-sort` sorts by that string (a raw byte count or ISO timestamp) instead of
     its text. `column.index` is the cell's position in its row; `column.kind` and
     `column.order` describe the column. The input rows are not mutated: the sorted
     rows are returned in a fresh array. */
  function sortRows(rows, column, dir) {
    var col = column || { kind: "text" };
    var sign = dir === "desc" ? -1 : 1;
    var decorated = (rows || []).map(function (row, i) {
      var cell = row.children[column.index];
      var raw = cell ? (cell.getAttribute("data-sort") || cell.textContent || "") : "";
      var text = String(raw).trim();
      var value = null;
      if (col.kind === "number") value = valueOfSizeText(text);
      if (value === null && col.kind === "number") {
        /* A leading amount with a unit or count after it: 34.5%, 3 per app. */
        var amount = /^-?[0-9]+(?:\.[0-9]+)?/.exec(text);
        if (amount) value = Number(amount[0]);
      }
      if (value === null && col.kind === "version" && /^[0-9]/.test(text)) {
        /* Numeric runs padded to a fixed width compare as numbers: 0.1.10 > 0.1.7. */
        value = text.replace(/[0-9]+/g, function (n) { return ("000000000" + n).slice(-9); });
      }
      if (value === null && col.kind === "rank" && col.order) {
        var at = col.order.indexOf(text);
        if (at >= 0) value = at;
      }
      if (value === null) {
        // No comparable value: a dash (unknown) or a formatted date with no raw value.
        var blank = text === "" || text === "—" || text.slice(0, 1) === "—";
        value = blank ? null : text.toLowerCase();
      }
      return { row: row, empty: value === null, value: value, i: i };
    });
    decorated.sort(function (a, b) {
      if (a.empty !== b.empty) return a.empty ? 1 : -1;
      if (!a.empty) {
        var order = a.value < b.value ? -1 : a.value > b.value ? 1 : 0;
        if (order) return order * sign;
      }
      return a.i - b.i;
    });
    return decorated.map(function (d) { return d.row; });
  }

  /* D84: the catalogue versions newer than `current` (the list is oldest first); none when
   * `current` is unknown, so the dashboard never offers a guess. */
  function newerRuntimes(versions, current) {
    var list = Array.isArray(versions) ? versions : [];
    var at = list.indexOf(current);
    return at < 0 ? [] : list.slice(at + 1);
  }

  /* D84: stored releases whose manifest declares exactly `version`, newest upload first. */
  function releasesFor(releases, version) {
    return (releases || [])
      .filter(function (r) { return r && r.manifest && r.manifest.pocketbase === version; })
      .sort(function (a, b) { return String(b.uploaded_at).localeCompare(String(a.uploaded_at)); });
  }

  var releaseFolders = ["pb_public", "pb_hooks", "pb_migrations"];

  function nextReleaseVersion(releases) {
    var used = new Set(releases.map(function (r) { return r.version; }));
    var latest = releases.find(function (r) { return /^\d+\.\d+\.\d+$/.test(r.version); });
    var parts = latest ? latest.version.split(".") : ["1", "0", "0"];
    var patch = BigInt(parts.pop());
    var prefix = parts.join(".") + ".";
    while (used.has(prefix + patch)) patch++;
    return prefix + patch;
  }

  /* Display only: a release version is shown with one leading `v`, whatever the stored string
   * starts with (`1.0.0` → `v1.0.0`, `v1.0.0` → `v1.0.0`). The stored version is unchanged and
   * stays the identity in every request, option value and sort key. */
  function versionLabel(version) {
    var text = String(version === undefined || version === null ? "" : version);
    return /^v/i.test(text) ? text : "v" + text;
  }

  // A directory picker includes the selected root in every relative path.
  function releaseSelection(files, destination, clear) {
    var entries = [];
    var replace = new Set(clear);
    var paths = new Set();
    var size = 0;
    Array.from(files).forEach(function (file) {
      var parts = file.webkitRelativePath ? file.webkitRelativePath.split("/") : [file.name];
      if (destination) {
        parts = destination.replace(/\/+$/, "").split("/").concat(file.name);
      } else {
        if (/^(pb_data|node_modules|\.git)$/i.test(parts[0])) return;
        if (!releaseFolders.includes(parts[0])) parts.shift();
        if (!releaseFolders.includes(parts[0])) return;
      }
      if (!releaseFolders.includes(parts[0]) || parts.length < 2 ||
          parts.some(function (s) { return !s || s === "." || s === ".." || /[\\\x00-\x1f]/.test(s) || /^(pb_data|node_modules|\.git|\.env(\..*)?)$/i.test(s); })) {
        throw new Error("Remove the unsupported path " + parts.join("/") + " before uploading.");
      }
      var path = parts.join("/").normalize("NFC");
      if (paths.has(path)) throw new Error("Duplicate path " + path);
      paths.add(path);
      if (!destination) replace.add(parts[0]);
      entries.push({ path: path, file: file });
      size += file.size;
      if (size > 64 * 1024 * 1024 || entries.length >= 10000) throw new Error("Choose fewer files or upload a compressed archive.");
    });
    if (files.length && !entries.length) throw new Error("Choose a project containing pb_public, pb_hooks or pb_migrations, or one of those folders.");
    return { entries: entries, replace: Array.from(replace), size: size };
  }

  // Capture entries during the drop event, then wait for every directory page.
  async function droppedFiles(dt) {
    if (!dt) return [];
    var listed = Array.from(dt.files || []);
    var entries = Array.from(dt.items || [])
      .map(function (item) { return item.webkitGetAsEntry && item.webkitGetAsEntry(); })
      .filter(Boolean);
    if (!entries.some(function (e) { return e.isDirectory; })) return listed;
    if (entries.some(function (e) { return e.isFile; })) throw new Error("Choose folders or files separately.");
    var out = [];
    async function walk(entry, prefix) {
      if (entry.isFile) {
        var file = await new Promise(function (resolve, reject) { entry.file(resolve, reject); });
        Object.defineProperty(file, "webkitRelativePath", { value: prefix + entry.name });
        out.push(file);
        return;
      }
      var reader = entry.createReader();
      while (true) {
        var children = await new Promise(function (resolve, reject) { reader.readEntries(resolve, reject); });
        if (!children.length) break;
        for (var child of children) await walk(child, prefix + entry.name + "/");
      }
    }
    for (var entry of entries) await walk(entry, "");
    return out;
  }

  function droppedUploadMode(files) {
    var list = Array.from(files || []);
    if (list.some(function (file) { return file.webkitRelativePath; })) return "folder";
    return list.length === 1 && /\.(zip|tar|tgz|tar\.gz)$/i.test(list[0].name || "") ? "archive" : "files";
  }

  /* A chosen ZIP's layout and manifest, read from the archive's central directory (the
   * names and sizes only; the manifest is decompressed when it is stored or deflated).
   * It is a preview for the upload dialog: the server's own inspection still decides.
   * Returns null when the bytes are not a readable ZIP; `error` carries why a manifest
   * could not be read. */
  async function zipSummary(bytes) {
    var view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    function u16(at) { return view.getUint16(at, true); }
    function u32(at) { return view.getUint32(at, true); }
    // End of central directory: the last `PK\x05\x06` within the last 22 + 65535 bytes.
    var eocd = -1;
    for (var at = view.byteLength - 22; at >= Math.max(0, view.byteLength - 22 - 65535); at--) {
      if (u32(at) === 0x06054b50) { eocd = at; break; }
    }
    if (eocd < 0) return null;
    var count = u16(eocd + 10);
    var offset = u32(eocd + 16);
    var entries = [];
    var manifest = null;
    var pos = offset;
    for (var i = 0; i < count && pos + 46 <= view.byteLength; i++) {
      if (u32(pos) !== 0x02014b50) return null;
      var method = u16(pos + 10);
      var compressed = u32(pos + 20);
      var size = u32(pos + 24);
      var nameLen = u16(pos + 28);
      var extraLen = u16(pos + 30);
      var commentLen = u16(pos + 32);
      var local = u32(pos + 42);
      var name = new TextDecoder().decode(bytes.subarray(pos + 46, pos + 46 + nameLen));
      entries.push({ path: name, size: size });
      if (name === "manifest.json") {
        manifest = { method: method, compressed: compressed, size: size, local: local };
      }
      pos += 46 + nameLen + extraLen + commentLen;
    }
    var summary = { entries: entries, version: null, pocketbase: null, name: null, description: null, error: null };
    if (!manifest) { summary.error = "manifest.json is missing at the archive root."; return summary; }
    if (manifest.size > 65536) { summary.error = "manifest.json is too large."; return summary; }
    try {
      var nameLen2 = view.getUint16(manifest.local + 26, true);
      var extraLen2 = view.getUint16(manifest.local + 28, true);
      var start = manifest.local + 30 + nameLen2 + extraLen2;
      var data = bytes.subarray(start, start + manifest.compressed);
      var text;
      if (manifest.method === 0) {
        text = new TextDecoder().decode(data);
      } else if (manifest.method === 8 && typeof DecompressionStream === "function") {
        var stream = new Blob([data]).stream().pipeThrough(new DecompressionStream("deflate-raw"));
        text = await new Response(stream).text();
      } else {
        summary.error = "manifest.json could not be read here; the server checks it on upload.";
        return summary;
      }
      var parsed = JSON.parse(text);
      summary.version = typeof parsed.version === "string" ? parsed.version : null;
      summary.pocketbase = typeof parsed.pocketbase === "string" ? parsed.pocketbase : null;
      summary.name = typeof parsed.name === "string" ? parsed.name : null;
      summary.description = typeof parsed.description === "string" ? parsed.description : null;
    } catch (err) {
      summary.error = "manifest.json could not be read here; the server checks it on upload.";
    }
    return summary;
  }

  /* The folder counts of a ZIP's layout: the release folders present and any file outside
   * them, plus the entries the server would reject anyway (a nested project folder). */
  function zipLayout(entries) {
    var folders = { pb_public: 0, pb_hooks: 0, pb_migrations: 0 };
    var other = [];
    (entries || []).forEach(function (e) {
      if (e.path.endsWith("/")) return;
      var top = e.path.split("/")[0];
      if (Object.prototype.hasOwnProperty.call(folders, top) && e.path.indexOf("/") > 0) folders[top]++;
      else if (e.path !== "manifest.json") other.push(e.path);
    });
    return { folders: folders, other: other };
  }

  // Plain tar lets Blob reference the selected files without reading them into JS.
  function releaseTar(manifest, entries) {
    var encoder = new TextEncoder();
    var parts = [];
    function append(name, file, type) {
      var header = new Uint8Array(512);
      var encoded = encoder.encode(name);
      if (encoded.length > 100) {
        append("././@LongLink", new Blob([encoded, new Uint8Array(1)]), "L");
        encoded = encoder.encode("long-name");
      }
      header.set(encoded);
      function octal(offset, width, value) {
        header.set(encoder.encode(value.toString(8).padStart(width - 1, "0")), offset);
      }
      octal(100, 8, 420);
      octal(108, 8, 0);
      octal(116, 8, 0);
      octal(124, 12, file.size);
      octal(136, 12, 0);
      header.fill(32, 148, 156);
      header[156] = type.charCodeAt(0);
      header.set(encoder.encode("ustar  "), 257);
      octal(148, 7, header.reduce(function (sum, byte) { return sum + byte; }, 0));
      header[154] = 0;
      parts.push(header, file, new Uint8Array((512 - file.size % 512) % 512));
    }
    append("manifest.json", new Blob([JSON.stringify(manifest)]), "0");
    entries.forEach(function (e) { append(e.path, e.file, "0"); });
    parts.push(new Uint8Array(1024));
    return new Blob(parts, { type: "application/x-tar" });
  }

  return {
    sortRows: sortRows,
    controlSnapshot: controlSnapshot,
    controlsDirty: controlsDirty,
    newerRuntimes: newerRuntimes,
    releasesFor: releasesFor,
    appSetDuties: appSetDuties,
    appSetScope: appSetScope,
    agentInstructions: agentInstructions,
    ApiError: ApiError,
    hasIdentity: hasIdentity,
    BearerTransport: BearerTransport,
    SessionTransport: SessionTransport,
    createTransport: createTransport,
    isHostCaller: isHostCaller,
    isAppCaller: isAppCaller,
    keysDeletedWithApp: keysDeletedWithApp,
    appIdFilter: appIdFilter,
    appIdProblem: appIdProblem,
    adminUiPolicyKind: adminUiPolicyKind,
    pocketBaseAdminLink: pocketBaseAdminLink,
    lifecycleActions: lifecycleActions,
    messageOf: messageOf,
    releaseActions: releaseActions,
    releaseFolders: releaseFolders,
    nextReleaseVersion: nextReleaseVersion,
    versionLabel: versionLabel,
    releaseSelection: releaseSelection,
    releaseTar: releaseTar,
    droppedFiles: droppedFiles,
    droppedUploadMode: droppedUploadMode,
    zipSummary: zipSummary,
    zipLayout: zipLayout,
    formatBytes: formatBytes,
    splitBytes: splitBytes,
    joinBytes: joinBytes,
    setTimeZone: setTimeZone,
    zoned: zoned,
    toLocalInput: toLocalInput,
    fromLocalInput: fromLocalInput,
    formatDateTime: formatDateTime,
    logLine: logLine,
    logsToText: logsToText,
    formatDate: formatDate,
    formatAgo: formatAgo,
    utf8ByteLength: utf8ByteLength,
    parseRoute: parseRoute,
    cronFromCalendar: cronFromCalendar,
    calendarFromCron: calendarFromCron,
    describeCron: describeCron,
    nextCronRun: nextCronRun,
    describeJobSchedule: describeJobSchedule,
    formatUntil: formatUntil,
    formatDuration: formatDuration,
    runtimeStatus: runtimeStatus,
    canOpen: canOpen,
    selectionSummary: selectionSummary,
    formatHostTime: formatHostTime,
    WEEKDAY_NAMES: WEEKDAY_NAMES,
    MASK: MASK,
    INFO_PATH: INFO_PATH,
    SESSIONS_PATH: SESSIONS_PATH,
    SESSION_CURRENT_PATH: SESSION_CURRENT_PATH,
  };
});
