/* Management dashboard UI.
 *
 * A dependency-free single-page app over the existing management API. It adds
 * no backend and no authorisation of its own: every action is an API call the
 * signed-in host key could make with curl, and the API enforces scope, expiry
 * and revocation. Server strings are only ever inserted as text nodes.
 *
 * Sign-in modes live in api.js: "bearer" (active today, key in tab memory
 * only) and "session" (D10 client seam for the second slice).
 */
(function () {
  "use strict";

  var api = window.DashboardApi;
  var config = window.DASHBOARD_CONFIG || {};
  var transport = api.createTransport(config.authMode === "session" ? "session" : "bearer");


  var state = {
    authenticated: false,
    recentApps: null,
    booting: true,
    productName: null,
    caller: null,
    // D150: GET /api/v1/host/settings answers for a host key; null until it does.
    hostDefaulted: null,
    managementHost: null,
    // D152: the temporary LAN app base, set only while this page is on that LAN address.
    lanBase: null,
    // Set by the Releases tab while it is on screen: uploads a dropped set of files.
    dropUpload: null,
  };


  var mainEl = document.getElementById("app");
  var topbarEl = document.getElementById("topbar");
  var productEl = document.getElementById("product-name");
  var callerEl = document.getElementById("caller-summary");
  var logoutBtn = document.getElementById("logout-button");
  var toastsEl = document.getElementById("toasts");
  var modalRoot = document.getElementById("modal-root");

  // Views render asynchronously; label table cells whenever rows arrive.
  if (window.MutationObserver) {
    new MutationObserver(function () {
      labelTables(mainEl);
    }).observe(mainEl, { childList: true, subtree: true });
  }

  /* ---------- DOM helpers (text nodes only for server data) ---------- */

  function el(tag, attrs) {
    var node = document.createElement(tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (key) {
        var value = attrs[key];
        if (value === false || value === null || value === undefined) return;
        if (key === "class") node.className = value;
        else if (key === "text") node.textContent = value;
        else if (key.slice(0, 2) === "on") node.addEventListener(key.slice(2).toLowerCase(), value);
        else if (key === "dataset") Object.assign(node.dataset, value);
        else node.setAttribute(key, value === true ? "" : value);
      });
    }
    for (var i = 2; i < arguments.length; i++) {
      var child = arguments[i];
      if (child === null || child === undefined || child === false) continue;
      if (Array.isArray(child)) {
        child.forEach(function (c) {
          if (c !== null && c !== undefined && c !== false) {
            node.appendChild(c && c.nodeType ? c : document.createTextNode(String(c)));
          }
        });
      } else {
        node.appendChild(child && child.nodeType ? child : document.createTextNode(String(child)));
      }
    }
    return node;
  }

  var leaveApps = null;

  function replaceMain() {
    if (leaveApps) {
      leaveApps();
      leaveApps = null;
    }
    while (mainEl.firstChild) mainEl.removeChild(mainEl.firstChild);
    for (var i = 0; i < arguments.length; i++) {
      if (arguments[i]) mainEl.appendChild(arguments[i]);
    }
    mainEl.scrollTop = 0;
    window.scrollTo(0, 0);
  }

  function badge(text, kind) {
    return el("span", { class: "badge" + (kind ? " " + kind : "") }, text);
  }

  function titled(node, title) {
    node.title = title;
    return node;
  }

  var READY_HINT = "Starts automatically when opened.";

  function updateAppStatus(st, runtime, status) {
    var s = api.runtimeStatus(st);
    updateText(runtime, s.text);
    runtime.title = s.text === "ready" ? READY_HINT : "";
    runtime.classList.toggle("ok", s.kind === "ok");
    runtime.classList.toggle("bad", s.kind === "bad");
    updateText(status, s.detail);
  }

  function pendingReleasesLink(id, stagedCount) {
    return el("a", {
      class: "badge releases-pending",
      href: tabHref(id, "releases"),
      title: "Open Releases for " + id,
      "aria-label": stagedCount + " staged release" + (stagedCount === 1 ? "" : "s") + " pending for " + id,
    }, document.createTextNode(stagedCount + " staged"));
  }

  function pageHeader(title, lede, actions) {
    var titles = el("div", { class: "titles" }, el("h1", null, title), lede ? el("p", { class: "lede" }, lede) : null);
    return el("header", { class: "page-head" }, titles, actions && actions.length ? el("div", { class: "actions" }, actions) : null);
  }

  /* Tables collapse into stacked records on narrow screens; each cell carries
   * its column heading so the label can be shown beside the value. */
  function labelTables(root) {
    root.querySelectorAll(".table-wrap table").forEach(function (table) {
      var heads = Array.prototype.map.call(table.querySelectorAll("tr:has(th) > th"), function (th) {
        return th.textContent.trim();
      });
      if (!heads.length) return;
      Array.prototype.forEach.call(table.querySelectorAll("tr"), function (tr) {
        Array.prototype.forEach.call(tr.children, function (cell, i) {
          if (cell.tagName === "TD" && !cell.hasAttribute("data-label")) cell.setAttribute("data-label", heads[i] || "");
        });
      });
      makeSortable(table);
      if (table.keepSorted) table.keepSorted();
    });
  }

  /* ---------- Sortable tables ----------
   * Every table sorts by any of its columns when its header is clicked (and is
   * operable from the keyboard: Enter or Space). Each column's heading is
   * replaced by a button so the control is reachable without a mouse. Rows are
   * reordered in place by the pure api.sortRows, so no re-render, no request and
   * no selection changes: a sorted table keeps sorting itself as rows arrive
   * (the Apps poll, "Load older entries"). Clicking the sorted column again turns
   * the order around; clicking another column starts it smallest-first. */
  function sortArrow(dir) {
    return el("span", { class: "sort-arrow", "aria-hidden": "true" }, dir === "desc" ? "\u2193" : "\u2191");
  }

  /* The column's own rules from SORT_COLUMNS, keyed by the table's classes and the
     heading as it was before the heading became a button (`th.dataset.label`). */
  function columnSpec(table, th) {
    var index = Array.prototype.indexOf.call(th.parentNode.children, th);
    var rules = SORT_COLUMNS[table.className] || SORT_COLUMNS[""] || {};
    var spec = Object.assign({}, rules[th.dataset.label] || {}, { index: index });
    return spec;
  }

  /* A column whose heading is empty (the row's buttons) or whose cells are not
     comparable (the log tables: six labelled fields in one line) offers no order. */
  function sortableHead(th) {
    return !th.classList.contains("sort-blank") && th.textContent.trim() !== "" && !th.closest(".logs-table");
  }

  function makeSortable(table) {
    if (table.dataset.sortable) return;
    var label = table.getAttribute("aria-label") || "the table";
    var heads = Array.prototype.filter.call(table.querySelectorAll("th"), sortableHead);
    if (heads.length < 2) return;
    table.dataset.sortable = "1";
    if (!table.classList.contains("table")) table.classList.add("table");
    var state = { th: null, dir: "asc" };
    // Read from the heading itself: the column rules are keyed by the heading text.
    heads.forEach(function (th) {
      th.dataset.label = th.textContent.trim();
      if (th.getAttribute("title")) th.dataset.hint = th.getAttribute("title");
    });

    /* The current order, so new rows (a poll, "Load older entries") join a sorted
       table in their place instead of at the end. */
    function isOrdered() {
      return !!(state.th && table.querySelector("tbody"));
    }

    function apply(th, dir) {
      var tbody = table.querySelector("tbody");
      if (!tbody) return;
      state.th = th;
      state.dir = dir;
      var spec = columnSpec(table, th);
      var rows = Array.prototype.filter.call(tbody.children, function (tr) { return tr.tagName === "TR"; });
      /* A filler row ("No keys") is not a record: it stays below the sorted rows. */
      var records = rows.filter(function (tr) { return !tr.classList.contains("is-filler"); });
      var fillerRow = rows.filter(function (tr) { return tr.classList.contains("is-filler"); })[0] || null;
      api.sortRows(records, spec, dir).forEach(function (tr) { tbody.insertBefore(tr, fillerRow); });
      heads.forEach(function (head) {
        var on = head === th;
        head.setAttribute("aria-sort", on ? (dir === "asc" ? "ascending" : "descending") : "none");
        var button = head.querySelector("button");
        var arrow = button.querySelector(".sort-arrow");
        if (arrow) arrow.remove();
        if (on) button.appendChild(sortArrow(dir));
        var hint = head.dataset.hint;
        button.title = on
          ? "Sorted " + (dir === "asc" ? "smallest first" : "largest first") + "; click for the other order"
          : "Sort by " + head.dataset.label + (hint ? " · " + hint : "");
      });
    }

    heads.forEach(function (th) {
      var name = th.dataset.label;
      // The heading's own tooltip (e.g. "Sampled worker CPU…") stays reachable; the
      // accessible name says what the control does, and names its table, because
      // several pages show tables with identically named columns.
      var hint = th.getAttribute("title");
      var button = el("button", { type: "button", class: "th-sort", "aria-label": "Sort by " + name + " (" + label + ")" }, name);
      button.title = "Sort by " + name + (hint ? " · " + hint : "");
      while (th.firstChild) th.removeChild(th.firstChild);
      th.appendChild(button);
      button.addEventListener("click", function (event) {
        event.stopPropagation();
        // An app row navigates on any click outside its links and buttons.
        apply(th, state.th === th && state.dir === "asc" ? "desc" : "asc");
      });
    });
    // An already-sorted column keeps its order when new rows arrive.
    table.keepSorted = function () { if (isOrdered()) apply(state.th, state.dir); };
  }

  /* Which cells are not plain text. A heading absent from these rules sorts as
     text, case-insensitively, with an unknown value (a dash) always last. */
  var STATUS_ORDER = ["running", "ready", "starting", "stopping", "stopped", "failed", "undeployed", "disabled"];
  var HEALTH_ORDER = ["ok", "degraded", "start_failed"];

  var SORT_COLUMNS = {
    "app-list": {
      Status: { kind: "rank", order: STATUS_ORDER.concat(HEALTH_ORDER) },
      Mode: { kind: "rank", order: ["always-on", "on-demand", "disabled"] },
      Release: { kind: "version" },
      Releases: { kind: "number" },
      CPU: { kind: "number" },
      Memory: { kind: "number" },
      Data: { kind: "number" },
    },
    "table backup-table": {
      Created: { kind: "text" },
      Type: { kind: "rank", order: ["Manual", "Scheduled", "Deploy"] },
    },
    "table schedule-table": {
      "Backups retained": { kind: "number" },
      Enabled: { kind: "rank", order: ["Enabled", "Disabled"] },
      "Next run": { kind: "text" },
      "Last result": { kind: "rank", order: ["OK", "Skipped", "Failed", "Not run yet"] },
    },
    "keys-table": {
      Apps: { kind: "text" },
      "Create apps": { kind: "rank", order: ["no", "unlimited"] },
      "Delete Own Apps": { kind: "rank", order: ["no", "yes"] },
      Enabled: { kind: "rank", order: ["yes", "no"] },
    },
    "": {
      Version: { kind: "version" },
      PocketBase: { kind: "version" },
      Variables: { kind: "number" },
      Uploaded: { kind: "text" },
      Size: { kind: "number" },
      Kind: { kind: "rank", order: ["generated", "custom", "retained"] },
      Secret: { kind: "rank", order: ["false", "true"] },
    },
    "limits-table": {
      Kind: { kind: "rank", order: ["hard", "warn", "unsupported"] },
    },
  };

  function alertBox(kind, title, body) {
    var children = [];
    if (title) children.push(el("strong", null, title));
    if (body) children.push(el("div", null, body));
    return el("div", { class: "alert " + kind, role: kind === "error" ? "alert" : "status" }, children);
  }

  function detailsPre(value) {
    var text = JSON.stringify(value, null, 2);
    var pre = el("pre", null, text);
    var copyBtn = el("button", { type: "button", class: "button small" }, "Copy");
    copyBtn.setAttribute("aria-label", "Copy JSON");
    copyBtn.addEventListener("click", async function () {
      try {
        if (!navigator.clipboard || !navigator.clipboard.writeText) throw new Error("clipboard unavailable");
        await navigator.clipboard.writeText(text);
      } catch (err) {
        /* No Clipboard API (e.g. an insecure origin): select the JSON and copy
           the selection, leaving it selected if even that fails. */
        var range = document.createRange();
        range.selectNodeContents(pre);
        var selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        var copied = false;
        try { copied = document.execCommand("copy"); } catch (ignored) { copied = false; }
        if (!copied) {
          toast("error", "Copy failed — the JSON is selected; copy it manually.");
          return;
        }
      }
      toast("success", "Copied.");
    });
    return el("div", { class: "details-box" }, pre, el("div", { class: "details-copy" }, copyBtn));
  }

  /* Copy one block of text, the Details box's way: the Clipboard API where the
     page is a secure context, else select a hidden block and execCommand-copy it.
     Returns true when something was copied. */
  async function copyToClipboard(text, fallbackNode) {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(text);
        return true;
      }
    } catch (err) {
      /* fall through to the selection path */
    }
    try {
      if (fallbackNode instanceof HTMLInputElement) {
        fallbackNode.select();
        return document.execCommand("copy");
      }
      var range = document.createRange();
      range.selectNodeContents(fallbackNode);
      var selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      return document.execCommand("copy");
    } catch (ignored) {
      return false;
    }
  }

  function errorAlert(err) {
    var wrap = el("div", { class: "alert error", role: "alert" });
    wrap.appendChild(
      el("strong", null, api.messageOf(err))
    );
    if (err && err.details && err.code === "restart_failed" && err.details.committed) {
      wrap.appendChild(
        el("div", null, "The settings were saved; only the restart failed. Fix the cause and save again.")
      );
    }
    if (err && err.details) wrap.appendChild(detailsPre(err.details));
    if (err && err.state) {
      wrap.appendChild(el("div", { class: "small muted" }, "Current app state:"));
      wrap.appendChild(detailsPre(err.state));
    }
    return wrap;
  }

  function toast(kind, text) {
    var close = el("button", { type: "button", class: "toast-close", "aria-label": "Hide notice" }, "×");
    var node = el("div", { class: "toast " + kind }, el("span", { class: "toast-text" }, text), close);
    close.addEventListener("click", function () { node.remove(); });
    // Cap the stack so a burst of confirmations cannot bury the page.
    while (toastsEl.children.length > 2) toastsEl.removeChild(toastsEl.firstChild);
    toastsEl.appendChild(node);
    setTimeout(function () {
      if (node.parentNode) node.parentNode.removeChild(node);
    }, 6000);
    return node;
  }

  function setBusy(button, busy, busyText) {
    if (!button) return;
    if (busy) {
      if (!button.dataset.label) button.dataset.label = button.textContent;
      button.disabled = true;
      if (busyText) button.textContent = busyText;
    } else {
      button.disabled = false;
      if (button.dataset.label) button.textContent = button.dataset.label;
    }
  }

  function field(labelText, control, hintText) {
    var label = el("label", { class: "field" }, labelText);
    label.appendChild(control);
    if (hintText) label.appendChild(el("span", { class: "hint" }, hintText));
    return label;
  }

  /* A labelled button group. Not a <label>: clicking a label's text would pick the
   * group's first option. The group is named for assistive tech instead. */
  function choiceField(labelText, control, hintText) {
    (control.labelTarget || control).setAttribute("aria-label", labelText);
    var block = el("div", { class: "field-block" }, el("span", { class: "field-label" }, labelText), control);
    if (hintText) block.appendChild(el("span", { class: "hint" }, hintText));
    return block;
  }

  // Byte-valued host settings are stored in bytes but entered as whole MiB. The
  // input shows MiB, a note beside it shows the exact stored value, and the patch
  // converts back.
  var BYTES_PER_MIB = 1024 * 1024;

  function toMibString(bytes) {
    var n = Number(bytes);
    if (!isFinite(n)) return "0";
    return n % BYTES_PER_MIB === 0 ? String(n / BYTES_PER_MIB) : String(Math.round(n / BYTES_PER_MIB));
  }

  // Editing is in whole MiB and saving rounds. A stored value that is not a
  // whole MiB therefore gets a short note, so the change is visible before the
  // save rather than silent.
  function mibNote(bytes) {
    var n = Number(bytes);
    if (!isFinite(n) || n % BYTES_PER_MIB === 0) return null;
    return "Stored as " + n + " bytes; saving rounds to the nearest MiB.";
  }

  // D58: release notes are plain text, written once with the upload.
  var NOTES_HINT = "Plain text, shown beside the version; it cannot be edited after upload.";
  var NOTES_PREVIEW = 160;

  function textInput(opts) {
    opts = opts || {};
    var input = el("input", {
      type: opts.type || "text",
      autocomplete: opts.autocomplete || "off",
      spellcheck: "false",
    });
    if (opts.placeholder) input.placeholder = opts.placeholder;
    if (opts.value !== undefined && opts.value !== null) input.value = opts.value;
    if (opts.pattern) input.setAttribute("pattern", opts.pattern);
    if (opts.minlength) input.setAttribute("minlength", String(opts.minlength));
    if (opts.maxlength) input.setAttribute("maxlength", String(opts.maxlength));
    if (opts.required) input.required = true;
    if (opts.id) input.id = opts.id;
    if (opts.oninput) input.addEventListener("input", opts.oninput);
    if (opts.onchange) input.addEventListener("change", opts.onchange);
    return input;
  }

  function selectInput(options, current, onchange) {
    var select = el("select", null);
    options.forEach(function (opt) {
      var option = el("option", { value: opt.value }, opt.label);
      if (opt.value === current) option.selected = true;
      select.appendChild(option);
    });
    if (onchange) select.addEventListener("change", onchange);
    return select;
  }

  /* A short, fixed set of options reads better as one row of buttons than as a
   * dropdown: every choice is visible and one click away. Real radios underneath
   * (keyboard arrows, labels, form state); the group mirrors a <select>'s
   * `value`, `disabled` and bubbling "change" so callers treat it as one. */
  var choiceSeq = 0;
  function choiceInput(options, current, onchange) {
    var name = "choice-" + (++choiceSeq);
    var group = el("div", { class: "segmented", role: "radiogroup" });
    var radios = options.map(function (opt) {
      var radio = el("input", { type: "radio", name: name, value: opt.value });
      if (opt.value === current) radio.checked = true;
      group.appendChild(el("label", { class: "segment", title: opt.title || null }, radio, el("span", null, opt.label)));
      return radio;
    });
    if (!radios.some(function (r) { return r.checked; }) && radios.length) radios[0].checked = true;
    Object.defineProperty(group, "value", {
      get: function () {
        var on = radios.filter(function (r) { return r.checked; })[0];
        return on ? on.value : "";
      },
      set: function (v) { radios.forEach(function (r) { r.checked = r.value === String(v); }); },
    });
    Object.defineProperty(group, "disabled", {
      get: function () { return group.classList.contains("is-disabled"); },
      set: function (v) {
        group.classList.toggle("is-disabled", !!v);
        radios.forEach(function (r) { r.disabled = !!v; });
      },
    });
    if (onchange) group.addEventListener("change", onchange);
    return group;
  }

  /* An on/off setting is a switch. `value` reads "on"/"off" so it slots in where a
   * two-option on/off select used to be. */
  function switchInput(checked, valueMode) {
    var input = el("input", { type: "checkbox", role: "switch", class: "switch" });
    input.checked = !!checked;
    if (valueMode) {
      Object.defineProperty(input, "value", {
        get: function () { return input.checked ? "on" : "off"; },
        set: function (v) { input.checked = String(v) === "on"; },
      });
    }
    return input;
  }

  /* A byte limit as a number box and a unit picker; blank is unlimited. `value`
   * is the stored string until the user touches the control. */
  function sizeInput(stored, name) {
    var parts = api.splitBytes(stored);
    var amount = textInput({ type: "number", value: parts.amount, placeholder: "Unlimited" });
    amount.min = "0";
    amount.step = "any";
    var unit = el("select", { "aria-label": name + " unit" }, ["MiB", "GiB", "TiB"].map(function (u) { return el("option", { value: u }, u); }));
    unit.value = parts.unit;
    var wrap = el("div", { class: "size-input" }, amount, unit);
    var touched = false;
    wrap.addEventListener("input", function () { touched = true; });
    wrap.addEventListener("change", function () { touched = true; });
    Object.defineProperty(wrap, "value", {
      get: function () {
        if (!touched) return stored;
        return amount.validity.badInput ? "invalid" : api.joinBytes(amount.value, unit.value);
      },
    });
    wrap.labelTarget = amount;
    return wrap;
  }

  /* The memory limit as a slider in 64 MiB steps up to the host's memory, with
   * Unlimited at the far right. The fill is drawn with SVG attributes because the
   * CSP refuses inline styles. Without a known total it is a sizeInput. */
  function memoryInput(stored, total, name) {
    var step = 64 * 1048576;
    var steps = Math.floor(Math.min(total || 0, 1099511627776) / step);
    if (steps < 2) return sizeInput(stored, name);
    var bytes = Number(stored) || 0;
    var range = el("input", { type: "range", min: "1", max: String(steps + 1), step: "1" });
    range.value = String(bytes ? Math.max(1, Math.min(steps, Math.round(bytes / step))) : steps + 1);
    var ns = "http://www.w3.org/2000/svg";
    var svg = document.createElementNS(ns, "svg");
    svg.setAttribute("aria-hidden", "true");
    var bars = ["limit-rail", "limit-fill"].map(function (cls) {
      var rect = document.createElementNS(ns, "rect");
      rect.setAttribute("class", cls);
      rect.setAttribute("width", "100%");
      rect.setAttribute("height", "100%");
      rect.setAttribute("rx", "4");
      svg.appendChild(rect);
      return rect;
    });
    var readout = el("output", { class: "limit-readout" });
    var touched = false;
    function current() {
      var pos = Number(range.value);
      return pos > steps ? "unlimited" : String(pos * step);
    }
    function paint() {
      var shown = touched ? current() : String(bytes || "unlimited");
      var text = shown === "unlimited" ? "Unlimited" : api.formatBytes(Number(shown));
      readout.textContent = text;
      range.setAttribute("aria-valuetext", text);
      bars[1].setAttribute("width", ((Number(range.value) - 1) / steps) * 100 + "%");
    }
    range.addEventListener("input", function () { touched = true; paint(); });
    paint();
    var wrap = el("div", { class: "limit-slider" },
      readout,
      el("div", { class: "limit-track" }, svg, range),
      el("div", { class: "limit-ends" }, el("span", null, "64 MiB"), el("span", null, "Host has " + api.formatBytes(total))));
    Object.defineProperty(wrap, "value", { get: function () { return touched ? current() : stored; } });
    wrap.labelTarget = range;
    return wrap;
  }

  // One row of a settings table: name | value | details. Each control carries the
  // row's name as its aria-label, since the name cell is not a <label>. The host
  // settings page and an app's platform settings share this so they cannot drift.
  function settingRow(name, control, unit, details, note, ariaName) {
    (control.labelTarget || control).setAttribute("aria-label", ariaName || name);
    var value = el("div", { class: "host-value" }, control);
    if (unit) value.appendChild(el("span", { class: "host-unit" }, unit));
    if (note) value.appendChild(el("span", { class: "host-note" }, note));
    return el("tr", null,
      el("td", { class: "host-var" }, el("strong", null, name)),
      el("td", null, value),
      el("td", { class: "small host-details" }, details));
  }

  function downloadBlob(blob, filename) {
    var url = URL.createObjectURL(blob);
    var a = el("a", { href: url, download: filename });
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(function () {
      URL.revokeObjectURL(url);
    }, 1000);
  }

  function kvList(pairs) {
    var dl = el("dl", { class: "kv" });
    pairs.forEach(function (pair) {
      var wrap = el("div", null);
      wrap.appendChild(el("dt", null, pair[0]));
      var dd = el("dd", null);
      var value = pair[1];
      if (value && value.nodeType) dd.appendChild(value);
      else dd.textContent = value === null || value === undefined || value === "" ? "—" : String(value);
      wrap.appendChild(dd);
      dl.appendChild(wrap);
    });
    return dl;
  }

  /* ---------- Modal ---------- */

  function closeModal() {
    while (modalRoot.firstChild) modalRoot.removeChild(modalRoot.firstChild);
    document.removeEventListener("keydown", modalEscape, true);
    if (modalKeyGuard) { document.removeEventListener("keydown", modalKeyGuard, true); modalKeyGuard = null; }
  }

  /* A form dialog's own Escape listener (see formDialog), removed whenever the modal
   * root is cleared so a programmatic close cannot leave it behind. */
  var modalKeyGuard = null;

  function modalEscape(event) {
    if (event.key !== "Escape") return;
    var cancel = modalRoot.querySelector("[data-confirm-cancel]");
    if (cancel) { cancel.click(); return; }
    if (modalKeyGuard) return; // the form dialog owns Escape (see formDialog)
    closeModal();
  }

  /* The controls a form dialog owns and a snapshot of their opening values, so
   * Cancel, Esc and a click on the dim backdrop can tell whether the operator has
   * typed anything yet (api.controlSnapshot / api.controlsDirty do the comparing). */
  function formControlState(root) {
    var controls = Array.prototype.slice.call(root.querySelectorAll("input, select, textarea"));
    var baseline = controls.map(function (c) {
      var descriptor = { type: c.type, tagName: c.tagName, checked: c.checked, value: c.value };
      if (c.tagName === "SELECT") descriptor.selectedValues = Array.prototype.map.call(c.options, function (o) { return o.selected; });
      return api.controlSnapshot(descriptor);
    });
    return { controls: controls, baseline: baseline };
  }

  function formDialogDirty(state) {
    var descriptors = state.controls.map(function (c) {
      var d = { type: c.type, tagName: c.tagName, checked: c.checked, value: c.value, disabled: c.disabled };
      if (c.tagName === "SELECT") d.selectedValues = Array.prototype.map.call(c.options, function (o) { return o.selected; });
      return d;
    });
    return api.controlsDirty(descriptors, state.baseline);
  }

  /* Ask before discarding what the operator typed. The form dialog's backdrop is
   * detached while the prompt is up (only one dialog in the modal root at a time)
   * and the prompt removes itself first, so `onDiscard(false)` can simply re-append
   * the form; `onDiscard(true)` throws the edits away. */
  function guardDiscard(title, formBackdrop, onDiscard) {
    var keepBtn = el("button", { type: "button", class: "button", "data-confirm-cancel": true }, "Keep editing");
    var discardBtn = el("button", { type: "button", class: "button danger" }, "Discard changes");
    var modal = el("div", { class: "modal", role: "dialog", "aria-modal": "true" });
    modal.appendChild(el("h2", null, "Discard your changes?"));
    modal.appendChild(el("p", null, "What you entered in “" + title + "” has not been saved."));
    modal.appendChild(el("div", { class: "modal-actions" }, keepBtn, discardBtn));
    var backdrop = el("div", { class: "modal-backdrop" }, modal);
    function answer(discard) {
      backdrop.remove();
      onDiscard(discard);
    }
    backdrop.addEventListener("click", function (event) { if (event.target === backdrop) answer(false); });
    keepBtn.addEventListener("click", function () { answer(false); });
    discardBtn.addEventListener("click", function () { answer(true); });
    if (formBackdrop && formBackdrop.parentNode) formBackdrop.parentNode.removeChild(formBackdrop);
    modalRoot.appendChild(backdrop);
    keepBtn.focus();
  }

  /* Confirm dialog. `action` (async) runs on confirm; a thrown error is shown
   * inside the dialog and it stays open. Resolves true only when action ran. */
  function confirmDialog(opts) {
    return new Promise(function (resolve) {
      closeModal();
      var errorSlot = el("div", null);
      var cancelBtn = el("button", { type: "button", class: "button", "data-confirm-cancel": true }, opts.cancelLabel || "Cancel");
      var confirmBtn = el(
        "button",
        { type: "button", class: "button " + (opts.danger ? "danger" : "primary") },
        opts.confirmLabel || "Confirm"
      );
      var modal = el("div", { class: "modal", role: "dialog", "aria-modal": "true" });
      modal.appendChild(el("h2", null, opts.title));
      if (opts.body) {
        modal.appendChild(opts.body && opts.body.nodeType ? opts.body : el("p", null, String(opts.body)));
      }
      if (opts.fields) modal.appendChild(opts.fields);
      modal.appendChild(errorSlot);
      var actions = el("div", { class: "modal-actions" }, cancelBtn, confirmBtn);
      modal.appendChild(actions);
      var backdrop = el("div", { class: "modal-backdrop" }, modal);
      backdrop.addEventListener("click", function (event) {
        if (event.target === backdrop) cancelBtn.click();
      });
      cancelBtn.addEventListener("click", function () {
        closeModal();
        resolve(false);
      });
      document.addEventListener("keydown", modalEscape, true);
      confirmBtn.addEventListener("click", async function () {
        setBusy(confirmBtn, true, "Working…");
        setBusy(cancelBtn, true);
        while (errorSlot.firstChild) errorSlot.removeChild(errorSlot.firstChild);
        try {
          if (opts.action) await opts.action();
          if (backdrop.isConnected) closeModal();
          resolve(true);
        } catch (err) {
          errorSlot.appendChild(errorAlert(err));
          setBusy(confirmBtn, false);
          setBusy(cancelBtn, false);
        }
      });
      modalRoot.appendChild(backdrop);
      cancelBtn.focus();
    });
  }

  /* ---------- Session / shell ---------- */

  transport.onUnauthorized = function () {
    if (!state.authenticated) return;
    state.authenticated = false;
    state.caller = null;
    updateShell();
    replaceMain();
    renderLogin(
      transport.mode === "session"
        ? "Your session ended (it timed out, was signed out elsewhere, or its key was revoked or expired). Sign in again."
        : "Your sign-in is no longer valid (it expired or was revoked). Sign in again."
    );
  };

  /* A failed request that ended the session has already sent the page back to login.
   * The view that caught the error must not paint it over the login page. */
  function isSignedOut() {
    return !state.authenticated && !api.hasIdentity(transport);
  }

  function updateShell() {
    topbarEl.hidden = !state.authenticated;
    if (state.productName) {
      productEl.textContent = state.productName;
      document.title = state.productName + " — management dashboard";
    }
    if (state.authenticated && state.caller) {
      var expires = state.caller.expires_at;
      callerEl.textContent = "Signed in" + (expires ? " · expires " + api.formatDateTime(expires) : "");
      callerEl.title = "Key ID " + state.caller.key_id + " · via " + (state.caller.via || transport.mode);
    } else {
      callerEl.textContent = "";
      callerEl.title = "";
    }
    document.querySelectorAll("[data-nav]").forEach(function (link) {
      link.removeAttribute("aria-current");
    });
  }

  /* D71: only a host caller may create a human PocketBase superuser. The server enforces
   * it (/apps/{id}/superusers is host-scope only); this hides the action for everyone else
   * instead of offering a button that can only fail. The rule itself lives in api.js so it
   * is unit-tested. */
  function isHostCaller() {
    return api.isHostCaller({ caller: state.caller });
  }

  /* App URLs, on the name the app answers to, using the scheme this dashboard was
   * loaded with. Nothing is proxied: these are plain links, opened in a new window. A
   * plain-HTTP trial serves apps on the dashboard's own port, so that port is kept; an
   * HTTPS proxy answers for apps on the standard one. */
  function appUrl(hostname) {
    hostname = shownHost(hostname);
    if (location.protocol !== "http:") return "https://" + hostname + "/";
    return "http://" + hostname + (location.port ? ":" + location.port : "") + "/";
  }

  /* D152: on a LAN address, `<id>.localhost` names are shown and linked under the LAN base.
   * Stored names are not changed. */
  function shownHost(hostname) {
    return state.lanBase ? String(hostname).replace(/^([^.]+)\.localhost$/, "$1." + state.lanBase) : hostname;
  }

  function appHostnameLink(hostname, className) {
    return el("a", {
      href: appUrl(hostname), target: "_blank", rel: "noopener noreferrer",
      class: className || "app-url",
    }, shownHost(hostname));
  }

  /* The explicit way into a running app, beside the management links. */
  function openAppLink(id, className) {
    return el("a", {
      class: "button " + className, target: "_blank", rel: "noopener noreferrer",
      "aria-label": "Open app " + id,
    }, "Open app ↗");
  }

  /* D110: an app without managed access keeps its sections on screen with their controls
   * disabled and this one linked note. A missing field (older server) counts as on. */
  function productLabel() { return state.productName || "the platform"; }
  function managedAccessOff(app) { return !!app && app.managed_access === false; }
  function managedAccessNote(app) {
    return el("p", { class: "muted small managed-access-note" },
      "Enable managed access in ",
      el("a", { href: tabHref(app.id, "settings") }, "App Settings"),
      " to manage users and email from " + productLabel() + ".");
  }

  /* D76: Open PocketBase Admin. A tab is opened synchronously (a popup blocker only
   * allows that inside the click), then pointed at the one-time grant path the server
   * mints; the grant opens the app's own /_/ on its hostname. The password prompt is
   * still PocketBase's. The code is only ever in this one navigation. */
  async function openAdmin(app) {
    var win = window.open("", "_blank");
    if (!win) {
      toast("error", "The browser blocked the new tab. Allow pop-ups for this site and try again.");
      return;
    }
    try {
      var grant = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/admin-access", { method: "POST", body: {} });
      win.opener = null;
      win.location.replace(appUrl(app.hostname).replace(/\/$/, "") + grant.path);
    } catch (err) {
      win.close();
      toast("error", "Could not open the PocketBase admin: " + api.messageOf(err));
    }
  }

  function adminButton(app, label, className, children) {
    var button = el("button", { type: "button", class: className, title: label, "aria-label": label }, children);
    if (managedAccessOff(app)) {
      button.disabled = true;
      button.title = "Enable managed access in App Settings to use one-click admin.";
    }
    button.addEventListener("click", function () { openAdmin(app); });
    return button;
  }

  /* Start/Stop run immediately, shared by the apps-table toggle and the detail
   * top bar. D53 keeps them transient: the mode, the active release and every
   * setting stay as they are, the next request or Start reverses a Stop, and
   * api.lifecycleActions() already disables the button with its reason when the
   * action cannot run. Nothing is lost by skipping a prompt here, so this is a
   * single click; dialogs stay for the irreversible actions (delete, restore,
   * restart, mode and settings changes). A failure is reported as it would be
   * from any other action. `onSuccess(result)` runs only after the call works. */
  async function runLifecycleAction(appId, action, onSuccess) {
    var name = action.charAt(0).toUpperCase() + action.slice(1);
    try {
      var result = await transport.request("/api/v1/apps/" + encodeURIComponent(appId) + "/" + action, { method: "POST", body: {} });
      onSuccess(result);
    } catch (err) {
      toast("error", name + " failed: " + api.messageOf(err));
    }
  }

  function markNav(view) {
    document.querySelectorAll("[data-nav]").forEach(function (link) {
      var nav = link.getAttribute("data-nav");
      var active = nav === view || (nav === "apps" && view === "app");
      if (active) link.setAttribute("aria-current", "page");
      else link.removeAttribute("aria-current");
    });
    renderHostBanner();
    loadHostBanner();
  }

  /* D150: the server's address is operator environment only, so a host running on the
     D139 default is worth a banner on every view. It comes from the settings API
     (host callers only) and is not dismissible: nothing in the UI can change it. */
  async function loadHostBanner() {
    if (!state.authenticated || state.hostDefaulted !== null) return;
    try {
      var settings = await transport.request("/api/v1/host/settings");
      if (!state.authenticated) return;
      state.hostDefaulted = !!settings.management_host_defaulted;
      state.managementHost = settings.management_host || null;
      var here = /^\d+\.\d+\.\d+\.\d+$/.test(location.hostname) ? location.hostname.replace(/\./g, "-") + ".sslip.io" : null;
      state.lanBase = here && settings.lan_base === here ? here : null;
    } catch (err) {
      return; // a failed read (e.g. an app key) leaves no banner
    }
    renderHostBanner();
    // Views drawn before the answer arrived still show the `.localhost` names.
    if (state.lanBase) renderRoute();
  }

  function renderHostBanner() {
    var slot = document.getElementById("host-banner");
    if (!slot) return;
    while (slot.firstChild) slot.removeChild(slot.firstChild);
    if (!state.authenticated || !state.hostDefaulted) return;
    var port = location.port ? ":" + location.port : "";
    var docs = el("a", { href: config.installDocs, target: "_blank", rel: "noopener noreferrer" }, "Setup guide");
    var text = state.lanBase
      ? "This is a trial on your local network. Apps get temporary plain-HTTP addresses like " + appUrl("app1.localhost") + ", so use it only on a network you trust. Those addresses need sslip.io DNS; if an app link doesn't open, your router is probably blocking it. "
      : "This is a trial on this computer: app links end in .localhost and open only here. From another device on your network, open http://<server IP>" + port + ". ";
    slot.appendChild(alertBox(state.lanBase ? "info" : "warning", state.lanBase ? "Trial on your network" : "Trial on this computer",
      el("span", null, text + "For a real website, set BASE_DOMAIN and put HTTPS in front: ", docs)));
  }

  /* D84: the image's PocketBase catalogue (oldest first) and the default for new apps. */
  function rememberRuntimes(info) {
    if (info && Array.isArray(info.pocketbase_versions)) {
      state.pocketbaseVersions = info.pocketbase_versions;
      state.pocketbaseDefault = info.pocketbase_version;
    }
  }

  function enterAuthenticated(info) {
    api.setTimeZone(info && info.timezone);
    state.authenticated = true;
    state.caller = transport.caller;
    if (info && info.product) {
      state.productName = info.product;
    }
    rememberRuntimes(info);
    updateShell();
  }

  async function signOut(retry) {
    var failed = false;
    try {
      // A failed DELETE clears the in-memory CSRF token. Recover it from
      // the cookie on retry. A lost response may mean logout already won.
      if (!retry || await transport.restore()) await transport.logout();
    } catch (e) {
      failed = true;
      transport.clear();
    }
    state.authenticated = false;
    state.caller = null;
    state.hostDefaulted = null;
    state.managementHost = null;
    state.lanBase = null;
    updateShell();
    // Avoid a hashchange rerender that would immediately erase a logout warning.
    if (location.hash !== "#/apps" && location.hash !== "") history.replaceState(null, "", "#/apps");
    renderLogin(failed ? "Sign-out could not be confirmed. Your browser session may still be active." : "Signed out.", failed);
  }

  logoutBtn.addEventListener("click", function () {
    setBusy(logoutBtn, true, "Signing out…");
    signOut(false).then(function () {
      setBusy(logoutBtn, false);
    });
  });

  /* ---------- Login ---------- */

  // D117: the stacked logo already carries the wordmark; the dark source follows the
  // same prefers-color-scheme the stylesheet uses.
  function brandLogo(name) {
    var dark = el("source", { media: "(prefers-color-scheme: dark)", srcset: "/assets/brand/stacked-dark.svg" });
    var img = el("img", { src: "/assets/brand/stacked-light.svg", alt: name || "Management", width: "640", height: "268" });
    return el("picture", { class: "login-logo" }, dark, img);
  }

  function renderLogin(message, retryLogout) {
    state.recentApps = null;
    closeModal();
    markNav("");
    var wrap = el("div", { class: "login-wrap" });
    var card = el("div", { class: "card agent-entry" });
    card.appendChild(
      brandLogo(state.productName)
    );
    card.appendChild(el("h1", null, "Sign in"));
    var errorSlot = el("div", null);
    if (message) errorSlot.appendChild(alertBox("warning", null, message));
    var keyInput = textInput({ type: "password", autocomplete: "off", placeholder: "Paste your management key" });
    keyInput.setAttribute("aria-label", "Management key");
    var submitBtn = el("button", { type: "submit", class: "button primary" }, "Sign in");
    if (retryLogout) {
      var retry = el("button", { type: "button", class: "button small" }, "Retry sign-out");
      retry.addEventListener("click", function () {
        setBusy(retry, true, "Signing out…");
        submitBtn.disabled = true;
        signOut(true);
      });
      errorSlot.firstChild.appendChild(retry);
    }
    var form = el("form", null, field("Management key", keyInput), submitBtn);
    form.addEventListener("submit", async function (event) {
      event.preventDefault();
      while (errorSlot.firstChild) errorSlot.removeChild(errorSlot.firstChild);
      setBusy(submitBtn, true, "Signing in…");
      var candidate = keyInput.value;
      keyInput.value = "";
      try {
        var info = await transport.login(candidate);
        enterAuthenticated(info);
        if (!location.hash || location.hash === "#/") history.replaceState(null, "", "#/apps");
        renderRoute();
      } catch (err) {
        errorSlot.appendChild(errorAlert(err));
        if (err && err.code === "not_bootstrapped") {
          errorSlot.appendChild(
            el("p", { class: "small" }, "There is no management key yet. Set MANAGEMENT_KEY and restart.")
          );
        }
        keyInput.focus();
      } finally {
        setBusy(submitBtn, false);
      }
    });
    card.appendChild(errorSlot);
    card.appendChild(form);
    card.appendChild(el("p", { class: "small muted login-note" },
      "Your management key is in the Compose file or .env you started " + productLabel() + " with. ",
      "If you didn't set one, run ", el("code", null, "docker compose logs"), " and the key is printed there."));
    wrap.appendChild(card);
    replaceMain(wrap);
    keyInput.focus();
  }

  /* ---------- Apps home ---------- */

  var APP_REFRESH_MS = 5000;

  function renderApps() {
    markNav("apps");
    var page = el("div", { class: "apps-page" });
    var importBtn = el("button", { type: "button", class: "button" }, "Import app");
    var newAppBtn = el("button", { type: "button", class: "button primary" }, "New app");
    page.appendChild(pageHeader("Apps", null));
    var statusSlot = el("div", null);
    var alertSlot = el("div", null);
    page.appendChild(alertSlot);
    page.appendChild(statusSlot);

    var searchInput = textInput({ type: "search", placeholder: "Filter by ID or hostname…" });
    searchInput.setAttribute("aria-label", "Filter apps");
    var refreshBtn = el("button", { type: "button", class: "button" }, "Refresh");
    var countEl = el("span", { class: "small muted count" });
    var liveNote = el("span", { class: "small muted live-note", role: "status" });
    var toolbar = el("div", { class: "toolbar" }, searchInput, refreshBtn, liveNote, countEl, importBtn, newAppBtn);
    page.appendChild(toolbar);

    var columns = ["App", "Status", "Mode", "Release", "Releases", "CPU", "Memory", "Data", "Actions"];
    var heads = columns.map(function (label) {
      var hint = { CPU: "Worker CPU use as a moving average over the last ~30 s. 100% equals one logical core.", Memory: "Worker resident memory (RSS).", Data: "Last sampled size of PocketBase data." }[label];
      // The last column is buttons only: there is nothing to sort by.
      return el("th", { scope: "col", role: "columnheader", title: hint, class: label === "Actions" ? "sort-blank" : null }, label);
    });
    var tbody = el("tbody", { role: "rowgroup" });
    var table = el("div", { class: "app-list", hidden: true }, el("table", { "aria-label": "Apps", role: "table" },
      el("thead", { role: "rowgroup" }, el("tr", { role: "row" }, heads)), tbody));
    makeSortable(table.firstChild);
    var empty = el("p", { class: "muted app-list-empty" }, "Loading apps…");
    var welcome = buildWelcome(function () { refreshApps(false); });
    welcome.hidden = true;
    page.appendChild(table);
    page.appendChild(empty);
    page.appendChild(welcome);
    newAppBtn.addEventListener("click", function () {
      openCreateAppDialog(function () { refreshApps(false); });
    });
    importBtn.addEventListener("click", function () { openImportDialog(); });
    replaceMain(page);

    var rows = new Map();
    var loaded = false;
    var floorRequested = false;
    var controller = null;
    var timer;

    function applyFilter() {
      var q = searchInput.value.trim().toLowerCase();
      var matches = 0;
      rows.forEach(function (row) {
        var shown = !q || row.app.id.toLowerCase().includes(q) || row.app.hostnames.some(function (h) {
          return h.hostname.toLowerCase().includes(q);
        });
        row.node.hidden = !shown;
        if (shown) matches++;
      });
      updateText(countEl, loaded ? (q ? matches + " of " : "") + rows.size + (rows.size === 1 ? " app" : " apps") : "");
      table.hidden = !matches;
      var none = loaded && !rows.size;
      welcome.hidden = !none;
      toolbar.hidden = none;
      empty.hidden = !loaded || none || matches > 0;
      updateText(empty, "No apps match the filter.");
    }

    function updateRows(apps, fresh) {
      var next = new Map();
      apps.forEach(function (app) {
        var row = rows.get(app.id) || buildAppRow(app.id, function () { refreshApps(false); });
        row.update(app, fresh);
        next.set(app.id, row);
      });
      rows.forEach(function (row, id) { if (!next.has(id)) row.node.remove(); });
      var current = tbody.firstElementChild;
      next.forEach(function (row) {
        if (row.node === current) current = current.nextElementSibling;
        else tbody.insertBefore(row.node, current);
      });
      rows = next;
      loaded = true;
      /* Rows arrive in the API's order on every poll; keep the operator's sort. */
      if (table.firstChild.keepSorted) table.firstChild.keepSorted();
      applyFilter();
    }

    function canRefresh() {
      return state.authenticated && page.isConnected && document.visibilityState === "visible"
        && api.parseRoute(location.hash).view === "apps";
    }

    function cancelRefresh() {
      clearTimeout(timer);
      if (controller) controller.abort();
      controller = null;
      setBusy(refreshBtn, false);
    }

    async function refreshApps(passive) {
      if (!canRefresh()) return;
      if (!floorRequested) {
        floorRequested = true;
        checkStorageFloor();
      }
      cancelRefresh();
      var request = new AbortController();
      controller = request;
      var deadline = setTimeout(function () { request.abort(); }, 10000);
      if (!passive) {
        setBusy(refreshBtn, true, "Loading…");
        alertSlot.replaceChildren();
      }
      try {
        var body = await transport.request("/api/v1/apps", {
          headers: passive ? { "X-Session-Activity": "passive" } : undefined,
          signal: request.signal,
          cache: "no-store",
        });
        if (controller !== request || request.signal.aborted || !canRefresh()) return;
        updateRows(body.apps, true);
        state.recentApps = { apps: body.apps, at: performance.now() };
        alertSlot.replaceChildren();
        updateText(liveNote, rows.size ? "Live usage" : "");
      } catch (err) {
        if (controller !== request || isSignedOut()) return;
        if (request.signal.aborted) {
          if (!canRefresh()) return;
          rows.forEach(function (row) { row.update(row.app, false); });
          updateText(liveNote, "Live usage unavailable");
          if (!loaded) updateText(empty, "Could not load apps.");
          if (!passive) alertSlot.appendChild(alertBox("error", null, "The apps list took too long to load. Try Refresh."));
          return;
        }
        if (!canRefresh()) return;
        rows.forEach(function (row) { row.update(row.app, false); });
        updateText(liveNote, "Live usage unavailable");
        if (!loaded) updateText(empty, "Could not load apps.");
        if (!passive) alertSlot.appendChild(errorAlert(err));
      } finally {
        clearTimeout(deadline);
        if (controller === request) {
          controller = null;
          setBusy(refreshBtn, false);
          if (canRefresh()) timer = setTimeout(function () { refreshApps(true); }, APP_REFRESH_MS);
        }
      }
    }

    function visibilityChanged() {
      if (canRefresh()) refreshApps(true);
      else cancelRefresh();
    }

    function restorePage(event) {
      if (event.persisted) visibilityChanged();
    }

    refreshBtn.addEventListener("click", function () { refreshApps(false); });
    searchInput.addEventListener("input", function () { if (loaded) applyFilter(); });
    document.addEventListener("visibilitychange", visibilityChanged);
    window.addEventListener("pagehide", cancelRefresh);
    window.addEventListener("pageshow", restorePage);
    leaveApps = function () {
      cancelRefresh();
      document.removeEventListener("visibilitychange", visibilityChanged);
      window.removeEventListener("pagehide", cancelRefresh);
      window.removeEventListener("pageshow", restorePage);
    };

    /* No summary strip on this page (the Host page carries those figures);
     * the only status worth interrupting the list for is the storage floor. */
    async function checkStorageFloor() {
      try {
        var status = await transport.request("/api/v1/host/status");
        if (status.below_floor) {
          statusSlot.appendChild(alertBox("error", "Below the storage floor", "Uploads and activations may be refused until free space recovers."));
        }
      } catch (err) {
        /* A failed read only skips the alert; the apps list itself is unaffected. */
      }
    }
    // Keep navigation available on a short return trip. Only a fresh response
    // can enable actions or report live usage.
    var recent = state.recentApps;
    if (recent && recent.apps.length && performance.now() - recent.at < 30000) {
      updateRows(recent.apps, false);
      updateText(liveNote, "Refreshing…");
    }
    refreshApps(false);
  }

  function updateText(node, value) {
    if (node.textContent !== value) node.textContent = value;
  }

  function svgIcon(pathData) {
    var svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    var path = document.createElementNS(svg.namespaceURI, "path");
    path.setAttribute("d", pathData);
    svg.appendChild(path);
    return svg;
  }

  function gearIcon() {
    return svgIcon("M10.3 3h3.4l.6 2.2 1.5.9 2.2-.6 1.7 2.9-1.6 1.6v1.8l1.6 1.6-1.7 2.9-2.2-.6-1.5.9-.6 2.4h-3.4l-.6-2.4-1.5-.9-2.2.6-1.7-2.9 1.6-1.6V10L4.3 8.4 6 5.5l2.2.6 1.5-.9Z M12 8.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 1 0 0-5Z");
  }

  function playIcon() {
    return svgIcon("M8 5v14l11-7z");
  }

  function stopIcon() {
    return svgIcon("M6 6h12v12H6z");
  }

  function externalLinkIcon() {
    return svgIcon("M14 4h6v6M20 4L11 13M19 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h5");
  }

  /* Enable/disable is a visibility switch, not a power switch: the eye pair
   * keeps it distinct from the play/stop Start/Stop toggle beside it. */
  function eyeIcon() {
    return svgIcon("M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8Z M12 9a3 3 0 1 0 0 6 3 3 0 1 0 0-6Z");
  }

  function eyeOffIcon() {
    return svgIcon("M1 1l22 22 M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19m-6.72-1.07a3 3 0 1 1-4.24-4.24");
  }

  /* The row's enable/disable switch shows the action that applies now: Disable
   * for an app that is not disabled, Enable for one that is. Both come from the
   * same api.lifecycleActions() rule as the app page's buttons. */
  function switchEntry(st) {
    var acts = api.lifecycleActions(st);
    return st && st.mode === "disabled" ? acts.enable : acts.disable;
  }

  function previewControls(app, refresh) {
    var box = el("span", { class: "preview-controls" });
    if (!isHostCaller() || app.preview_url === undefined || !api.canOpen(app.state)) return box;
    var url = app.preview_url;
    var path = "/api/v1/apps/" + encodeURIComponent(app.id) + "/preview";
    function external(href, text) {
      return el("a", { href: href, target: "_blank", rel: "noopener noreferrer" }, text);
    }
    if (url) {
      var link = external(url, url);
      var copy = el("button", { type: "button", class: "button small ghost" }, "Copy");
      copy.addEventListener("click", async function () {
        if (await copyToClipboard(url, link)) toast("success", "Preview link copied.");
        else toast("error", "Select the preview link and copy it manually.");
      });
      box.append(link, copy);
    }
    var action = el("button", { type: "button", class: "button small ghost" }, url ? "Stop sharing" : "Share preview");
    action.addEventListener("click", async function () {
      if (url) {
        setBusy(action, true, "Stopping…");
        try {
          await transport.request(path, { method: "DELETE" });
          refresh();
        } catch (err) {
          toast("error", err.message || "Could not stop sharing.");
          setBusy(action, false);
        }
        return;
      }
      var started = await confirmDialog({
        title: "Share " + app.id + " publicly?",
        body: el("p", null, "Anyone with the public HTTPS link can reach this app through Cloudflare. Temporary testing only. No server-sent events (SSE) or uptime guarantee. ",
          external("https://www.cloudflare.com/website-terms/", "Cloudflare terms"), " · ",
          external("https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/do-more-with-tunnels/trycloudflare/", "Quick Tunnel docs")),
        confirmLabel: "Share preview",
        action: function () { return transport.request(path, { method: "POST", body: {} }); },
      });
      if (started) refresh();
    });
    box.appendChild(action);
    return box;
  }

  function buildAppRow(id, refresh) {
    var href = "#/apps/" + encodeURIComponent(id);
    var host = el("span", { class: "mono app-host" });
    var hostLink = el("a", { class: "app-url", href: "#", target: "_blank", rel: "noopener noreferrer" });
    host.appendChild(hostLink);
    var preview = el("span", null);
    host.appendChild(preview);
    var previewKey;
    var runtime = badge("", "dot");
    var status = el("span", { class: "app-status-detail" });
    var mode = el("span", null);
    var release = el("span", { class: "mono" });
    var staged = el("span", { class: "muted" }, "—");
    var stagedShown = -1;
    var cpu = el("span", null);
    var memory = el("span", null);
    var data = el("span", null);
    var toggle = el("button", { class: "button small app-toggle", type: "button" });
    var openLink = openAppLink(id, "small app-open");
    /* PocketBase Admin (D76): offered to every host caller; the click mints a grant. */
    var adminLink = el("button", {
      class: "button small app-admin", type: "button", hidden: true,
    }, "PocketBase Admin");
    adminLink.addEventListener("click", function () {
      openAdmin({ id: id, hostname: (row.app && row.app.hostname) || new URL(hostLink.href).hostname });
    });
    var manage = el("a", {
      class: "button small app-manage", href: href, title: "Manage " + id, "aria-label": "Manage " + id,
    }, gearIcon());
    var switchBtn = el("button", { class: "button small app-switch", type: "button" }, eyeOffIcon());
    var appCell = el("th", { scope: "row", role: "rowheader", class: "app-name" },
      el("a", { href: href }, id), host);
    function cell(label, value, className) {
      return el("td", { role: "cell", "data-label": label, class: className }, value);
    }
    var cellReleases = cell("Releases", staged, "app-releases");
    var cellCpu = cell("CPU", cpu, "app-number");
    var cellMemory = cell("Memory", memory, "app-number");
    var cellData = cell("Data", data, "app-number");
    var row = { node: el("tr", { class: "app-row", role: "row" }, appCell,
      cell("Status", [runtime, status], "app-status"), cell("Mode", mode, "app-mode"), cell("Release", release, "app-release"),
      cellReleases, cellCpu, cellMemory, cellData,
      cell("", el("div", { class: "app-actions" }, openLink, toggle, adminLink, manage, switchBtn))) };
    // A cell with nothing to say ("—") folds away on the phone layout.
    function markEmpty(td, node) { td.classList.toggle("is-empty", node.textContent === "—"); }

    function applyAdminLink() {
      var vis = api.pocketBaseAdminLink({ caller: state.caller });
      adminLink.hidden = !vis.visible;
      if (!vis.visible) return;
      adminLink.setAttribute("aria-label", "Open PocketBase Admin for " + id);
      var off = managedAccessOff(row.app);
      adminLink.disabled = off;
      adminLink.title = off ? "Enable managed access in App Settings to use one-click admin." : "Open PocketBase Admin for " + id;
    }

    row.update = function (app, fresh) {
      row.app = app;
      var st = app.state;
      var res = fresh && st.runtime === "running" && app.resources ? app.resources : {};
      var hostUrl = appUrl(app.hostname);
      if (hostLink.getAttribute("href") !== hostUrl) hostLink.setAttribute("href", hostUrl);
      updateText(hostLink, hostUrl);
      var key = JSON.stringify([isHostCaller(), api.canOpen(st), app.preview_url !== undefined, app.preview_url]);
      if (key !== previewKey) {
        previewKey = key;
        preview.replaceChildren(previewControls(app, refresh));
      }
      if (openLink.getAttribute("href") !== hostUrl) openLink.setAttribute("href", hostUrl);
      openLink.hidden = !api.canOpen(st);
      updateAppStatus(st, runtime, status);
      updateText(mode, st.mode);
      updateText(release, st.active_version || "—");
      /* D86: flag staged releases awaiting promotion; rebuild only on change,
       * since this update runs on every 5 s poll. */
      var stagedCount = app.staged_releases || 0;
      if (stagedCount !== stagedShown) {
        stagedShown = stagedCount;
        while (staged.firstChild) staged.removeChild(staged.firstChild);
        staged.className = stagedCount ? "" : "muted";
        // The cell sorts by how many are pending, never by the rendered label.
        cellReleases.setAttribute("data-sort", String(stagedCount));
        if (stagedCount) {
          staged.appendChild(pendingReleasesLink(id, stagedCount));
        } else {
          staged.appendChild(document.createTextNode("—"));
        }
      }
      updateText(cpu, res.cpu_percent == null ? "—" : res.cpu_percent.toFixed(1) + "%");
      updateText(memory, res.rss_bytes == null ? "—" : api.formatBytes(res.rss_bytes));
      var storage = app.resources && app.resources.storage_bytes;
      updateText(data, storage ? api.formatBytes(storage.data) : "—");
      markEmpty(cellCpu, cpu);
      markEmpty(cellMemory, memory);
      markEmpty(cellData, data);
      markEmpty(cellReleases, staged);

      var info = api.lifecycleActions(st).toggle;
      if (toggle.dataset.action !== info.action) {
        toggle.dataset.action = info.action;
        while (toggle.firstChild) toggle.removeChild(toggle.firstChild);
        toggle.appendChild(info.action === "stop" ? stopIcon() : playIcon());
      }
      toggle.setAttribute("aria-label", info.label + " " + id);
      toggle.disabled = info.disabled;
      toggle.title = info.disabled ? info.reason : info.label + " " + id;
      var sw = switchEntry(st);
      if (switchBtn.dataset.action !== sw.action) {
        switchBtn.dataset.action = sw.action;
        while (switchBtn.firstChild) switchBtn.removeChild(switchBtn.firstChild);
        switchBtn.appendChild(sw.action === "enable" ? eyeIcon() : eyeOffIcon());
      }
      switchBtn.setAttribute("aria-label", sw.label + " " + id);
      switchBtn.disabled = sw.disabled;
      switchBtn.title = sw.disabled ? sw.reason : sw.label + " " + id;
      applyAdminLink();
      if (!fresh) toggle.disabled = switchBtn.disabled = adminLink.disabled = true;
    };

    /* Clicking anywhere on the row except its own controls opens the app page
     * (the name and gear links remain the keyboard/screen-reader path). */
    row.node.addEventListener("click", function (event) {
      if (event.target.closest("a, button")) return;
      var selection = window.getSelection();
      if (selection && !selection.isCollapsed) return;
      location.hash = href;
    });

    toggle.addEventListener("click", function () {
      var info = api.lifecycleActions(row.app.state).toggle;
      runLifecycleAction(id, info.action, function (result) {
        if (row.node.isConnected) {
          row.update(Object.assign({}, row.app, { state: result }), false);
          toast("success", info.label + " finished. Status: " + api.runtimeStatus(result).text + ".");
          refresh();
        }
      }).then(function () {
        if (toggle.isConnected) (toggle.disabled ? manage : toggle).focus();
      });
    });

    /* Same single-click Enable/Disable as the app page (no prompt: both are reversible). */
    switchBtn.addEventListener("click", function () {
      var sw = switchEntry(row.app.state);
      runLifecycleAction(id, sw.action, function (result) {
        if (row.node.isConnected) {
          row.update(Object.assign({}, row.app, { state: result }), false);
          toast("success", sw.label + " finished. Status: " + api.runtimeStatus(result).text + ".");
          refresh();
        }
      });
    });
    return row;
  }

  /* ---------- First run and the New app wizard (D139) ---------- */

  function welcomeCard(title, text, onclick) {
    var button = el("button", { type: "button", class: "pocket" }, el("strong", null, title), el("span", null, text));
    button.addEventListener("click", function () { onclick(button); });
    return button;
  }

  /* What the Apps page shows while there are no apps: the three ways in. */
  function buildWelcome(onChanged) {
    var alertSlot = el("div", null);
    var importLink = el("button", { type: "button", class: "text-button" }, "Import an app");
    importLink.addEventListener("click", function () { openImportDialog(); });
    return el("section", { class: "welcome", "aria-label": "Get started" },
      el("img", { src: "/assets/brand/mark-light.svg", alt: "", width: "160", height: "136", class: "on-light" }),
      el("img", { src: "/assets/brand/mark-dark.svg", alt: "", width: "160", height: "136", class: "on-dark" }),
      el("h2", null, "Your pockets are empty"),
      el("p", { class: "lede" }, "Let's put something in them."),
      el("div", { class: "pockets" },
        welcomeCard("Try the sample", "A tiny app, live in one click.", async function (button) {
          alertSlot.replaceChildren();
          button.disabled = true;
          button.classList.add("is-busy");
          try {
            var app = await transport.request("/api/v1/apps", { method: "POST", body: { id: SAMPLE_APP_ID } });
            await fillWithSample(app);
          } catch (err) {
            alertSlot.appendChild(errorAlert(err));
            onChanged();
          } finally {
            button.disabled = false;
            button.classList.remove("is-busy");
          }
        }),
        welcomeCard("Add my own app", "Name it, then drop in your files.", function () { openCreateAppDialog(onChanged); }),
        welcomeCard("Connect an agent", "Give it a key and let it build.", function () { openAgentKeyDialog(null); })),
      alertSlot,
      el("p", { class: "small muted" }, "Moving house? ", importLink, " from a backup."));
  }

  var SAMPLE_APP_ID = "pockets";

  /* Uploads the embedded sample release to `app`, deploys it and shows where it lives. */
  async function fillWithSample(app) {
    var base = "/api/v1/apps/" + encodeURIComponent(app.id);
    var response = await fetch("/assets/sample-app.zip");
    if (!response.ok) throw new Error("Could not load the sample.");
    var uploaded = await transport.request(base + "/releases", {
      method: "POST", rawBody: await response.blob(), contentType: "application/zip",
    });
    await transport.request(base + "/active", { method: "PUT", body: { version: uploaded.release.version } });
    var visit = el("a", { class: "button primary", href: appUrl(app.hostname), target: "_blank", rel: "noopener noreferrer" }, "Open app");
    var manage = el("button", { type: "button", class: "button" }, "Manage it");
    openStep("Your app is ready", [
      el("p", null, "Open it at ", el("a", { class: "app-url", href: appUrl(app.hostname), target: "_blank", rel: "noopener noreferrer" }, appUrl(app.hostname)), "."),
      el("p", { class: "muted small" }, "It's three small files. ", el("a", { href: "/assets/sample-app.zip" }, "Download them"),
        ", change something and upload it as the next release."),
      el("div", { class: "modal-actions" }, manage, visit),
    ]);
    manage.addEventListener("click", function () { goToApp(app.id); });
    visit.focus();
  }

  function goToApp(id) {
    closeModal();
    location.hash = "#/apps/" + encodeURIComponent(id);
  }

  /* A plain follow-up dialog. `onClose` runs on Escape too, so a step can say where it ends. */
  function openStep(title, nodes, onClose) {
    closeModal();
    var dialog = el("dialog", { class: "modal modal-wide", "aria-label": title }, el("h2", null, title), nodes);
    dialog.addEventListener("cancel", function (event) {
      event.preventDefault();
      if (dialog.dataset.busy) return;
      closeModal();
      if (onClose) onClose();
    });
    modalRoot.appendChild(dialog);
    dialog.showModal();
    return dialog;
  }

  /* Step 2: the app exists; what goes in it? */
  function openFillDialog(app) {
    var alertSlot = el("div", null);
    var later = el("button", { type: "button", class: "button" }, "Finish later");
    later.addEventListener("click", function () { goToApp(app.id); });
    async function run(button, work) {
      alertSlot.replaceChildren();
      dialog.dataset.busy = "1";
      cards.inert = true;
      later.disabled = true;
      button.classList.add("is-busy");
      try {
        await work();
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
      } finally {
        delete dialog.dataset.busy;
        cards.inert = false;
        later.disabled = false;
        button.classList.remove("is-busy");
      }
    }
    var cards = el("div", { class: "pockets" },
      welcomeCard("Upload my files", "Drop in a project folder or a ZIP.", function () {
        state.uploadFor = app.id;
        goToApp(app.id);
      }),
      welcomeCard("Hand it to an agent", "Make a key that only opens this app.", function (button) {
        run(button, function () { return createAgentKey(app); });
      }),
      welcomeCard("Use the sample", "Have a look around first.", function (button) {
        run(button, function () { return fillWithSample(app); });
      }));
    var dialog = openStep("What goes in " + app.id + "?", [
      el("p", { class: "muted" }, "It's ready at ", el("span", { class: "mono" }, appUrl(app.hostname)), "."),
      cards, alertSlot, el("div", { class: "modal-actions" }, later),
    ], function () { goToApp(app.id); });
  }

  /* An agent that may create apps reaches more than one app, so it is asked for first. */
  function openAgentKeyDialog() {
    var nameInput = textInput({ placeholder: "agent", maxlength: 100 });
    confirmDialog({
      title: "Connect an agent",
      body: "This makes a key that can create apps and look after the ones it creates. It can't touch anything else.",
      fields: field("Agent name", nameInput, "Names this key under Keys."),
      confirmLabel: "Create key",
      action: async function () { created = await requestAgentKey(null, nameInput.value.trim() || "agent"); },
    }).then(function (done) { if (done) showAgentHandoff(created, null); });
    var created;
    nameInput.focus();
  }

  /* The key an agent needs and no more: Upload and Deploy on one app, or the right to create. */
  async function requestAgentKey(app, name) {
    var scope = app
      ? { type: "apps", apps: [{ app: app.id, permissions: { upload_releases: true, deploy: true } }] }
      : { type: "apps", apps: [], app_management: { create_apps: true, unlimited: true } };
    var key = await transport.request("/api/v1/keys", {
      method: "POST", body: { name: name || (app ? app.id + " agent" : "agent"), scope: scope, expires_at: null },
    });
    return { id: key.id, token: key.token, claim: key.claim, scope: scope };
  }

  async function createAgentKey(app) {
    showAgentHandoff(await requestAgentKey(app), app);
  }

  /* D159: the prompt to paste, with its own copy control. It carries a claim code, never
     the key. `status` reports the copy. */
  function agentPromptNodes(scope, issued, status) {
    var text = api.agentInstructions(window.location.origin, scope, issued);
    if (!text) return [el("p", { class: "small" }, "To get an agent prompt, open this dashboard over HTTPS and rotate the key.")];
    var pre = el("pre", { class: "agent-instructions" }, text);
    var copy = el("button", { type: "button", class: "button small", "aria-label": "Copy agent prompt" }, "Copy");
    copy.addEventListener("click", async function () {
      status.textContent = await copyToClipboard(pre.textContent, pre) ? "Prompt copied. Paste it to your agent." : "Copy failed. Copy the selected text.";
    });
    return [
      el("div", { class: "copy-head" }, el("span", { class: "copy-label" }, "Agent prompt"), copy),
      pre,
      el("p", { class: "small muted" }, "The prompt's code works once, until " + api.formatDateTime(issued.claim.expires_at) + ". Rotate the key for a new one."),
    ];
  }

  /* The first-run handoff: the key once, and the prompt for the agent. */
  function showAgentHandoff(key, app) {
    var status = el("span", { class: "small muted", role: "status" });
    var shown = textInput({ value: key.token });
    shown.readOnly = true;
    shown.className = "mono";
    shown.setAttribute("aria-label", "API key");
    var copy = el("button", { type: "button", class: "button small", "aria-label": "Copy key" }, "Copy");
    copy.addEventListener("click", async function () {
      status.textContent = await copyToClipboard(shown.value, shown) ? "Key copied." : "Copy failed. Copy the selected text.";
    });
    var done = el("button", { type: "button", class: "button primary" }, "Done");
    var prompt = agentPromptNodes(key.scope, key, status);
    function finish() {
      shown.value = "";
      key.token = null;
      key.claim = null;
      prompt.forEach(function (node) { node.textContent = ""; });
      if (app) goToApp(app.id);
      else closeModal();
    }
    done.addEventListener("click", finish);
    openStep("Paste this to your agent", [
      el("p", null, app
        ? "The key only opens " + app.id + ". It's shown once, and you can revoke it under Keys."
        : "The key only opens apps this agent creates. It's shown once, and you can revoke it under Keys."),
      el("div", { class: "copy-line" }, el("span", { class: "copy-label" }, "API key"), shown, copy),
    ].concat(prompt, [el("div", { class: "modal-actions" }, status, done)]), finish);
    done.focus();
  }

  function openCreateAppDialog(onCreated) {
    var alertSlot = el("div", null);
    var idInput = textInput({ class: "app-id-input", placeholder: "notes", required: true, maxlength: 32, autocomplete: "off", autocapitalize: "none", spellcheck: "false" });
    var idFeedback = el("span", { class: "hint app-id-feedback", role: "status", "aria-live": "polite" });
    idFeedback.id = "new-app-id-feedback";
    idInput.setAttribute("aria-describedby", idFeedback.id);
    var hostInput = textInput({ placeholder: "notes.example.org" });
    var modeSelect = choiceInput([
      { value: "on-demand", label: "On demand", title: "Starts on the first request and sleeps when idle" },
      { value: "always-on", label: "Always on" },
      { value: "disabled", label: "Disabled" },
    ], "on-demand");
    var modeTouched = false;
    var managedAccess = switchLine("Managed PocketBase access", true);
    var managedAccessKnown = false;
    modeSelect.addEventListener("change", function () { modeTouched = true; });
    var hostDefaultsPromise = transport.request("/api/v1/host/settings").then(function (settings) {
      if (!modeTouched && settings.application_defaults && ["on-demand", "always-on", "disabled"].indexOf(settings.application_defaults.mode) >= 0) modeSelect.value = settings.application_defaults.mode;
      if (settings.application_defaults && typeof settings.application_defaults.managed_access === "boolean") {
        managedAccess.input.checked = settings.application_defaults.managed_access;
        managedAccessKnown = true;
      }
      if (settings.app_base) { appBase = settings.app_base; preview(); }
      return settings.application_defaults;
    }).catch(function () { return null; });
    // The address the app gets, as it is typed. Without an app base it hangs off this hostname.
    var appBase = location.hostname;
    var address = el("p", { class: "app-address mono", "aria-live": "polite" });
    var rejectedIdCharacter = false;
    function showIdFeedback() {
      var problem = api.appIdProblem(idInput.value);
      idFeedback.textContent = rejectedIdCharacter ? "Use lowercase letters, digits and hyphens only; the invalid character was removed." : (problem || "App ID is valid.");
      idFeedback.classList.toggle("is-valid", !problem && !rejectedIdCharacter);
      idInput.setAttribute("aria-invalid", problem && idInput.value ? "true" : "false");
    }
    // Strip what the API will not take as it is entered, and say so. The filter
    // runs on the resulting value (input), never by refusing the whole insertion:
    // a pasted, dictated or autofilled "bad name" must become "badname", not empty.
    idInput.addEventListener("input", function () {
      var filtered = api.appIdFilter(idInput.value);
      rejectedIdCharacter = filtered !== idInput.value;
      if (rejectedIdCharacter) {
        var cursor = Math.min(idInput.selectionStart || 0, filtered.length);
        idInput.value = filtered;
        idInput.setSelectionRange(cursor, cursor);
      }
      preview();
    });
    function preview() {
      var id = idInput.value.trim();
      address.classList.toggle("muted", !id);
      address.textContent = appUrl((id || "your-app") + "." + appBase);
      showIdFeedback();
    }
    preview();
    var versions = (state.pocketbaseVersions || []).slice().reverse();
    var pocketbaseSelect = selectInput(versions.map(function (v) {
      return { value: v, label: v === state.pocketbaseDefault ? v + " (latest, default)" : v };
    }), state.pocketbaseDefault);
    var emailInput = textInput({ type: "email", autocomplete: "off", placeholder: "admin@example.com" });
    var pwInput = textInput({ type: "password", autocomplete: "new-password", minlength: 8, maxlength: 71, placeholder: "8–71 characters" });
    var pw2Input = textInput({ type: "password", autocomplete: "new-password", placeholder: "repeat password" });
    var modal = formDialog({
      title: "New app",
      confirmDiscard: true,
      saveLabel: "Create app",
      busyLabel: "Creating…",
      nodes: [
        alertSlot,
        field("App ID", idInput, idFeedback),
        address,
        el("details", { class: "advanced" }, el("summary", null, "Advanced"),
          el("div", { class: "form-grid" },
            el("div", { class: "full" }, field("Custom hostnames (optional)", hostInput, "Comma-separated; point their DNS at this server.")),
            el("div", { class: "full" }, choiceField("Mode", modeSelect, "On demand sleeps when idle and wakes on the next request.")),
            el("div", { class: "full" }, el("div", { class: "field-block" }, managedAccess.label, el("span", { class: "hint" }, "Lets " + productLabel() + " manage users, data and email; off starts stock PocketBase."))),
            versions.length ? el("div", { class: "full" }, field("PocketBase version", pocketbaseSelect, "The app stays on this version until you upgrade it.")) : null,
            el("div", { class: "full" }, field("Initial superuser email (optional)", emailInput)),
            field("Initial superuser password", pwInput, "Stored encrypted for PocketBase Admin access."),
            field("Repeat password", pw2Input))),
      ],
      action: async function () {
        await hostDefaultsPromise;
        if (api.appIdProblem(idInput.value)) {
          showIdFeedback();
          idInput.focus();
          return false;
        }
        var password = pwInput.value;
        var confirmPw = pw2Input.value;
        pwInput.value = "";
        pw2Input.value = "";
        if ((emailInput.value.trim() || password || confirmPw) && (!emailInput.value.trim() || !password)) {
          alertSlot.appendChild(alertBox("error", null, "Give both a superuser email and password, or leave them blank."));
          return false;
        }
        if (password && password.length < 8) {
          alertSlot.appendChild(alertBox("error", null, "The superuser password must be at least 8 characters."));
          return false;
        }
        if (password !== confirmPw) {
          alertSlot.appendChild(alertBox("error", null, "Passwords do not match."));
          return false;
        }
        var payload = { id: idInput.value.trim() };
        if (modeSelect.value) payload.mode = modeSelect.value;
        if (versions.length) payload.pocketbase = pocketbaseSelect.value;
        if (managedAccessKnown) payload.managed_access = managedAccess.input.checked;
        if (password) payload.superuser = { email: emailInput.value.trim(), password: password };
        var hostnames = splitHostnames(hostInput.value);
        if (hostnames.length) payload.hostnames = hostnames;
        var app = await transport.request("/api/v1/apps", { method: "POST", body: payload });
        if (onCreated) onCreated();
        // After formDialog has closed itself, so this step is not swept away with it.
        setTimeout(function () { openFillDialog(app); }, 0);
      },
    });
    var first = modal.querySelector("input");
    if (first) first.focus();
    return modal;
  }

  function splitHostnames(text) {
    return String(text || "")
      .split(/[\s,]+/)
      .map(function (h) { return h.trim(); })
      .filter(Boolean);
  }

  /* A labelled switch with checkbox()'s shape, for on/off settings in a form. */
  function switchLine(labelText, checked) {
    var input = switchInput(checked);
    return { input: input, label: el("label", { class: "switch-line" }, input, el("span", null, labelText)) };
  }

  function checkbox(labelText, checked) {
    var input = el("input", { type: "checkbox" });
    input.checked = !!checked;
    return { input: input, label: el("label", { class: "checkbox-line" }, input, document.createTextNode(labelText)) };
  }

  function openImportDialog(snapshots, offset) {
    var snapshot = snapshots && selectInput(snapshots.map(function (s) {
      return { value: s.id, label: s.app_id + " · " + s.hostname + " · " + api.formatHostTime(s.created_at, offset) + " · " + s.id.slice(0, 8) };
    }));
    var data = checkbox("Data if present, including accounts and managed credentials", true);
    var variables = checkbox("Variables if present, including secrets", true);
    var alertSlot = el("div", null);
    var fileInput = el("input", { type: "file", accept: ".zip,application/zip" });
    var idInput = textInput({ placeholder: "optional new ID (default: archived ID)" });
    var hostInput = textInput({ placeholder: "optional custom hostnames, comma-separated" });
    var suEmail = textInput({ type: "email", autocomplete: "off", placeholder: "optional initial superuser email" });
    var suPw = textInput({ type: "password", autocomplete: "new-password", placeholder: "optional superuser password (8–71 chars)" });
    var modal = formDialog({
      title: snapshot ? "Recover an app from Remote Restic" : "Import an app archive",
      confirmDiscard: true,
      saveLabel: "Import app",
      busyLabel: "Importing…",
      nodes: [
        el("p", { class: "muted small" }, "Creates a new app with a new UUID and empty backup history. Use Restore to replace an existing app."),
        alertSlot,
        snapshot ? field("Snapshot", snapshot) : field("Archive (.zip)", fileInput),
        el("div", { class: "stack" }, data.label, variables.label),
        alertBox("warning", null, (snapshot ? "Use only trusted snapshots." : "Use only trusted ZIPs.") + " App settings include network access and admin access. Clones with data retain credentials and sign-in state."),
        el("div", { class: "form-grid" },
          field("New app ID (optional)", idInput),
          field("Custom hostnames (optional)", hostInput),
          field("Initial superuser email (optional)", suEmail),
          field("Initial superuser password (optional)", suPw)),
        el("p", { class: "small muted" }, "Enter both superuser fields, or leave both blank. Use them only when starting without data."),
      ],
      action: async function () {
        var file = fileInput.files && fileInput.files[0];
        var newPw = suPw.value;
        suPw.value = "";
        if (!snapshot && !file) {
          alertSlot.appendChild(alertBox("error", null, "Choose an archive first."));
          suPw.value = newPw;
          return false;
        }
        var options = {};
        if (!data.input.checked) options.data = false;
        if (!variables.input.checked) options.variables = false;
        if (idInput.value.trim()) options.id = idInput.value.trim();
        var importNames = splitHostnames(hostInput.value);
        if (importNames.length) options.hostnames = importNames;
        var email = suEmail.value.trim();
        if (email || newPw) {
          if (!email || !newPw) {
            alertSlot.appendChild(alertBox("error", null, "Give both the initial superuser email and password, or neither."));
            suPw.value = newPw;
            return false;
          }
          options.superuser = { email: email, password: newPw };
        }
        var app;
        if (snapshot) {
          app = await transport.request("/api/v1/backup-snapshots/" + encodeURIComponent(snapshot.value) + "/import", { method: "POST", body: options });
        } else {
          var formData = new FormData();
          formData.append("archive", new File([file], file.name || "backup.zip", { type: "application/zip" }));
          formData.append("options", new Blob([JSON.stringify(options)], { type: "application/json" }));
          app = await transport.request("/api/v1/imports", { method: "POST", body: formData });
        }
        toast("success", "Imported app " + app.id + " (undeployed). Activate its stored release when ready.");
        location.hash = "#/apps/" + encodeURIComponent(app.id);
      },
    });
    var first = snapshot || modal.querySelector("input");
    if (first) first.focus();
    return modal;
  }

  /* Import on an app's page: the archive joins that app's own backups (D93). No new ID,
   * hostnames or superuser, and format 3 requires the same UUID. Restore applies it. */
  function openAppImportDialog(app, onDone) {
    var alertSlot = el("div", null);
    var fileInput = el("input", { type: "file", accept: ".zip,application/zip" });
    var modal = formDialog({
      title: "Import a backup for " + app.id,
      saveLabel: "Import backup",
      busyLabel: "Importing…",
      nodes: [
        el("p", { class: "muted small" }, "Nothing changes until you restore the archive."),
        alertSlot,
        field("Archive (.zip)", fileInput),
        alertBox("warning", null, "Use only trusted ZIPs. Archives are not encrypted."),
      ],
      action: async function () {
        var file = fileInput.files && fileInput.files[0];
        if (!file) {
          alertSlot.appendChild(alertBox("error", null, "Choose an archive first."));
          return false;
        }
        var formData = new FormData();
        formData.append("archive", new File([file], file.name || "backup.zip", { type: "application/zip" }));
        var created = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/backups/import", { method: "POST", body: formData });
        toast("success", "Backup " + created.short_id + " imported. Restore it when ready.");
        if (onDone) onDone();
      },
    });
    return modal;
  }

  /* ---------- App detail ---------- */

  function renderSuperusersTab(app, slot) {
    slot.classList.add("stack", "users-tab");
    if (managedAccessOff(app)) {
      /* D110: sections stay visible; every control is disabled behind one linked note. */
      var disabledButton = function (label, kind) {
        return el("button", { type: "button", class: "button small " + (kind || ""), disabled: true }, label);
      };
      slot.appendChild(el("div", { class: "card stack" },
        el("h2", null, "Superusers"),
        managedAccessNote(app),
        el("div", { class: "toolbar superusers-toolbar" }, disabledButton("Create superuser", "primary"))));
      slot.appendChild(el("section", { class: "card stack" },
        el("h2", null, "Regular users"),
        el("div", { class: "toolbar account-toolbar" }, disabledButton("Refresh"), disabledButton("Create user", "primary"))));
      return;
    }
    var base = "/api/v1/apps/" + encodeURIComponent(app.id) + "/pocketbase/superusers";
    var list = el("div");
    var page = 1;
    function button(label, action, kind) {
      return el("button", { type: "button", class: "button small " + (kind || ""), onclick: action }, label);
    }
    slot.appendChild(el("div", { class: "card stack" },
      el("h2", null, "Superusers"),
      el("p", { class: "muted small" }, "Full PocketBase access to this app. The protected account is the one " + productLabel() + " uses to manage it."),
      el("div", { class: "toolbar superusers-toolbar" }, button("Create superuser", function () { edit(null); }, "primary")),
      list));

    function edit(row) {
      var email = textInput({ type: "email", value: row ? row.email : "", autocomplete: "off" });
      var password = textInput({ type: "password", autocomplete: "new-password", maxlength: 71 });
      var generate = checkbox("Generate a password and show it once", false);
      generate.input.onchange = function () {
        password.value = "";
        password.disabled = generate.input.checked;
      };
      var error = el("div");
      formDialog({
        title: row ? "Edit superuser" : "Create superuser",
        saveLabel: row ? "Save changes" : "Create superuser",
        nodes: [error, field("Email", email), field(row ? "New password (leave blank to keep)" : "Password (8–71 characters)", password), generate.label],
        action: async function () {
          var body = {};
          var generated = generate.input.checked;
          if (!row || email.value.trim() !== row.email) body.email = email.value.trim();
          if (generated) {
            body.password = generatePassword();
          } else if (password.value) body.password = password.value;
          if (!email.value.trim() || !email.checkValidity() || (!row && !body.password) ||
              (body.password && body.password.length < 8) || !Object.keys(body).length) {
            error.replaceChildren(alertBox("error", null, "Enter a valid email and a password of at least 8 characters, or change one of them when editing."));
            return false;
          }
          password.value = "";
          await transport.request(row ? base + "/" + row.id : base, { method: row ? "PATCH" : "POST", body: body });
          if (generated) {
            setTimeout(function () { showNewToken(null, body.password, body.email || row.email); }, 0);
          } else toast("success", row ? "Superuser updated." : "Superuser created.");
          load();
        },
      });
    }

    function confirmChange(row, remove) {
      confirmDialog({
        title: (remove ? "Delete " : "Revoke tokens for ") + row.email + "?",
        body: remove ? "This permanently deletes the PocketBase superuser." : "Existing tokens will stop working. The password will stay the same.",
        confirmLabel: remove ? "Delete superuser" : "Revoke tokens",
        danger: true,
        action: async function () {
          await transport.request(base + "/" + row.id, remove ? { method: "DELETE" } : { method: "PATCH", body: { revoke_tokens: true } });
          toast("success", remove ? "Superuser deleted." : "Tokens revoked.");
          load();
        },
      });
    }

    async function load() {
      list.replaceChildren(el("p", { class: "muted" }, "Loading superusers…"));
      try {
        var rows = (await transport.request(base + "?page=" + page)).items;
        var tbody = el("tbody");
        rows.forEach(function (row) {
          tbody.appendChild(el("tr", null,
            el("td", { class: "account-id" }, row.email, el("div", { class: "mono small muted" }, row.id)),
            el("td", null, api.formatDateTime(row.created)),
            el("td", null, api.formatDateTime(row.updated)),
            el("td", null, row.managed ? badge("Platform managed") : "Manual"),
            el("td", { class: "row-actions" }, row.managed ? "Protected" : el("div", { class: "row row-buttons" },
              button("Edit", function () { edit(row); }),
              button("Reset password", function () { resetPassword(row); }),
              button("Revoke tokens", function () { confirmChange(row, false); }),
              button("Delete", function () { confirmChange(row, true); }, "danger")))));
        });
        list.replaceChildren(rows.length ? el("div", { class: "table-wrap" }, el("table", { class: "accounts-table" },
          el("colgroup", null, el("col", { class: "col-id" }), el("col", { class: "col-when" }), el("col", { class: "col-when" }),
            el("col", { class: "col-kind" }), el("col", { class: "col-actions" })),
          el("thead", null, el("tr", null, ["Email / ID", "Created", "Updated", "Management", "Actions"].map(function (name, index) {
            return el("th", { class: index === 4 ? "sort-blank" : null }, name);
          }))), tbody)) : el("p", null, "No more superusers."),
          el("div", { class: "row" },
            page > 1 ? button("Previous", function () { page--; load(); }) : null,
            rows.length === 25 ? button("Next", function () { page++; load(); }) : null));
      } catch (err) { list.replaceChildren(errorAlert(err)); }
    }
    // Management calls share the app operation lock.
    load().then(function () {
      if (slot.isConnected) renderRegularUsers(app, slot, button);
    });
  }

  function generatePassword() {
    return Array.from(crypto.getRandomValues(new Uint8Array(24)), function (b) {
      return b.toString(16).padStart(2, "0");
    }).join("");
  }

  function renderRegularUsers(app, slot, button) {
    var root = "/api/v1/apps/" + encodeURIComponent(app.id) + "/pocketbase/accounts";
    var toolbar = el("div", { class: "toolbar account-toolbar" });
    var list = el("div");
    var collection;
    var page = 1;
    var refresh = button("Refresh", discover);
    var create = button("Create user", function () { edit(null); }, "primary");
    var picker;
    slot.appendChild(el("section", { class: "card stack" }, el("h2", null, "Regular users"), toolbar, list));

    function endpoint(row) {
      return root + "/" + encodeURIComponent(collection.id) + (row ? "/" + encodeURIComponent(row.id) : "");
    }

    async function discover() {
      toolbar.replaceChildren(refresh);
      refresh.disabled = true;
      list.replaceChildren("Loading collections…");
      try {
        var items = (await transport.request(root)).items;
        if (!items.length) {
          list.replaceChildren("No regular user collections.");
          return;
        }
        var previous = collection && collection.id;
        collection = items.find(function (c) { return c.id === previous; }) ||
          items.find(function (c) { return c.id === "_pb_users_auth_"; }) || items[0];
        if (previous !== collection.id) page = 1;
        picker = (items.length <= 4 ? choiceInput : selectInput)(items.map(function (c) { return { label: c.name, value: c.id }; }), collection.id, function () {
          collection = items.find(function (c) { return c.id === picker.value; });
          page = 1;
          load();
        });
        picker.setAttribute("aria-label", "User collection");
        // One collection needs no picker: name it instead.
        toolbar.replaceChildren(items.length === 1 ? el("span", { class: "muted small collection-name" }, "Collection: " + collection.name) : picker, refresh, create);
        await load();
      } catch (err) { list.replaceChildren(errorAlert(err)); }
      finally { refresh.disabled = false; }
    }

    function edit(row) {
      var error = el("div");
      var nodes = [error];
      if (row) {
        nodes.push(el("div", { class: "muted small" }, "ID " + row.id,
          row.created ? el("div", null, "Created " + api.formatDateTime(row.created)) : null,
          row.updated ? el("div", null, "Updated " + api.formatDateTime(row.updated)) : null));
      }
      var labels = { email: "Email", name: "Name", verified: "Verified", emailVisibility: "Visible to other app users", role: "Role" };
      // Create offers only the stock auth fields; Edit shows the collection's own fields too.
      var createFields = ["email", "emailVisibility", "verified", "name"];
      var controls = collection.fields.filter(function (spec) {
        return row || createFields.includes(spec.name) || (spec.required && spec.name !== "email" && spec.name !== "password");
      }).map(function (spec) {
        var name = spec.name;
        var label = Object.hasOwn(labels, name) ? labels[name] :
          name.split("_").filter(Boolean).map(function (w) { return w.charAt(0).toUpperCase() + w.slice(1); }).join(" ");
        var value = row && Object.hasOwn(row, name) ? row[name] : name === "emailVisibility" ? true : "";
        var input;
        if (spec.type === "bool") {
          var check = checkbox(label, value);
          input = check.input;
          nodes.push(check.label);
        } else {
          if (spec.type === "select") {
            input = selectInput([{ value: "", label: "Choose…" }].concat(spec.values.map(function (v) {
              return { value: v, label: v };
            })), value);
          } else {
            input = textInput({ type: ["email", "url", "number"].includes(spec.type) ? spec.type : "text", value: value });
            if (spec.type === "number") input.step = "any";
            if (spec.type === "date") input.placeholder = "YYYY-MM-DD HH:mm:ss.sssZ";
          }
          nodes.push(field(label, input));
        }
        input.required = spec.required || name === "email";
        function read() {
          if (spec.type === "bool") return input.checked;
          if (spec.type === "number") return input.value === "" ? null : input.valueAsNumber;
          return name === "email" ? input.value.trim() : input.value;
        }
        return { name: name, input: input, read: read, initial: read() };
      });
      var password = textInput({ type: "password", autocomplete: "new-password", required: !row });
      var generate = checkbox("Generate a password and show it once", false);
      generate.input.onchange = function () {
        password.value = "";
        password.disabled = generate.input.checked;
      };
      nodes.push(field(row ? "New password (leave blank to keep)" : "Password (8–71 characters)", password), generate.label);
      formDialog({
        title: row ? "Edit user" : "Create user",
        saveLabel: row ? "Save changes" : "Create user",
        nodes: nodes,
        action: async function () {
          var body = Object.create(null);
          for (var control of controls) {
            if (!control.input.reportValidity()) return false;
            var value = control.read();
            if (row ? value !== control.initial : value !== "" && value !== null) body[control.name] = value;
          }
          if (!password.reportValidity()) return false;
          if (generate.input.checked) body.password = generatePassword();
          else if (password.value) {
            var length = Array.from(password.value).length;
            if (length < 8 || length > 71 || new TextEncoder().encode(password.value).length > 72) {
              error.replaceChildren(alertBox("error", null, "Use 8–71 characters and at most 72 bytes."));
              return false;
            }
            body.password = password.value;
          }
          if (!Object.keys(body).length) {
            error.replaceChildren(alertBox("error", null, "Change at least one field."));
            return false;
          }
          error.replaceChildren();
          await transport.request(endpoint(row), { method: row ? "PATCH" : "POST", body: body });
          password.value = "";
          if (generate.input.checked) {
            setTimeout(function () { showNewToken(null, body.password, body.email || row.email || row.id); }, 0);
          } else toast("success", row ? "User updated." : "User created.");
          load();
        },
      });
    }

    /* Reset password: a new password the user signs in with (D104). */
    function resetPassword(row) {
      var email = row.email || row.id;
      var error = el("div");
      var password = textInput({ type: "password", autocomplete: "new-password", maxlength: 71 });
      var generate = checkbox("Generate a password and show it once", false);
      generate.input.onchange = function () {
        password.value = "";
        password.disabled = generate.input.checked;
      };
      formDialog({
        title: "Reset password for " + email + "?",
        saveLabel: "Reset password",
        nodes: [error, el("p", null, "The user signs in with the new password. Existing sessions end."),
          field("New password (8–71 characters)", password), generate.label],
        action: async function () {
          var body = {};
          if (generate.input.checked) body.password = generatePassword();
          else if (password.value) {
            var length = Array.from(password.value).length;
            if (length < 8 || length > 71 || new TextEncoder().encode(password.value).length > 72) {
              error.replaceChildren(alertBox("error", null, "Use 8–71 characters and at most 72 bytes."));
              return false;
            }
            body.password = password.value;
          } else {
            error.replaceChildren(alertBox("error", null, "Enter a new password of at least 8 characters, or generate one."));
            return false;
          }
          password.value = "";
          await transport.request(endpoint(row), { method: "PATCH", body: body });
          if (generate.input.checked) {
            setTimeout(function () { showNewToken(null, body.password, email); }, 0);
          } else toast("success", "Password reset. The user signs in with the new password.");
        },
      });
    }

    function confirmChange(row, remove) {
      confirmDialog({
        title: (remove ? "Delete " : "Revoke tokens for ") + (row.email || row.id) + "?",
        body: remove ? "This permanently deletes the user from " + collection.name + "." : "Existing tokens will stop working. The password will stay the same.",
        confirmLabel: remove ? "Delete user" : "Revoke tokens",
        danger: true,
        action: async function () {
          await transport.request(endpoint(row), remove ? { method: "DELETE" } : { method: "PATCH", body: { "@revokeTokens": true } });
          toast("success", remove ? "User deleted." : "Tokens revoked.");
          load();
        },
      });
    }

    async function load() {
      picker.disabled = refresh.disabled = create.disabled = true;
      list.replaceChildren("Loading users…");
      try {
        var rows = (await transport.request(endpoint() + "?page=" + page)).items;
        if (!rows.length && page > 1) {
          page--;
          return await load();
        }
        var tbody = el("tbody");
        rows.forEach(function (row) {
          tbody.appendChild(el("tr", null,
            el("td", { class: "account-id" }, row.email, el("div", { class: "mono small muted" }, row.id)),
            el("td", null, row.name || "—"),
            el("td", null, row.verified ? "Yes" : "No"),
            el("td", null, row.emailVisibility ? "Public" : "Private"),
            el("td", { class: "row-actions" }, el("div", { class: "row row-buttons" },
              button("Edit", function () { edit(row); }),
              button("Reset password", function () { resetPassword(row); }),
              button("Revoke tokens", function () { confirmChange(row, false); }),
              button("Delete", function () { confirmChange(row, true); }, "danger")))));
        });
        list.replaceChildren(rows.length ? el("div", { class: "table-wrap" }, el("table", { class: "accounts-table" },
          el("colgroup", null, el("col", { class: "col-id" }), el("col", { class: "col-name" }), el("col", { class: "col-flag" }),
            el("col", { class: "col-flag" }), el("col", { class: "col-actions" })),
          el("thead", null, el("tr", null, ["Email / ID", "Name", "Verified", "Email visibility", "Actions"].map(function (name, index) {
            return el("th", { class: index === 4 ? "sort-blank" : null }, name);
          }))), tbody)) : el("p", null, "No regular users."),
          el("div", { class: "row" },
            page > 1 ? button("Previous", function () { page--; load(); }) : null,
            rows.length === 25 && page < 10000 ? button("Next", function () { page++; load(); }) : null));
      } catch (err) { list.replaceChildren(errorAlert(err)); }
      finally { picker.disabled = refresh.disabled = create.disabled = false; }
    }
    discover();
  }

  // No overview tab: an app page opens on its releases, and every former overview
  // section (variables, settings, scheduled jobs) is a tab of its own. Hostnames are
  // the first card of Settings.
  var DEFAULT_APP_TAB = "releases";
  var APP_TABS = [
    { id: "releases", label: "Releases" },
    { id: "settings", label: "App Settings" },
    { id: "variables", label: "Variables" },
    { id: "backups", label: "Backups" },
    { id: "jobs", label: "Scheduled jobs" },
    { id: "superusers", label: "Users" },
    { id: "logs", label: "Logs" },
    { id: "delete", label: "Delete app" },
  ];

  function tabHref(id, tab, view) {
    return "#/apps/" + encodeURIComponent(id) + "?tab=" + tab + (view ? "&view=" + encodeURIComponent(view) : "");
  }

  /* D74: the Logs tab has two sub-tabs. "Platform logs" is the retained worker output and
     lifecycle entries (D31); "PocketBase logs" is PocketBase's own `_logs` table, host-only and
     read-only. The platform sub-tab is the default so existing `?tab=logs` links are unchanged. */
  var LOG_VIEWS = ["platform", "pocketbase"];

  function renderLogSubTabs(app, active, slot) {
    var nav = el("nav", { class: "tabs subtabs", "aria-label": "Log sources" });
    LOG_VIEWS.forEach(function (id) {
      var current = id === active;
      // The product name is a single constant (naming.md): it reaches the
      // dashboard only through /info, so the platform sub-tab is branded from there.
      var label = id === "pocketbase" ? "PocketBase logs" : (state.productName || "Platform") + " logs";
      var link = el("a", { href: tabHref(app.id, "logs", id) }, label);
      if (current) link.setAttribute("aria-current", "page");
      nav.appendChild(link);
    });
    slot.appendChild(nav);
    return nav;
  }

  async function renderApp(id, requestedTab, requestedView) {
    markNav("app");
    // The old Overview tab is gone: its `?tab=overview` links land on Releases.
    // Hostnames moved into Settings: old `?tab=hostnames` links land there.
    if (requestedTab === "overview" || !requestedTab) requestedTab = DEFAULT_APP_TAB;
    if (requestedTab === "hostnames") requestedTab = "settings";
    var currentTab = requestedTab;
    var page = el("div", { class: "app-page" });
    // One line: the app's name (a link back to Apps) and its status, then a pill
    // for each fact — release, runtime — with the run controls opposite.
    var head = el("header", { class: "app-head" });
    var titleBlock = el("div", { class: "app-title" }, el("a", { href: "#/apps", class: "app-name-link" }, id));
    var statusPill = el("span", { class: "status-pill" });
    var facts = el("div", { class: "app-facts" });
    titleBlock.appendChild(statusPill);
    titleBlock.appendChild(facts);
    head.appendChild(el("div", { class: "title-line" }, titleBlock));

    page.appendChild(head);
    var alertSlot = el("div", null);
    var bodySlot = el("div", { class: "app-body" });
    var loadingNote = el("p", { class: "muted" }, "Loading…");
    page.appendChild(alertSlot);
    page.appendChild(bodySlot);
    page.appendChild(loadingNote);
    replaceMain(page);

    var app;
    try {
      app = await transport.request("/api/v1/apps/" + encodeURIComponent(id));
    } catch (err) {
      loadingNote.remove();
      while (alertSlot.firstChild) alertSlot.removeChild(alertSlot.firstChild);
      alertSlot.appendChild(errorAlert(err));
      return;
    }
    if (!page.isConnected) return;
    loadingNote.remove();
    while (bodySlot.firstChild) bodySlot.removeChild(bodySlot.firstChild);

    /* The header's status pill and fact pills. Redrawn in place after a deploy or
     * lifecycle change so the page's own alerts survive. */
    function drawHead(a) {
      var st = a.state || {};
      var s = api.runtimeStatus(st);
      statusPill.className = "status-pill" + (s.kind ? " " + s.kind : "") + (st.runtime === "running" && s.kind === "ok" ? " live" : "");
      statusPill.title = s.text === "ready" ? READY_HINT : "Runtime · mode";
      statusPill.replaceChildren.apply(statusPill, [
        el("span", { class: "status-dot", "aria-hidden": "true" }),
        el("span", { class: "status-word" }, s.text),
        s.detail ? el("span", { class: "status-detail" }, s.detail) : null,
        st.mode && st.mode !== "disabled" ? el("span", { class: "status-mode" }, st.mode) : null,
      ].filter(Boolean));

      facts.replaceChildren();
      // Each fact is one pill: a muted label and its value, the full detail on hover.
      function fact(label, value, title) {
        var item = el("span", { class: "fact-pill" + (label ? "" : " bare") }, label ? el("span", { class: "fact-label" }, label) : null, value);
        if (title) item.title = title;
        facts.appendChild(item);
        return item;
      }
      if (api.canOpen(st) && a.hostname) {
        var open = openAppLink(a.id, "primary app-open");
        open.href = appUrl(a.hostname);
        facts.appendChild(open);
        fact("Address", el("a", { class: "app-url", href: open.href, target: "_blank", rel: "noopener noreferrer" }, appUrl(a.hostname)));
        facts.appendChild(previewControls(a, refreshHead));
      }
      fact("Active release",
        st.active_version ? el("span", { class: "mono" }, st.active_version) : el("span", { class: "muted" }, "None"));
      var pb = el("span", { class: "fact-value" }, el("span", { class: "mono" }, a.pocketbase || "—"));
      if (isHostCaller() && api.newerRuntimes(state.pocketbaseVersions, a.pocketbase).length) {
        var upgradeBtn = el("button", { type: "button", class: "button small ghost fact-action" }, "Upgrade PocketBase");
        upgradeBtn.disabled = !st.active_version;
        if (!st.active_version) upgradeBtn.title = "Activate a release first.";
        upgradeBtn.addEventListener("click", function () { openRuntimeUpgradeDialog(a); });
        pb.appendChild(upgradeBtn);
      }
      fact("PocketBase", pb);
      if (st.active_version && a.staged_releases) {
        fact("", el("a", { href: tabHref(a.id, "releases"), class: "badge releases-pending",
          "aria-label": a.staged_releases + " staged release" + (a.staged_releases === 1 ? "" : "s") + " pending for " + a.id },
          a.staged_releases + " staged"), "Open Releases for " + a.id);
      }
    }
    drawHead(app);
    async function refreshHead() {
      try {
        var fresh = await transport.request("/api/v1/apps/" + encodeURIComponent(id));
        if (statusPill.isConnected) drawHead(fresh);
      } catch (err) {
        // The header keeps its last reading; the page's own alerts carry the error.
      }
    }

    /* Start/Stop share the apps-table toggle's rule and single-click action; the
     * inapplicable one is disabled with its reason as the tooltip. */
    var acts = api.lifecycleActions(app.state);
    function topBarLifecycle(entry, labelText) {
      var btn = el("button", { type: "button", class: "button" }, labelText);
      btn.disabled = entry.disabled;
      if (entry.reason) btn.title = entry.reason;
      btn.addEventListener("click", function () {
        setBusy(btn, true, entry.label + "…");
        runLifecycleAction(app.id, entry.action, function (result) {
          toast("success", entry.label + " finished. Status: " + api.runtimeStatus(result).text + ".");
          renderApp(app.id, currentTab);
        }).then(function () {
          // A rerender replaces the button; only re-enable one still on screen.
          if (btn.isConnected) setBusy(btn, false);
        });
      });
      return btn;
    }
    var startBtn = topBarLifecycle(acts.start, "Start app");
    var stopBtn = topBarLifecycle(acts.stop, "Stop app");
    var enableBtn = acts.enable.disabled ? topBarLifecycle(acts.disable, "Disable app") : topBarLifecycle(acts.enable, "Enable app");

    var restartBtn = el("button", { type: "button", class: "button" }, "Restart app");
    restartBtn.addEventListener("click", function () {
      confirmDialog({
        title: "Restart " + app.id + "?",
        body: "The app finishes open requests (up to 5 s), stops and starts again. Its mode is unchanged.",
        confirmLabel: "Restart",
        action: async function () {
          var result = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/restart", { method: "POST", body: {} });
          toast("success", "Restart finished. Runtime: " + (result && result.runtime) + ", health: " + (result && result.health) + ".");
        },
      }).then(function (done) {
        if (done) renderApp(app.id, currentTab, requestedView);
      });
    });
    var actions = el("div", { class: "actions app-actions-bar" },
      el("div", { class: "button-group", role: "group", "aria-label": "Run state" }, startBtn, stopBtn, restartBtn),
      enableBtn);
    head.firstChild.appendChild(actions);
    /* Open PocketBase Admin (D76): offered to every host caller, whatever
     * PLATFORM_ADMIN_UI says; the click mints a short grant for this browser.
     * Creating a superuser lives only on the Users tab, never here. */
    if (isHostCaller()) {
      actions.appendChild(adminButton(app, "Open PocketBase Admin", "button", "Open PocketBase Admin"));
    }

    var tabs = el("nav", { class: "tabs", "aria-label": "App sections" });
    var visibleTabs = APP_TABS.filter(function (tab) { return tab.id !== "superusers" || isHostCaller(); });
    visibleTabs.forEach(function (tab) {
      var active = tab.id === requestedTab;
      var link = el("a", { href: tabHref(app.id, tab.id) }, tab.label);
      if (active) link.setAttribute("aria-current", "page");
      tabs.appendChild(link);
    });
    bodySlot.appendChild(tabs);
    var tabSlot = el("div", { class: "app-section" });
    bodySlot.appendChild(tabSlot);
    var tab = visibleTabs.some(function (t) { return t.id === requestedTab; }) ? requestedTab : DEFAULT_APP_TAB;
    if (tab === "releases") renderReleasesSection(app, tabSlot, alertSlot, refreshHead);
    else if (tab === "variables") renderVariablesTab(app, tabSlot, alertSlot);
    else if (tab === "settings") renderSettingsTab(app, tabSlot, alertSlot);
    else if (tab === "jobs") renderJobsTab(app, tabSlot);
    else if (tab === "superusers") renderSuperusersTab(app, tabSlot);
    else if (tab === "backups") renderBackupsTab(app, tabSlot);
    else if (tab === "logs") renderLogsTab(app, tabSlot, alertSlot, requestedView);
    else if (tab === "delete") renderDeleteTab(app, tabSlot);
  }

  /* Delete app: the app's own tab, holding the danger zone. */
  function renderDeleteTab(app, slot) {
    slot.appendChild(el("div", { class: "stack delete-tab" }, buildDangerZone(app)));
  }

  /* The app's Backups tab: its own card of backup history. */
  function renderBackupsTab(app, slot) {
    slot.appendChild(buildBackupsCard(app));
  }

  /* Releases: the app's own tab, with resource usage (what it uses, and its
   * scheduled-job status) below the list. */
  function renderReleasesSection(app, slot, alertSlot, refreshHead) {
    var wrap = el("div", { class: "stack" });
    var releasesCard = el("section", { class: "card releases-card", id: "releases", "aria-label": "Releases" });
    wrap.appendChild(releasesCard);
    renderReleasesTab(app, releasesCard, alertSlot, refreshHead);
    wrap.appendChild(buildResourcesCard(app));
    slot.appendChild(wrap);
  }

  /* Scheduled jobs: the app's own PocketBase cron jobs and whether the app is kept
   * awake for them. */
  function renderJobsTab(app, slot) {
    slot.appendChild(el("div", { class: "stack jobs-tab" }, buildJobsCard(app)));
  }

  /* Settings: hostnames (where the app answers), the PLATFORM_* settings and managed access. */
  async function renderSettingsTab(app, slot, alertSlot) {
    var wrap = el("div", { class: "stack settings-tab" });
    var loading = el("p", { class: "muted" }, "Loading settings…");
    wrap.appendChild(loading);
    slot.appendChild(wrap);
    var data;
    var hostSettings;
    var hostStatus;
    try {
      [data, hostSettings, hostStatus] = await Promise.all([
        transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/variables"),
        transport.request("/api/v1/host/settings").catch(function () { return {}; }),
        transport.request("/api/v1/host/status").catch(function () { return null; }),
      ]);
    } catch (err) {
      wrap.replaceChildren(errorAlert(err));
      return;
    }
    wrap.replaceChildren();
    wrap.appendChild(buildHostnamesCard(app, function () { renderApp(app.id, "settings"); }));
    var settingsCard = el("div", { class: "card" });
    wrap.appendChild(settingsCard);
    renderPlatformSettings(app, settingsCard, data, alertSlot, hostSettings || {}, hostStatus && hostStatus.memory_total_bytes);
    wrap.appendChild(buildManagedAccessCard(app, alertSlot));
    renderAppMailCard(app, wrap, alertSlot);
  }

  /* D110: the app's managed PocketBase access, with the host-only action. The dialog says
   * what will really change for this app, including host mail when it is on. */
  function buildManagedAccessCard(app, alertSlot) {
    var on = !managedAccessOff(app);
    var card = el("div", { class: "card stack managed-access-card", "aria-label": "Managed access" },
      el("h2", null, "Managed access"),
      el("p", { class: "muted small" }, on
        ? "On: " + productLabel() + " manages users, data, settings and email in this app with its own PocketBase account."
        : "Off: PocketBase runs stock and " + productLabel() + " has no account in it."));
    if (!isHostCaller()) return card;
    var id = encodeURIComponent(app.id);
    var button = el("button", { type: "button", class: "button" + (on ? " danger" : " primary") },
      on ? "Remove managed access" : "Create managed access");
    card.appendChild(el("div", { class: "form-actions" }, button));
    button.addEventListener("click", async function () {
      var mailOn = false;
      if (on) {
        try { mailOn = !!(await transport.request("/api/v1/apps/" + id + "/mail")).use_host_mail; } catch (err) { mailOn = false; }
      }
      var body = on
        ? productLabel() + "'s account is deleted and one-click admin stops. Human superusers, app data, settings encryption and public admin access stay as they are. " +
          (mailOn ? "Host mail is on and will be switched off: its credential is revoked and the app's SMTP settings are cleared. " : "Any SMTP settings you set in PocketBase stay as they are. ") +
          "The app restarts once."
        : productLabel() + " creates its own PocketBase account in " + app.id + ", which turns on one-click admin and user, data, settings and email controls. The app restarts once.";
      confirmDialog({
        title: (on ? "Remove" : "Create") + " managed access for " + app.id + "?",
        body: body,
        confirmLabel: on ? "Remove managed access" : "Create managed access",
        danger: on,
        action: async function () {
          await transport.request("/api/v1/apps/" + id + "/managed-access", { method: "PUT", body: { enabled: !on } });
          toast("success", on ? "Managed access removed." : "Managed access created.");
        },
      }).then(function (done) {
        if (done) renderApp(app.id, "settings");
      });
    });
    return card;
  }

  /* An SVG bar: CSS may not set widths inline under this page's CSP, but SVG
   * geometry attributes are markup. `parts` is [{ value, className }] summed
   * against `total`; a non-zero part keeps a sliver so it never vanishes. */
  function meterBar(parts, total, label) {
    var ns = "http://www.w3.org/2000/svg";
    var svg = document.createElementNS(ns, "svg");
    svg.setAttribute("class", "meter");
    svg.setAttribute("viewBox", "0 0 100 8");
    svg.setAttribute("preserveAspectRatio", "none");
    svg.setAttribute("role", "img");
    svg.setAttribute("aria-label", label);
    var track = document.createElementNS(ns, "rect");
    track.setAttribute("class", "meter-track");
    track.setAttribute("width", "100");
    track.setAttribute("height", "8");
    svg.appendChild(track);
    var x = 0;
    parts.forEach(function (p) {
      if (!p.value || !total) return;
      var w = Math.max(0.8, Math.min(100 - x, (p.value / total) * 100));
      if (w <= 0) return;
      var r = document.createElementNS(ns, "rect");
      r.setAttribute("class", "meter-fill " + (p.className || ""));
      r.setAttribute("x", String(x));
      r.setAttribute("width", String(w));
      r.setAttribute("height", "8");
      svg.appendChild(r);
      x += w;
    });
    return el("div", { class: "meter-wrap" }, svg);
  }

  /* Without an allowance: one short bar per kind, sized against the largest kind, each
   * with its label and size. It reads as a breakdown of the storage, not as a gauge. */
  function compositionBars(rows) {
    var ns = "http://www.w3.org/2000/svg";
    var max = Math.max.apply(null, rows.map(function (r) { return r.value || 0; }).concat([1]));
    var wrap = el("div", { class: "composition", role: "img", "aria-label": rows.map(function (r) {
      return r.label + " " + api.formatBytes(r.value || 0);
    }).join(", ") });
    rows.forEach(function (r) {
      var svg = document.createElementNS(ns, "svg");
      svg.setAttribute("class", "meter composition-bar");
      svg.setAttribute("viewBox", "0 0 100 6");
      svg.setAttribute("preserveAspectRatio", "none");
      svg.setAttribute("aria-hidden", "true");
      var track = document.createElementNS(ns, "rect");
      track.setAttribute("class", "meter-track");
      track.setAttribute("width", "100");
      track.setAttribute("height", "6");
      track.setAttribute("rx", "2");
      svg.appendChild(track);
      if (r.value) {
        var fill = document.createElementNS(ns, "rect");
        fill.setAttribute("class", "meter-fill " + r.className);
        fill.setAttribute("width", String(Math.max(1.5, Math.round((r.value / max) * 1000) / 10)));
        fill.setAttribute("height", "6");
        fill.setAttribute("rx", "2");
        svg.appendChild(fill);
      }
      wrap.appendChild(el("div", { class: "composition-row" },
        el("span", { class: "composition-label" }, el("span", { class: "swatch " + r.className, "aria-hidden": "true" }), r.label),
        svg,
        el("strong", { class: "composition-size" }, api.formatBytes(r.value || 0))));
    });
    return wrap;
  }

  function buildResourcesCard(app) {
    var res = app.resources;
    var card = el("section", { class: "card resources-card", "aria-label": "Resources" });
    card.appendChild(el("div", { class: "card-head" }, el("h2", null, "Resources"),
      el("span", { class: "muted small" }, res ? "Sampled " + api.formatAgo(new Date().toISOString()) : "")));
    if (!res) {
      card.appendChild(el("p", { class: "muted" }, "Refresh to check resource usage."));
      return card;
    }
    var storage = res.storage_bytes || {};
    var gauges = el("div", { class: "gauges" });

    var rss = res.rss_bytes || 0;
    var memLimit = res.memory_limit_bytes || 0;
    gauges.appendChild(el("div", { class: "gauge" },
      el("div", { class: "gauge-label" }, "Memory"),
      el("div", { class: "gauge-value" }, rss ? api.formatBytes(rss) : "—"),
      memLimit ? meterBar([{ value: rss, className: rss / memLimit > 0.85 ? "hot" : "" }], memLimit, "Memory: " + api.formatBytes(rss) + " of " + api.formatBytes(memLimit)) : null,
      el("div", { class: "gauge-note" }, memLimit ? "of " + api.formatBytes(memLimit) + " limit" : "No memory limit")));

    var cpu = res.cpu_percent;
    var hasCpu = cpu !== null && cpu !== undefined;
    gauges.appendChild(el("div", { class: "gauge" },
      el("div", { class: "gauge-label" }, "CPU"),
      el("div", { class: "gauge-value" }, hasCpu ? Math.round(cpu * 10) / 10 + "%" : "—"),
      hasCpu ? meterBar([{ value: cpu, className: cpu > 85 ? "hot" : "" }], 100, "CPU " + Math.round(cpu) + "%, about 30 s average") : null,
      el("div", { class: "gauge-note" }, hasCpu ? "of one core, ~30 s average" : "Not running")));

    var data = storage.data || 0;
    var rel = storage.releases || 0;
    var logs = storage.logs || 0;
    var used = data + rel + logs;
    var allowance = res.storage_allowance_bytes || 0;
    var legend = el("ul", { class: "legend" },
      el("li", null, el("span", { class: "swatch data", "aria-hidden": "true" }), "Data ", el("strong", null, api.formatBytes(data))),
      el("li", null, el("span", { class: "swatch releases", "aria-hidden": "true" }), "Releases ", el("strong", null, api.formatBytes(rel))),
      el("li", null, el("span", { class: "swatch logs", "aria-hidden": "true" }), "Logs ", el("strong", null, api.formatBytes(logs))));
    // With an allowance the bar shows how much of it is used. Without one there is no
    // capacity to be "nearly full" of: the storage is shown as what it is made of, one bar
    // per kind, sized against the largest kind and never a full-width gauge (no fake %).
    gauges.appendChild(el("div", { class: "gauge gauge-wide" },
      el("div", { class: "gauge-label" }, allowance ? "Storage" : "Storage used"),
      el("div", { class: "gauge-value" }, api.formatBytes(used)),
      allowance
        ? meterBar([{ value: data, className: "data" }, { value: rel, className: "releases" }, { value: logs, className: "logs" }], allowance,
          "Storage: data " + api.formatBytes(data) + ", releases " + api.formatBytes(rel) + ", logs " + api.formatBytes(logs))
        : compositionBars([
          { label: "Data", value: data, className: "data" },
          { label: "Releases", value: rel, className: "releases" },
          { label: "Logs", value: logs, className: "logs" },
        ]),
      allowance
        ? el("div", { class: "gauge-note" }, "of " + api.formatBytes(allowance) + " allowance")
        : el("div", { class: "gauge-note" }, "No allowance set, so there is no limit"),
      allowance ? legend : null));
    card.appendChild(gauges);
    if (res.storage_over_allowance) {
      card.appendChild(alertBox("warning", "Over storage allowance", "Workers over the limit are stopped and may restart after a cooldown."));
    }

    card.appendChild(el("dl", { class: "activity" },
      el("div", null, el("dt", null, "Uptime"), el("dd", null, res.uptime_seconds ? api.formatDuration(res.uptime_seconds) : "—")),
      el("div", null, el("dt", null, "Requests in flight"), el("dd", null, String(res.http_inflight !== undefined ? res.http_inflight : "—"))),
      el("div", null, el("dt", null, "Live streams"), el("dd", null, String(res.sse_streams !== undefined ? res.sse_streams : "—"))),
      el("div", { title: api.formatDateTime(res.last_activity_at) }, el("dt", null, "Last activity"), el("dd", null, res.last_activity_at ? api.formatAgo(res.last_activity_at) : "—")),
      el("div", { title: res.next_wake_at ? api.formatDateTime(res.next_wake_at) : "" }, el("dt", null, "Next wake"), el("dd", null, res.next_wake_at ? api.formatUntil(Date.parse(res.next_wake_at)) : "—"))));
    return card;
  }

  /* "Fri 22:10" within the week, "21 Jan, 09:30" beyond it; the host zone, else local. */
  function shortWhen(ms, now) {
    var d = new Date(ms);
    var soon = ms - now < 6 * 86400000;
    try {
      return d.toLocaleString(undefined, api.zoned(soon
        ? { weekday: "short", hour: "2-digit", minute: "2-digit" }
        : { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }));
    } catch (e) {
      return d.toISOString().slice(0, 16).replace("T", " ");
    }
  }

  var JOB_STATUS_LABEL = { scheduled: "schedules detected", "always-on-fallback": "always-on fallback" };

  /* The app's own PocketBase cron jobs, one row each: what runs, when in words,
   * the raw expression, and a live countdown to the next run (in UTC, as PocketBase). */
  function buildJobsCard(app) {
    var jobs = app.resources && app.resources.scheduled_jobs;
    var card = el("section", { class: "card jobs-card", "aria-label": "Scheduled jobs" });
    var headBadges = el("div", { class: "card-head-actions" });
    card.appendChild(el("div", { class: "card-head" }, el("h2", null, "Scheduled jobs"), headBadges));
    if (!jobs) {
      card.appendChild(el("p", { class: "muted" }, app.resources ? "This app reports no scheduled jobs." : "Refresh to check scheduled jobs."));
      return card;
    }
    if (jobs.status && jobs.status !== "none") headBadges.appendChild(titled(badge(JOB_STATUS_LABEL[jobs.status] || jobs.status, jobs.status === "scheduled" ? "info" : ""), "Scheduling status: " + jobs.status + (jobs.status === "scheduled" ? " (wake or keep-awake is decided by host settings and app mode)" : "")));
    if (jobs.running) headBadges.appendChild(badge(jobs.running + " running", "ok"));
    if (jobs.reason) card.appendChild(el("p", { class: "small muted" }, jobs.reason));
    var list = (jobs.jobs || []).map(function (job) { return { job: job, next: api.nextCronRun(job.expression) }; });
    if (!list.length) {
      card.appendChild(el("p", { class: "muted empty-note" }, "The active release registers no scheduled jobs."));
      return card;
    }
    list.sort(function (a, b) { return (a.next === null ? Infinity : a.next) - (b.next === null ? Infinity : b.next); });
    var table = el("table", { class: "table jobs-table", "aria-label": "Scheduled jobs" });
    table.appendChild(el("thead", null, el("tr", null, el("th", null, "Job"), el("th", null, "Runs"), el("th", null, "Next run"), el("th", { class: "sort-blank" }, ""))));
    var body = table.createTBody();
    var countdowns = [];
    list.forEach(function (item) {
      var until = el("span", { class: "job-until" });
      var at = el("span", { class: "job-at" });
      countdowns.push({ item: item, until: until, at: at });
      body.appendChild(el("tr", null,
        el("td", { class: "mono job-id" }, item.job.id),
        el("td", { class: "job-when" }, el("span", null, api.describeJobSchedule(item.job.expression)), el("code", { class: "cron" }, item.job.expression)),
        el("td", { class: "job-next", "data-sort": String(item.next === null ? "" : item.next) }, until),
        el("td", { class: "job-next-at", title: item.next === null ? "" : api.formatDateTime(new Date(item.next).toISOString()) }, at)));
    });
    function tick() {
      var now = Date.now();
      countdowns.forEach(function (c) {
        if (c.item.next !== null && c.item.next <= now) c.item.next = api.nextCronRun(c.item.job.expression, now);
        updateText(c.until, c.item.next === null ? "never" : api.formatUntil(c.item.next, now));
        updateText(c.at, c.item.next === null ? "" : shortWhen(c.item.next, now));
      });
    }
    tick();
    var timer = setInterval(function () {
      if (!table.isConnected) { clearInterval(timer); return; }
      tick();
    }, 15000);
    card.appendChild(el("div", { class: "table-wrap" }, table));
    card.appendChild(el("p", { class: "small muted table-foot" }, "Schedules are read in UTC, as PocketBase runs them; next-run times show in your local time."));
    return card;
  }

  /* ---------- Backups (D59, D80, D83) ---------- */

  /* Backup policy is host-level (D83): the Backups page owns schedules and the deploy
   * policy, and an app's page shows its own history beside a read-only summary of the
   * policies that apply. One selector and one history table serve both. */

  var BACKUP_TYPE_LABELS = { manual: "Manual", scheduled: "Scheduled", deploy: "Deploy" };
  var BACKUP_TYPE_KINDS = { manual: "", scheduled: "info", deploy: "" };

  function backupContents(variables, data) {
    var badges = [badge("Core", "")];
    if (variables) badges.push(badge("Variables"));
    if (data) badges.push(badge("Data", ""));
    return el.apply(null, ["td", { class: "backup-contents", "data-label": "Contents" }].concat(badges));
  }

  function wholeNumber(input, label, lo, hi) {
    var n = Number(input.value);
    if (input.value.trim() === "" || !Number.isInteger(n) || n < lo || n > hi) throw new Error(label + " must be a whole number from " + lo + " to " + hi + ".");
    return n;
  }

  /* All apps, or the chosen ones included or excluded. Returns the node and a reader. */
  function appSelector(appIds, current) {
    var mode = choiceInput(
      [
        { value: "all", label: "All apps" },
        { value: "include", label: "Only these" },
        { value: "exclude", label: "All except these" },
      ],
      current.selection
    );
    mode.setAttribute("aria-label", "Which apps");
    var boxes = appIds.map(function (id) {
      return { id: id, box: checkbox(id, current.apps.indexOf(id) >= 0) };
    });
    var list = el("div", { class: "app-picker" });
    boxes.forEach(function (b) { list.appendChild(b.box.label); });
    if (!boxes.length) list.appendChild(el("span", { class: "muted small" }, "No apps yet."));
    function sync() { list.hidden = mode.value === "all"; }
    mode.addEventListener("change", sync);
    sync();
    return {
      node: el("div", { class: "stack" }, mode, list),
      value: function () {
        var chosen = mode.value === "all" ? [] : boxes.filter(function (b) { return b.box.input.checked; }).map(function (b) { return b.id; });
        if (mode.value === "include" && !chosen.length) throw new Error("Select at least one app, or choose All apps.");
        return { selection: mode.value, apps: chosen };
      },
    };
  }

  /* The shared history table. `opts`: showApp, reload(), restored() (default reload), empty. */
  function backupTable(rows, opts) {
    var heads = (opts.showApp ? ["App"] : []).concat(["Created", "Type", "Location", "Contents", "Size", "Notes", ""]);
    var table = el("table", { class: "table backup-table" + (opts.showApp ? "" : " no-app") });
    table.appendChild(el("thead", null, el("tr", null, heads.map(function (h) {
      return el("th", { class: h ? null : "sort-blank" }, h);
    }))));
    var body = el("tbody");
    if (!rows.length) body.appendChild(fillerRow(heads.length, opts.empty || "No backups yet."));
    rows.forEach(function (row) {
      var storage = storageLabel(row.storage);
      var downloadBtn = el("button", { type: "button", class: "button small" }, "Download");
      var restoreBtn = el("button", { type: "button", class: "button small" }, "Restore…");
      var notesBtn = el("button", { type: "button", class: "button small" }, "Notes");
      var deleteBtn = el("button", { type: "button", class: "button small danger" }, "Delete…");
      downloadBtn.addEventListener("click", function () { downloadBackup(row, downloadBtn, opts); });
      restoreBtn.addEventListener("click", function () { openBackupRestore(row, opts); });
      notesBtn.addEventListener("click", function () { openBackupNotes(row, opts); });
      deleteBtn.addEventListener("click", function () { openBackupDelete(row, opts); });
      var tr = el("tr", null);
      if (opts.showApp) tr.appendChild(el("td", null, el("a", { href: "#/apps/" + encodeURIComponent(row.app_id) }, row.app_id)));
      tr.appendChild(datedCell(row.created_at, opts.offset === undefined ? api.formatDateTime(row.created_at) : api.formatHostTime(row.created_at, opts.offset)));
      tr.appendChild(el("td", { "data-label": "Type" }, badge(BACKUP_TYPE_LABELS[row.type] || row.type, BACKUP_TYPE_KINDS[row.type])));
      tr.appendChild(el("td", { "data-label": "Location", class: "backup-location" }, storage));
      tr.appendChild(backupContents(row.variables, row.data));
      tr.appendChild(el("td", { "data-sort": String(row.size_bytes), title: row.storage === "remote_restic" ? "Snapshot size before deduplication" : "Local ZIP size" }, api.formatBytes(row.size_bytes)));
      tr.appendChild(el("td", { class: "backup-notes", title: row.notes || "" }, row.notes || el("span", { class: "muted" }, "—")));
      tr.appendChild(el("td", { class: "backup-actions" }, downloadBtn, restoreBtn, notesBtn, deleteBtn));
      body.appendChild(tr);
    });
    table.appendChild(body);
    return el("div", { class: "table-wrap" }, table);
  }

  function backupUrl(row) {
    return "/api/v1/apps/" + encodeURIComponent(row.app_id) + "/backups/" + encodeURIComponent(row.id);
  }

  async function downloadBackup(row, button, opts) {
    setBusy(button, true, "Downloading…");
    try {
      var result = await transport.request(backupUrl(row) + "/download", { responseType: "blob" });
      downloadBlob(result.blob, result.filename || row.app_id + "-" + row.short_id + ".zip");
    } catch (err) {
      toast("error", api.messageOf(err));
    } finally {
      setBusy(button, false);
    }
  }

  function openBackupDelete(row, opts) {
    confirmDialog({
      title: "Delete the backup from " + api.formatDateTime(row.created_at) + "?",
      body: el("div", null, el("p", null, row.storage === "remote_restic" ? "The snapshot is removed from the remote repository. This cannot be undone." : "The archive file is removed from the host. This cannot be undone."), el("p", { class: "mono small" }, row.app_id + " · backup " + row.id)),
      confirmLabel: "Delete backup",
      danger: true,
      action: async function () {
        await transport.request(backupUrl(row), { method: "DELETE" });
        toast("success", "Deleted backup " + row.short_id + ".");
      },
    }).then(function (done) {
      if (done) opts.reload();
    });
  }

  function openBackupNotes(row, opts) {
    var notes = el("textarea", { maxlength: "500", rows: "3" });
    notes.value = row.notes || "";
    formDialog({
      title: "Notes for the backup from " + api.formatDateTime(row.created_at),
      saveLabel: "Save notes",
      nodes: [field("Notes", notes, "Kept in the host database only; the archive is not changed.")],
      action: async function () {
        await transport.request(backupUrl(row), { method: "PATCH", body: { notes: notes.value } });
        toast("success", "Notes saved.");
        opts.reload();
      },
    });
  }

  function openBackupRestore(row, opts) {
    var boxes = {
      variables: checkbox("Variables — replace this app's variables with the archive's", row.variables),
      data: checkbox("Data — replace pb_data with the archive's copy", row.data),
    };
    boxes.variables.input.disabled = !row.variables;
    boxes.data.input.disabled = !row.data;
    confirmDialog({
      title: "Restore " + row.app_id + " from " + api.formatDateTime(row.created_at) + "?",
      body: el(
        "div",
        null,
        el("p", null, "Restores release " + api.versionLabel(row.release) + " (" + (BACKUP_TYPE_LABELS[row.type] || row.type).toLowerCase() + " backup) over this app. The app stops briefly while the archive is verified; if the restored app does not start, the previous release, configuration, data, identity and variables are put back."),
        row.pocketbase ? el("p", { class: "small muted" }, "Restoring the data also returns the app to PocketBase " + row.pocketbase + ", the version it was captured with.") : null,
        el("div", { class: "stack" }, boxes.variables.label, boxes.data.label),
        el("p", { class: "small muted" }, "Anything written after that moment is lost for the parts you restore. Host keys, routes and backup policy stay unchanged."),
        el("p", { class: "mono small" }, "backup " + row.id)
      ),
      confirmLabel: "Restore this backup",
      action: async function () {
        var result = await transport.request("/api/v1/apps/" + encodeURIComponent(row.app_id) + "/restores", {
          method: "POST",
          body: { id: row.id, confirm: true, variables: boxes.variables.input.checked, data: boxes.data.input.checked },
        });
        toast("success", "Restored backup " + row.short_id + " (" + api.versionLabel(result.release) + ") over " + api.versionLabel(result.previous_release) + ".");
      },
    }).then(function (done) {
      if (done) (opts.restored || opts.reload)();
    });
  }

  /* An app's own page: create, import and its history, with the host policies that apply
   * shown read-only. The card reads platform state only; a running backup cannot stall it
   * because no archive is opened for a read. */
  function buildBackupsCard(app) {
    var card = el("div", { class: "card" });
    var base = "/api/v1/apps/" + encodeURIComponent(app.id) + "/backups";
    var createBtn = el("button", { type: "button", class: "button primary small" }, "Create backup");
    var importBtn = el("button", { type: "button", class: "button small" }, "Import");
    card.appendChild(el("div", { class: "row card-head" }, el("h2", null, "Backups"), el("div", { class: "card-head-actions" }, createBtn, importBtn)));
    var alertSlot = el("div", null);
    var policySlot = el("div", null);
    var tableSlot = el("div", null);
    card.appendChild(alertSlot);
    card.appendChild(policySlot);
    card.appendChild(tableSlot);
    var tz = "UTC";

    function load() {
      alertSlot.textContent = "";
      transport
        .request(base)
        .then(function (data) {
          tz = data.timezone;
          renderPolicies(data);
          tableSlot.textContent = "";
          tableSlot.appendChild(
            backupTable(data.backups || [], {
              showApp: false,
              compact: true,
              reload: load,
              restored: function () { renderApp(app.id, "backups"); },
              empty: "No backups yet. Create one, or add a schedule on the Backups page.",
            })
          );
        })
        .catch(function (err) { alertSlot.appendChild(errorAlert(err)); });
    }

    function renderPolicies(data) {
      policySlot.textContent = "";
      var lines = [];
      (data.policies.schedules || []).forEach(function (s) {
        lines.push(
          el("li", null, el("strong", null, s.name), " — " + api.describeCron(s.cron) + ", keeps " + s.keep + (s.enabled ? "" : " (disabled)"))
        );
      });
      var d = data.policies.deploy;
      lines.push(el("li", null, el("strong", null, "Deploy"), d.enabled ? " — before each activation, keeps " + d.keep : " — off for this app"));
      policySlot.appendChild(
        el("div", { class: "backup-policies" },
          el("p", { class: "muted small" }, "Schedule times use " + tz + ". Manage schedules on the ", el("a", { href: "#/backups" }, "Backups page"), "."),
          el("ul", { class: "small" }, lines))
      );
    }

    function openCreate() {
      var variables = checkbox("Variables — every ordinary and secret value", true);
      var data = checkbox("Data — pb_data: PocketBase databases and local uploads", true);
      var notes = textInput({ maxlength: 500, placeholder: "optional" });
      var dl = checkbox("Download when done", false);
      formDialog({
        title: "Create backup",
        saveLabel: "Create backup",
        busyLabel: "Backing up…",
        nodes: [
          el("p", { class: "muted small" }, "The app pauses briefly. The release and app settings are always included."),
          el("div", { class: "stack" }, variables.label, data.label),
          field("Notes", notes),
          alertBox("warning", null, "Archives are unencrypted when saved as Local ZIP or downloaded. Protect these copies because they may contain credentials and secrets."),
          el("div", { class: "stack" }, dl.label),
        ],
        action: async function () {
          var created = await transport.request(base, { method: "POST", body: { variables: variables.input.checked, data: data.input.checked, notes: notes.value } });
          toast("success", "Backup " + created.short_id + " created.");
          load();
          if (dl.input.checked) {
            try {
              var result = await transport.request(base + "/" + encodeURIComponent(created.id) + "/download", { responseType: "blob" });
              downloadBlob(result.blob, result.filename || app.id + "-" + created.short_id + ".zip");
            } catch (err) {
              toast("error", "Backup saved, but download failed. " + api.messageOf(err));
            }
          }
        },
      });
    }

    createBtn.addEventListener("click", openCreate);
    importBtn.addEventListener("click", function () { openAppImportDialog(app, load); });
    load();
    return card;
  }

  /* The calendar editor: presets, a time, weekdays, a day of the month, or a raw cron
   * expression. It only writes the expression; the server's engine says when it next runs. */
  function buildCalendar(initialCron, tz) {
    var state = api.calendarFromCron(initialCron);
    var presets = [
      { label: "Hourly", set: { mode: "hourly", minute: 0 } },
      { label: "Daily", set: { mode: "daily", hour: 3, minute: 0, days: [0, 1, 2, 3, 4, 5, 6] } },
      { label: "Weekdays", set: { mode: "daily", hour: 2, minute: 0, days: [1, 2, 3, 4, 5] } },
      { label: "Weekly", set: { mode: "daily", hour: 3, minute: 0, days: [0] } },
      { label: "Monthly", set: { mode: "monthly", hour: 3, minute: 0, dom: 1 } },
      { label: "Custom", set: { mode: "custom" } },
    ];
    var root = el("div", { class: "cal" });
    var presetRow = el("div", { class: "cal-presets", role: "group", "aria-label": "Schedule presets" });
    var controls = el("div", { class: "cal-controls" });
    var summary = el("p", { class: "cal-summary" });
    var nextRuns = el("p", { class: "muted small" });
    root.appendChild(presetRow);
    root.appendChild(controls);
    root.appendChild(summary);
    root.appendChild(nextRuns);
    var ticket = 0;

    function sameDays(a, b) { return a.slice().sort().join() === b.join(); }
    function activePreset() {
      if (state.mode === "custom") return "Custom";
      if (state.mode === "hourly") return "Hourly";
      if (state.mode === "monthly") return "Monthly";
      if (sameDays(state.days, [0, 1, 2, 3, 4, 5, 6])) return "Daily";
      if (sameDays(state.days, [1, 2, 3, 4, 5])) return "Weekdays";
      if (sameDays(state.days, [0])) return "Weekly";
      return "";
    }
    function cron() { return api.cronFromCalendar(state); }
    function timeValue() { return String(state.hour).padStart(2, "0") + ":" + String(state.minute).padStart(2, "0"); }

    function drawPresets() {
      presetRow.textContent = "";
      var active = activePreset();
      presets.forEach(function (p) {
        var b = el("button", { type: "button", class: "chip", "aria-pressed": String(p.label === active) }, p.label);
        b.addEventListener("click", function () {
          if (p.set.mode === "custom") state.cron = cron();
          Object.keys(p.set).forEach(function (k) { state[k] = p.set[k]; });
          drawAll();
        });
        presetRow.appendChild(b);
      });
    }

    function timeField() {
      var t = el("input", { type: "time", value: timeValue(), required: "true" });
      t.addEventListener("change", function () {
        var m = /^(\d{1,2}):(\d{2})/.exec(t.value);
        if (m) { state.hour = Number(m[1]); state.minute = Number(m[2]); }
        drawSummary();
      });
      return field("Time", t);
    }

    function drawControls() {
      controls.textContent = "";
      if (state.mode === "hourly") {
        var minute = textInput({ type: "number", value: String(state.minute) });
        minute.min = "0";
        minute.max = "59";
        minute.addEventListener("change", function () {
          var n = Number(minute.value);
          state.minute = Number.isInteger(n) && n >= 0 && n <= 59 ? n : 0;
          minute.value = String(state.minute);
          drawSummary();
        });
        controls.appendChild(field("Minutes past the hour", minute));
      } else if (state.mode === "custom") {
        var raw = textInput({ value: state.cron || cron(), placeholder: "0 3 * * *" });
        raw.classList.add("mono");
        raw.setAttribute("aria-label", "Cron expression");
        raw.addEventListener("input", function () { state.cron = raw.value; drawSummary(); });
        controls.appendChild(field("Cron expression", raw, "Five fields: minute, hour, day of month, month, weekday."));
      } else {
        controls.appendChild(timeField());
        if (state.mode === "monthly") {
          var dom = textInput({ type: "number", value: String(state.dom) });
          dom.min = "1";
          dom.max = "31";
          dom.addEventListener("change", function () {
            var n = Number(dom.value);
            state.dom = Number.isInteger(n) && n >= 1 && n <= 31 ? n : 1;
            dom.value = String(state.dom);
            drawSummary();
          });
          controls.appendChild(field("Day of the month", dom, "A month without that day is skipped."));
        } else {
          var days = el("div", { class: "weekdays", role: "group", "aria-label": "Weekdays" });
          [1, 2, 3, 4, 5, 6, 0].forEach(function (d) {
            var on = state.days.indexOf(d) >= 0;
            var b = el("button", { type: "button", class: "chip", "aria-pressed": String(on), title: api.WEEKDAY_NAMES[d] }, api.WEEKDAY_NAMES[d].slice(0, 3));
            b.addEventListener("click", function () {
              var now = state.days.indexOf(d) >= 0;
              // At least one day stays selected.
              if (now && state.days.length === 1) return;
              state.days = now ? state.days.filter(function (x) { return x !== d; }) : state.days.concat([d]);
              drawAll();
            });
            days.appendChild(b);
          });
          controls.appendChild(el("div", { class: "field-block" }, "Days", days));
        }
      }
    }

    function drawSummary() {
      var c = cron();
      summary.textContent = api.describeCron(c);
      summary.appendChild(el("span", { class: "mono small muted cal-cron" }, c));
      var mine = ++ticket;
      transport
        .request("/api/v1/backup-schedules/preview?cron=" + encodeURIComponent(c))
        .then(function (r) {
          if (mine !== ticket) return;
          nextRuns.textContent = r.next_runs.length ? "Next: " + r.next_runs.map(function (t) { return api.formatHostTime(t, r.utc_offset_seconds); }).join(" · ") + " (" + r.timezone + ")" : "Never runs.";
        })
        .catch(function () {
          if (mine === ticket) nextRuns.textContent = "Not a valid cron expression.";
        });
    }

    function drawAll() { drawPresets(); drawControls(); drawSummary(); }
    drawAll();
    return { node: el("div", { class: "field-block" }, "Schedule (" + tz + ")", root), cron: cron };
  }

  function lastResultCell(s, offset) {
    // The row sorts by when the run happened, then by outcome; "Not run yet" has no
    // timestamp and so sorts as the smallest value.
    var cell = el("td", { "data-sort": s.last_run_at || null, "data-label": "Last result" });
    if (!s.last_result) {
      cell.appendChild(el("span", { class: "muted" }, "Not run yet"));
      return cell;
    }
    var kind = s.last_result === "ok" ? "ok" : s.last_result === "failed" ? "bad" : "";
    cell.appendChild(el("div", { class: "last-result-head" },
      badge(s.last_result === "ok" ? "OK" : s.last_result === "failed" ? "Failed" : "Skipped", kind),
      el("span", { class: "small muted" }, api.formatHostTime(s.last_run_at, offset))));
    if (s.last_result !== "ok" && s.last_detail) {
      cell.appendChild(el("details", { class: "result-details" },
        el("summary", { class: "small" }, "Details"),
        el("p", { class: "small result-detail" }, s.last_detail)));
    }
    return cell;
  }

  /* An empty deploy policy form is a single line, and the history gets its own row with
   * the filters it already had: the page compresses without losing a control. */

  function storageLabel(storage) {
    return storage === "remote_restic" ? "Remote Restic" : "Local ZIP";
  }

  function openRepositoryDialog(offset) {
    var slot = el("div", { class: "stack" });
    var refresh = el("button", { class: "button small", type: "button" }, "Refresh snapshots");

    function section(title, groups, current) {
      var body = el("div", { class: "stack" }, el("h3", null, title));
      if (!groups.size) body.appendChild(el("p", { class: "muted small" }, "No snapshots."));
      groups.forEach(function (rows, uuid) {
        var first = rows[0];
        var recover = el("button", { class: "button small", type: "button" }, "Recover app…");
        recover.addEventListener("click", function () { openImportDialog(rows, offset); });
        var actions = el("div", { class: "card-head-actions" }, recover);
        if (current) actions.prepend(el("a", { href: "#/apps/" + encodeURIComponent(first.local_app_id) + "?tab=backups" }, "Manage backups"));
        var contents = el("div", { class: "stack" }, el("div", { class: "row" },
          el("code", { class: "small" }, uuid), actions));
        var details = el("details", { class: "card" }, el("summary", null,
          el("div", { class: "summary-text" },
            (first.local_app_id || first.app_id) + " · " + rows.length + (rows.length === 1 ? " snapshot" : " snapshots"),
            el("span", { class: "app-host" }, first.hostname + " · " + api.formatHostTime(first.created_at, offset) + " · " + uuid.slice(0, 8)))), contents);
        rows.forEach(function (row) {
          contents.appendChild(el("div", { class: "row small" },
            el("span", null, api.formatHostTime(row.created_at, offset)),
            el("span", { class: "app-host" }, row.hostname), el("span", null, row.trigger === "pre_activation" ? "Deploy" : row.trigger),
            el("code", null, row.id.slice(0, 8))));
        });
        body.appendChild(details);
      });
      return body;
    }

    async function reload() {
      setBusy(refresh, true, "Loading snapshots…");
      try {
        var result = await transport.request("/api/v1/backup-snapshots");
        var current = new Map(), other = new Map();
        result.snapshots.forEach(function (row) {
          var groups = row.local_app_id ? current : other;
          if (!groups.has(row.app_uuid)) groups.set(row.app_uuid, []);
          groups.get(row.app_uuid).push(row);
        });
        slot.replaceChildren(section("Other applications", other, false), section("Current applications", current, true));
      } catch (err) { slot.replaceChildren(errorAlert(err)); }
      finally { setBusy(refresh, false); }
    }
    refresh.addEventListener("click", reload);
    infoDialog("Recover from repository", [el("div", { class: "stack repository-list" }, el("div", { class: "row" }, refresh), slot)]);
    reload();
  }

  /* D83: the two host-wide backup settings in one dialog, opened from the Backups
   * page head: the storage destination and the deploy policy. Saving only patches
   * the destination when the operator changed it, so a deploy-only edit never asks
   * for Restic credentials again. */
  function openBackupSettingsDialog(cfg, deploy, appIds, onSaved) {
    var startStorage = cfg.storage === "remote_restic" ? "remote_restic" : "local_zip";
    var choices = [
      { value: "local_zip", label: "Local ZIP", hint: "Stored on the host's data volume." },
      { value: "remote_restic", label: "Remote Restic", hint: "Stored in a Restic REST server (HTTP or HTTPS)." },
    ];
    var radios = choices.map(function (c) {
      var input = el("input", { type: "radio", name: "backup-storage", value: c.value, checked: false });
      input.checked = c.value === startStorage;
      var card = el("label", { class: "choice-card" },
        input,
        el("span", { class: "choice-text" }, el("strong", null, c.label), el("span", { class: "small muted" }, c.hint)));
      input.addEventListener("change", update);
      return { input: input, card: card };
    });
    function currentStorage() {
      return radios.filter(function (r) { return r.input.checked; })[0].input.value;
    }
    var replace = checkbox("Replace saved repository settings", false);
    var clear = checkbox("Clear saved repository settings (reconnect to access snapshots)", false);
    var url = textInput({ type: "url", placeholder: "https://backup.example.com/apps/" });
    var user = textInput();
    var password = textInput({ type: "password", autocomplete: "new-password" });
    var key = textInput({ type: "password", autocomplete: "new-password" });
    var fields = el("div", { class: "settings-fields stack" },
      field("Repository URL", url, "Use HTTPS to protect access credentials in transit."),
      el("div", { class: "form-grid" }, field("REST username (optional)", user), field("REST password (optional)", password)),
      field("Repository password", key, "An empty repository is initialized automatically."),
      alertBox("warning", null, "Save the URL, access credentials and repository password separately for recovery. Changing repositories leaves previous snapshots in their original location."));
    var autoBox = switchLine("Auto backup on deploy", deploy.enabled);
    var picker = appSelector(appIds, { selection: deploy.selection, apps: deploy.apps });
    var keep = textInput({ type: "number", value: String(deploy.keep) });
    keep.min = "1";
    keep.max = "100";
    function update() {
      var remote = currentStorage() === "remote_restic";
      clear.label.hidden = remote || !cfg.configured;
      replace.label.hidden = !remote || !cfg.configured;
      fields.hidden = !remote || (cfg.configured && !replace.input.checked);
    }
    replace.input.addEventListener("change", update);
    update();
    var storageSection = el("section", { class: "settings-section" },
      el("h3", null, "Storage"),
      el("div", { class: "choice-grid" }, radios.map(function (r) { return r.card; })),
      clear.label, replace.label, fields);
    var deploySection = el("section", { class: "settings-section" },
      el("h3", null, "Deploy backups"),
      el("p", { class: "small muted" }, "A failed backup blocks activation. First deployments are not backed up."),
      el("div", { class: "stack" }, autoBox.label, field("Apps", picker.node), field("Backups retained per app", keep, "Older deploy backups are removed after a new one is verified.")));
    formDialog({
      title: "Backup settings",
      confirmDiscard: true,
      saveLabel: "Save settings",
      nodes: [storageSection, deploySection],
      action: async function () {
        var chosen = currentStorage();
        var fieldsShown = !fields.hidden;
        var destChanged = false;
        if (fieldsShown) {
          if (!url.value.trim() || !key.value) throw new Error("Enter the repository URL and repository password.");
          if (!!user.value !== !!password.value) throw new Error("Enter both REST credentials or leave both blank.");
          destChanged = true;
        } else if (chosen === "local_zip" && clear.input.checked) {
          destChanged = true;
        } else if (chosen !== startStorage) {
          destChanged = true;
        }
        if (chosen === "remote_restic" && destChanged) {
          var destBody = {
            storage: "remote_restic",
            repository_url: url.value.trim(),
            repository_password: key.value,
          };
          if (user.value) { destBody.username = user.value; destBody.password = password.value; }
          await transport.request("/api/v1/backup-destination", { method: "PATCH", body: destBody });
        } else if (chosen === "local_zip" && destChanged) {
          var clearBody = { storage: "local_zip" };
          if (cfg.storage === "local_zip" && clear.input.checked) clearBody.clear = true;
          await transport.request("/api/v1/backup-destination", { method: "PATCH", body: clearBody });
        }
        var sel = picker.value();
        var deployBody = {
          enabled: autoBox.input.checked,
          selection: sel.selection,
          apps: sel.apps,
          keep: wholeNumber(keep, "Backups retained", 1, 100),
        };
        await transport.request("/api/v1/backup-deploy", { method: "PATCH", body: deployBody });
        toast("success", "Backup settings saved.");
        if (onSaved) onSaved(destChanged);
      },
    });
    radios.filter(function (r) { return r.input.checked; })[0].input.focus();
  }

  /* The host's Backups page (D83): schedules, the deploy policy and every backup. */
  async function renderBackups() {
    markNav("backups");
    var page = el("div", { class: "backups-page" });
    page.appendChild(pageHeader("Backups", null));
    var wrap = el("div", { class: "stack" });
    page.appendChild(wrap);
    replaceMain(page);
    wrap.appendChild(el("p", { class: "muted" }, "Loading backups…"));
    var schedulesBody, deploy, appsBody;
    try {
      var loaded = await Promise.all([
        transport.request("/api/v1/backup-schedules"),
        transport.request("/api/v1/backup-deploy"),
        transport.request("/api/v1/apps"),
        transport.request("/api/v1/backup-destination"),
      ]);
      schedulesBody = loaded[0];
      deploy = loaded[1];
      appsBody = loaded[2];
    } catch (err) {
      wrap.replaceChildren(errorAlert(err));
      return;
    }
    wrap.replaceChildren();
    var tz = schedulesBody.timezone;
    var appIds = (appsBody.apps || []).map(function (a) { return a.id; });
    var alertSlot = el("div", null);
    wrap.appendChild(alertSlot);

    var destination = loaded[3];
    /* ----- Scheduled backups ----- */
    var schedCard = el("div", { class: "card" });
    var settingsBtn = el("button", { type: "button", class: "button small" }, "Backup settings");
    var addBtn = el("button", { type: "button", class: "button primary small" }, "Add schedule");
    schedCard.appendChild(el("div", { class: "row card-head" }, el("h2", null, "Scheduled backups"), el("div", { class: "card-head-actions" }, settingsBtn, addBtn)));
    schedCard.appendChild(el("p", { class: "muted small" }, "Times are " + tz + ". New apps join all-apps schedules automatically."));
    settingsBtn.addEventListener("click", function () {
      openBackupSettingsDialog(destination, deploy, appIds, function (destChanged) {
        if (destChanged) { renderBackups(); return; }
        transport.request("/api/v1/backup-deploy").then(function (fresh) { deploy = fresh; }).catch(function () {});
        transport.request("/api/v1/backup-destination").then(function (fresh) { destination = fresh; }).catch(function () {});
      });
    });
    var schedSlot = el("div", null);
    schedCard.appendChild(schedSlot);
    wrap.appendChild(schedCard);

    async function loadSchedules() {
      try {
        schedulesBody = await transport.request("/api/v1/backup-schedules");
        drawSchedules();
      } catch (err) {
        alertSlot.replaceChildren(errorAlert(err));
      }
    }

    function drawSchedules() {
      schedSlot.textContent = "";
      var table = el("table", { class: "table schedule-table" });
      table.appendChild(el("colgroup", null, ["col-name", "col-when", "col-apps", "col-contents", "col-keep", "col-enabled", "col-next", "col-result", "col-actions"].map(function (c) {
        return el("col", { class: c });
      })));
      table.appendChild(el("thead", null, el("tr", null, ["Name", "Schedule", "Apps", "Contents", "Backups retained", "Enabled", "Next run", "Last result", ""].map(function (h) { return el("th", { class: h ? null : "sort-blank" }, h); }))));
      var body = el("tbody");
      var list = schedulesBody.schedules || [];
      if (!list.length) body.appendChild(fillerRow(9, "No scheduled backups. Add one to back apps up automatically."));
      list.forEach(function (s) {
        var runBtn = el("button", { type: "button", class: "button small" }, "Run now");
        var editBtn = el("button", { type: "button", class: "button small" }, "Edit");
        var toggleBtn = el("button", { type: "button", class: "button small" }, s.enabled ? "Disable" : "Enable");
        var deleteBtn = el("button", { type: "button", class: "button small danger" }, "Delete…");
        runBtn.addEventListener("click", async function () {
          setBusy(runBtn, true, "Running…");
          try {
            var done = await transport.request("/api/v1/backup-schedules/" + encodeURIComponent(s.id) + "/run", { method: "POST", body: {} });
            toast(done.last_result === "failed" ? "error" : "success", s.name + ": " + done.last_detail + ".");
          } catch (err) {
            toast("error", api.messageOf(err));
          }
          setBusy(runBtn, false);
          loadSchedules();
          loadHistory();
        });
        editBtn.addEventListener("click", function () { openScheduleDialog(s); });
        toggleBtn.addEventListener("click", async function () {
          setBusy(toggleBtn, true);
          try {
            await transport.request("/api/v1/backup-schedules/" + encodeURIComponent(s.id), { method: "PATCH", body: { enabled: !s.enabled } });
          } catch (err) {
            toast("error", api.messageOf(err));
          }
          loadSchedules();
        });
        deleteBtn.addEventListener("click", function () {
          confirmDialog({
            title: "Delete the schedule “" + s.name + "”?",
            body: el("p", null, "The backups it already made are kept."),
            confirmLabel: "Delete schedule",
            danger: true,
            action: async function () {
              await transport.request("/api/v1/backup-schedules/" + encodeURIComponent(s.id), { method: "DELETE" });
              toast("success", "Deleted schedule " + s.name + ".");
            },
          }).then(function (done) {
            if (done) loadSchedules();
          });
        });
        body.appendChild(
          el("tr", null,
            el("td", { "data-sort": s.name, "data-label": "Name", class: "schedule-name" }, s.name),
            el("td", { "data-label": "Schedule", class: "schedule-when" }, el("span", null, api.describeCron(s.cron)), el("code", { class: "cron" }, s.cron)),
            el("td", { class: "schedule-apps", "data-label": "Apps" }, api.selectionSummary(s.selection, s.apps)),
            backupContents(s.variables, s.data),
            el("td", { "data-sort": String(s.keep), "data-label": "Backups retained", class: "schedule-keep" }, s.keep + " per app"),
            el("td", { "data-label": "Enabled", class: "schedule-enabled" }, badge(s.enabled ? "Enabled" : "Disabled", s.enabled ? "ok" : "")),
            datedCell(s.next_run_at, s.next_run_at ? api.formatHostTime(s.next_run_at, schedulesBody.utc_offset_seconds) : "—", "schedule-next"),
            lastResultCell(s, schedulesBody.utc_offset_seconds),
            el("td", { class: "schedule-actions", "data-label": "" }, runBtn, editBtn, toggleBtn, deleteBtn))
        );
      });
      table.appendChild(body);
      schedSlot.appendChild(el("div", { class: "table-wrap" }, table));
    }

    function openScheduleDialog(s) {
      var name = textInput({ value: s ? s.name : "", maxlength: 80, placeholder: "Nightly" });
      var picker = appSelector(appIds, { selection: s ? s.selection : "all", apps: s ? s.apps : [] });
      var calendar = buildCalendar(s ? s.cron : "0 3 * * *", tz);
      var variables = checkbox("Variables — every ordinary and secret value, in plaintext", s ? s.variables : true);
      var data = checkbox("Data — pb_data: PocketBase databases and local uploads", s ? s.data : true);
      var keep = textInput({ type: "number", value: String(s ? s.keep : 3) });
      keep.min = "1";
      keep.max = "100";
      var enabled = switchLine("Enabled", s ? s.enabled : true);
      formDialog({
        title: s ? "Edit schedule" : "Add schedule",
        confirmDiscard: true,
        saveLabel: s ? "Save schedule" : "Add schedule",
        nodes: [
          field("Name", name),
          field("Apps", picker.node),
          calendar.node,
          el("h3", null, "Contents"),
          el("div", { class: "stack" }, variables.label, data.label),
          el("p", { class: "muted small" }, "The release and app settings are always included."),
          field("Backups retained per app", keep, "Older backups from this schedule are removed after a new one is verified."),
          el("div", { class: "stack" }, enabled.label),
        ],
        action: async function () {
          var title = name.value.trim();
          if (!title) throw new Error("Name is required.");
          var sel = picker.value();
          var body = {
            name: title,
            selection: sel.selection,
            apps: sel.apps,
            cron: calendar.cron(),
            variables: variables.input.checked,
            data: data.input.checked,
            keep: wholeNumber(keep, "Backups retained", 1, 100),
            enabled: enabled.input.checked,
          };
          await transport.request("/api/v1/backup-schedules" + (s ? "/" + encodeURIComponent(s.id) : ""), { method: s ? "PATCH" : "POST", body: body });
          toast("success", s ? "Schedule saved." : "Schedule added.");
          loadSchedules();
        },
      });
    }
    addBtn.addEventListener("click", function () { openScheduleDialog(null); });
    drawSchedules();

    /* ----- History ----- */
    var histCard = el("div", { class: "card backup-history-card" });
    var appFilter = selectInput([{ value: "", label: "All apps" }].concat(appIds.map(function (id) { return { value: id, label: id }; })), "");
    appFilter.setAttribute("aria-label", "Filter by app");
    var typeFilter = choiceInput(
      [{ value: "", label: "All" }, { value: "manual", label: "Manual" }, { value: "scheduled", label: "Scheduled" }, { value: "deploy", label: "Deploy" }],
      ""
    );
    typeFilter.setAttribute("aria-label", "Filter by type");
    var total = el("span", { class: "count muted small" });
    histCard.appendChild(el("div", { class: "row card-head" }, el("h2", null, "Backup history"), el("div", { class: "card-head-actions" }, total)));
    if (destination.configured) {
      var recoverBtn = el("button", { type: "button", class: "button small" }, "Recover from repository…");
      recoverBtn.addEventListener("click", function () { openRepositoryDialog(schedulesBody.utc_offset_seconds); });
      histCard.querySelector(".card-head-actions").appendChild(recoverBtn);
    }
    histCard.appendChild(el("div", { class: "toolbar" }, appFilter, typeFilter));
    var histSlot = el("div", null);
    histCard.appendChild(histSlot);
    wrap.appendChild(histCard);

    async function loadHistory() {
      var query = [];
      if (appFilter.value) query.push("app=" + encodeURIComponent(appFilter.value));
      if (typeFilter.value) query.push("type=" + encodeURIComponent(typeFilter.value));
      try {
        var h = await transport.request("/api/v1/backups" + (query.length ? "?" + query.join("&") : ""));
        total.textContent = "Total backup storage: " + api.formatBytes(h.total_bytes) + " local";
        histSlot.textContent = "";
        histSlot.appendChild(backupTable(h.backups || [], { showApp: true, reload: loadHistory, offset: h.utc_offset_seconds, empty: "No backups match." }));
      } catch (err) {
        alertSlot.replaceChildren(errorAlert(err));
      }
    }
    appFilter.addEventListener("change", loadHistory);
    typeFilter.addEventListener("change", loadHistory);
    loadHistory();
  }

  function buildDangerZone(app) {
    var zone = el("section", { class: "danger-zone" });
    var copy = el("div", { class: "danger-copy" });
    var controls = el("div", { class: "danger-controls" });
    zone.appendChild(copy);
    zone.appendChild(controls);
    copy.appendChild(el("h2", null, "Delete this app"));
    copy.appendChild(
      el("p", null, "Deleting this app also deletes its local backups. Download a copy first if you may need to recover it.")
    );
    var alertSlot = el("div", null);
    copy.appendChild(alertSlot);
    var typed = textInput({ placeholder: app.id, autocomplete: "off" });
    var deleteBtn = el("button", { type: "button", class: "button danger" }, "Delete app…");
    deleteBtn.disabled = true;
    typed.addEventListener("input", function () {
      deleteBtn.disabled = typed.value !== app.id;
    });
    controls.appendChild(field("Type " + app.id + " to confirm", typed));
    controls.appendChild(el("div", { class: "row" }, deleteBtn));
    deleteBtn.addEventListener("click", async function () {
      // D149: name the keys that go with the app. Only a host caller may list keys.
      var keyNote = "Any key used only for this app will also be deleted.";
      if (isHostCaller()) {
        try {
          var listed = await transport.request("/api/v1/keys?app=" + encodeURIComponent(app.id));
          var names = api.keysDeletedWithApp(listed.keys, app.id, Date.now()).map(function (key) { return key.name; });
          keyNote = !names.length ? ""
            : (names.length === 1 ? "The key " : "The keys ") + names.join(", ") + " will also be deleted.";
        } catch (err) {
          // Keep the general sentence; the delete itself reports its own errors.
        }
      }
      confirmDialog({
        title: "Permanently delete " + app.id + "?",
        body: el("div", null, el("p", null, "This permanently removes the app and all local backups. Only a copy saved elsewhere can be used for recovery."),
          keyNote ? el("p", null, keyNote) : null),
        confirmLabel: "Delete permanently",
        danger: true,
        action: async function () {
          var report = await transport.request(
            "/api/v1/apps/" + encodeURIComponent(app.id) + "?confirm=" + encodeURIComponent(app.id),
            { method: "DELETE" }
          );
          toast(
            "success",
            "Deleted " + app.id + (report ? " · worker stopped: " + String(report.worker_stopped) + " · keys removed: " + String(report.keys_removed) : "")
          );
        },
      }).then(function (done) {
        if (done) {
          typed.value = "";
          location.hash = "#/apps";
          renderRoute();
        }
      });
    });
    return zone;
  }

  /* ---------- Releases tab ---------- */

  /* Fills `card` with the release list, newest first. `refreshHead` redraws the
   * app header after a deploy so its status and release agree with the list. */
  async function renderReleasesTab(app, card, alertSlot, refreshHead) {
    var uploadBtn = el("button", { type: "button", class: "button primary small" }, "Upload release");
    var countNote = el("span", { class: "muted small card-count" });
    var bulkDeleteBtn = el("button", { type: "button", class: "button danger small", hidden: "" }, "Delete selected");
    card.appendChild(el("div", { class: "row card-head" }, el("h2", null, "Releases"), countNote, el("div", { class: "card-head-actions" }, bulkDeleteBtn, uploadBtn)));
    var selected = [];
    var selectAll = null;
    var rowBoxes = [];
    function syncSelection() {
      selected = rowBoxes.filter(function (b) { return b.checked; }).map(function (b) { return b.value; });
      bulkDeleteBtn.hidden = selected.length === 0;
      bulkDeleteBtn.textContent = "Delete selected (" + selected.length + ")";
      if (selectAll) {
        selectAll.checked = rowBoxes.length > 0 && selected.length === rowBoxes.length;
        selectAll.indeterminate = selected.length > 0 && selected.length < rowBoxes.length;
      }
    }
    bulkDeleteBtn.addEventListener("click", function () {
      var versions = selected.slice();
      confirmDialog({
        title: "Delete " + versions.length + (versions.length === 1 ? " release?" : " releases?"),
        body: "Their files are removed: " + versions.map(api.versionLabel).join(", ") + ". Upload the same archives again to bring them back.",
        confirmLabel: "Delete " + (versions.length === 1 ? "release" : "releases"),
        danger: true,
        action: async function () {
          var failed = [];
          for (var i = 0; i < versions.length; i++) {
            try {
              await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/releases/" + encodeURIComponent(versions[i]), { method: "DELETE" });
            } catch (err) {
              failed.push(api.versionLabel(versions[i]));
            }
          }
          var done = versions.length - failed.length;
          if (done) toast("success", done + (done === 1 ? " release" : " releases") + " deleted.");
          if (failed.length) toast("error", "Could not delete " + failed.join(", ") + ".");
        },
      }).then(function (done) {
        if (done) loadReleases();
      });
    });
    var listSlot = el("div", null, el("p", { class: "muted small" }, "Loading releases…"));
    card.appendChild(listSlot);
    var available = [];
    uploadBtn.disabled = true;
    uploadBtn.addEventListener("click", function () { openUploadDialog(); });
    // While this tab is on screen, files dropped anywhere in the window open the
    // upload dialog with them chosen.
    var uploadZone, applyDrop;
    state.dropUpload = async function handleDrop(dt) {
      try {
        var incoming = await api.droppedFiles(dt);
        if (state.dropUpload !== handleDrop) return;
        if (!incoming.length) { toast("error", "Nothing to upload."); return; }
        if (uploadZone && uploadZone.isConnected) applyDrop(incoming);
        else openUploadDialog(incoming);
      } catch (err) { toast("error", err.message || "Could not read the dropped files."); }
    };

    function openUploadDialog(dropped) {
      var dialogAlert = el("div", null);
      // D58: an optional, write-once plain-text note shown next to the version in the list.
      var NOTES_MAX = 1000;
      var notesHint = el("span", { class: "hint" }, NOTES_HINT);
      var notesCount = el("span", { class: "notes-count", "aria-hidden": "true" }, String(NOTES_MAX));
      var notesInput = el("textarea", {
        id: "release-notes",
        rows: "2",
        maxlength: String(NOTES_MAX),
        placeholder: "Optional: what changed in this release",
        spellcheck: "true",
        "aria-describedby": "release-notes-hint release-notes-count",
      });
      notesHint.id = "release-notes-hint";
      notesCount.id = "release-notes-count";
      var notesCountText = notesCount.firstChild;
      notesInput.addEventListener("input", function () {
        var left = NOTES_MAX - notesInput.value.length;
        notesCountText.nodeValue = left > 0 ? String(left) : "0";
        notesCount.classList.toggle("full", left <= 0);
      });
      var notesField = el("label", { class: "field notes-field", for: "release-notes" }, "Release note (optional)", notesInput);
      notesField.appendChild(el("span", { class: "hint-row" }, notesHint, notesCount));
      var mode = "folder", chosen = [];
      function picker(label, directory) {
        var input = el("input", { type: "file", webkitdirectory: directory, multiple: true, hidden: true, "aria-label": label });
        var button = el("button", { type: "button", class: "button small" }, label);
        button.addEventListener("click", function () { input.click(); });
        input.addEventListener("change", function () {
          if (input.files.length) choose(Array.from(input.files), false);
        });
        return el("span", null, input, button);
      }
      var summary = el("div", { class: "hint drop-note", "aria-live": "polite" });
      uploadZone = el("div", { class: "release-drop" },
        "Drop a folder, files or a release archive",
        el("div", { class: "row" }, picker("Choose folder", true), picker("Choose files", false)), summary);
      var dest = el("input", { type: "text", value: "pb_public" });
      var version = el("input", { type: "text", value: api.nextReleaseVersion(available), maxlength: "64" });
      var bases = available.filter(function (r) { return r.active || (r.staged && r.runnable); });
      var active = bases.find(function (r) { return r.active; });
      var base = el("select");
      if (!active) base.appendChild(el("option", { value: "" }, "Start empty"));
      bases.forEach(function (r) {
        base.appendChild(el("option", { value: r.version, selected: r.active }, api.versionLabel(r.version) + (r.active ? " (live)" : " (pending)")));
      });
      var baseField = field("Start from", base);
      baseField.hidden = !bases.length;
      var folderField = el("div", { class: "hint" }, "Only pb_public, pb_hooks and pb_migrations are included. Local pb_data stays on your device.");
      var filesField = field("Destination folder", dest, "Use a PocketBase folder or a subfolder such as pb_public/images.");
      var preview = el("div", { "aria-live": "polite", class: "release-preview" });
      var archivePreview = el("div", { "aria-live": "polite", class: "release-preview archive-preview" });
      var clears = api.releaseFolders.map(function (name) { return el("input", { type: "checkbox", value: name }); });
      var clearOptions = el("details", null, el("summary", null, "Clear folders"), clears.map(function (box) {
        return el("label", { class: "row" }, box, "Clear " + box.value);
      }));
      var builder = el("div", null, folderField, filesField, baseField, preview, clearOptions,
        field("Release version", version, "PocketBase " + app.pocketbase + " · Deploy separately after upload."));
      // The first release has nothing to replace, so uploading it is enough to go live.
      var deployNow = checkbox("Deploy it straight away", !active);
      var archiveHint = el("span", null, "ZIP (max 64 MiB): put manifest.json at the root alongside any pb_public/, pb_hooks/ and pb_migrations/ folders. ");
      var archive = el("div", { class: "hint" },
        archiveHint,
        el("div", { class: "row" },
          el("a", { href: "/assets/packaging.txt", target: "_blank", rel: "noopener" }, "Archive packaging guide"),
          el("a", { href: "/assets/sample-app.zip", download: true }, "Download the sample ZIP")));
      function choose(incoming, fromDrop) {
        chosen = incoming;
        mode = api.droppedUploadMode(chosen);
        summary.textContent = (fromDrop ? "Dropped: " : "") +
          (mode === "folder" ? chosen[0].webkitRelativePath.split("/")[0] :
            chosen.length === 1 ? chosen[0].name + " · " + api.formatBytes(chosen[0].size) : chosen.length + " files");
        clears.forEach(function (box) { box.checked = false; });
        review();
        showArchive();
      }
      applyDrop = function (incoming) { choose(incoming, true); };

      /* A chosen archive keeps its version and layout on screen: names and counts from the
         archive's own directory, with the manifest's version when it can be read here. The
         server still validates the archive on upload. */
      var archiveShown = 0;
      function showArchive() {
        var token = ++archiveShown;
        archivePreview.replaceChildren();
        if (mode !== "archive" || !chosen.length) return;
        var file = chosen[0];
        var kind = /\.(tgz|tar\.gz|tar)$/i.test(file.name) ? "tar" : "zip";
        archivePreview.appendChild(el("div", { class: "row" }, el("strong", null, file.name), api.formatBytes(file.size)));
        if (kind !== "zip") {
          archivePreview.appendChild(el("p", { class: "hint" }, "A tar archive: its version and layout are checked on upload."));
          return;
        }
        archivePreview.appendChild(el("p", { class: "hint" }, "Reading the archive…"));
        file.arrayBuffer().then(function (buffer) {
          return api.zipSummary(new Uint8Array(buffer));
        }).then(function (info) {
          if (token !== archiveShown || !archivePreview.isConnected) return;
          archivePreview.replaceChildren(el("div", { class: "row" }, el("strong", null, file.name), api.formatBytes(file.size)));
          if (!info) {
            archivePreview.appendChild(alertBox("warning", null, "This file is not a readable ZIP archive."));
            return;
          }
          var versionText = info.version || "read on upload";
          var fields = el("div", { class: "archive-facts" },
            el("span", null, el("span", { class: "muted" }, "Version "), el("strong", { class: "mono" }, versionText)));
          if (info.pocketbase) {
            fields.appendChild(el("span", null, el("span", { class: "muted" }, "PocketBase "), el("span", { class: "mono" }, info.pocketbase)));
          }
          archivePreview.appendChild(fields);
          if (info.name || info.description) {
            archivePreview.appendChild(el("p", { class: "small" }, [info.name, info.description].filter(Boolean).join(" · ")));
          }
          var layout = api.zipLayout(info.entries);
          var parts = [];
          ["pb_public", "pb_hooks", "pb_migrations"].forEach(function (name) {
            if (layout.folders[name]) parts.push(name + "/ · " + layout.folders[name]);
          });
          archivePreview.appendChild(el("div", { class: "archive-folders" },
            parts.length ? parts.map(function (p) { return el("span", { class: "mono small" }, p); }) : el("span", { class: "muted small" }, "No pb_public/, pb_hooks/ or pb_migrations/ folders")));
          archivePreview.appendChild(el("details", { class: "archive-files" },
            el("summary", null, "Contents ·  " + info.entries.filter(function (e) { return !e.path.endsWith("/"); }).length + " files"),
            info.entries.filter(function (e) { return !e.path.endsWith("/"); }).map(function (e) {
              return el("div", null, e.path === "manifest.json" ? el("strong", null, e.path) : e.path);
            })));
          if (info.error) archivePreview.appendChild(el("p", { class: "hint" }, info.error));
          if (layout.other.length) {
            archivePreview.appendChild(el("p", { class: "hint" }, "Outside the three folders: " + layout.other.slice(0, 3).join(", ") +
              (layout.other.length > 3 ? " and " + (layout.other.length - 3) + " more" : "")));
          }
        }).catch(function () {
          if (token !== archiveShown || !archivePreview.isConnected) return;
          archivePreview.replaceChildren(el("div", { class: "row" }, el("strong", null, file.name), api.formatBytes(file.size)),
            el("p", { class: "hint" }, "The archive's version and layout are checked on upload."));
        });
      }

      function selectedBase() { return bases.find(function (r) { return r.version === base.value; }); }
      function selection() {
        var loose = mode === "files";
        if (loose && !dest.value.trim()) throw new Error("Enter a destination folder.");
        return api.releaseSelection(chosen, loose ? dest.value.trim() : "",
          clears.filter(function (box) { return selectedBase() && box.checked && !box.disabled; }).map(function (box) { return box.value; }));
      }
      function review() {
        archive.hidden = chosen.length > 0 && mode !== "archive";
        archiveHint.hidden = chosen.length > 0 && mode === "archive";
        builder.hidden = mode === "archive";
        filesField.hidden = mode !== "files";
        folderField.hidden = mode !== "folder";
        clearOptions.hidden = !selectedBase();
        preview.replaceChildren();
        if (builder.hidden) return;
        try {
          clears.forEach(function (box) { box.disabled = false; });
          var picked = selection();
          api.releaseFolders.forEach(function (name, i) {
            var count = picked.entries.filter(function (e) { return e.path.startsWith(name + "/"); }).length;
            clears[i].disabled = !!count;
            if (count) clears[i].checked = false;
            var action = count ? (mode === "files" ? "Update" : selectedBase() ? "Replace" : "Add") + " · " + count :
              picked.replace.includes(name) ? "Clear" : selectedBase() ? "Keep" : "Empty";
            preview.appendChild(el("div", { class: "row" }, el("strong", null, name), action));
          });
          if (selectedBase() && selection().replace.length) preview.appendChild(el("p", { class: "hint" },
            "Deploy removes omitted files in replaced or cleared folders. Applied migrations stay in the database."));
          if (picked.entries.length) preview.appendChild(el("details", null,
            el("summary", null, "Included files · " + api.formatBytes(picked.size)),
            picked.entries.map(function (e) { return el("div", null, e.path); })));
        } catch (err) { preview.appendChild(alertBox("error", null, err.message)); }
      }
      [base].concat(clears).forEach(function (control) { control.addEventListener("change", review); });
      dest.addEventListener("input", review);
      if (dropped) applyDrop(dropped);
      else review();
      var modal = formDialog({
        title: "Upload release",
        confirmDiscard: true,
        saveLabel: "Upload",
        busyLabel: "Uploading…",
        className: "modal-upload",
        nodes: [
          uploadZone, archive, archivePreview, builder,
          deployNow.label,
          dialogAlert,
          notesField,
        ].filter(Boolean),
        action: async function () {
          var file, contentType;
          var headers = {};
          if (mode === "archive") {
            file = chosen[0];
            var name = file && file.name.toLowerCase();
            contentType = name && (name.endsWith(".zip") ? "application/zip" : name.endsWith(".tar") ? "application/x-tar" :
              /\.(tgz|tar\.gz)$/.test(name) ? "application/gzip" : null);
            if (!contentType) throw new Error("Choose a .zip, .tar.gz/.tgz or .tar release archive.");
          } else {
            var picked = selection();
            if (!picked.entries.length && !picked.replace.length) throw new Error("Choose a folder or files first.");
            var from = selectedBase();
            var manifest = Object.assign({}, from && from.manifest, { version: version.value.trim(), pocketbase: app.pocketbase });
            if (!/^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$/.test(manifest.version) || manifest.version.includes("..")) throw new Error("Enter a valid release version such as 1.0.1.");
            if (from) headers["X-Release-Base"] = [from.version, from.content_hash].concat(picked.replace).join(" ");
            if (manifest.icon && picked.replace.includes("pb_public") && !picked.entries.some(function (e) { return e.path === manifest.icon; })) delete manifest.icon;
            file = api.releaseTar(manifest, picked.entries);
            contentType = file.type;
          }
          if (file.size > 64 * 1024 * 1024) throw new Error("Package exceeds 64 MiB. Upload a compressed archive.");
          var note = notesInput.value.trim();
          if (note.length > NOTES_MAX) {
            dialogAlert.replaceChildren(alertBox("error", null, "The release note is longer than " + NOTES_MAX + " characters."));
            notesInput.focus();
            return false;
          }
          if (note) headers["X-Release-Notes"] = note;
          var uploaded = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/releases", {
            method: "POST",
            rawBody: file,
            contentType: contentType,
            headers: headers,
          });
          var rel = uploaded && uploaded.release;
          alertSlot.replaceChildren(alertBox("success", null, uploaded && uploaded.created === false ? "Identical release already existed" + (rel ? " (" + api.versionLabel(rel.version) + ")" : "") + " — its stored note was left as it was." : "Uploaded" + (rel ? " " + api.versionLabel(rel.version) : "") + " — not activated yet."));
          await loadReleases();
          if (deployNow.input.checked && rel && !rel.active) runActivation(app, rel.version, alertSlot, loadReleases);
        },
      });
      uploadZone.querySelector("button").focus();
      return modal;
    }

    function buildEmptyReleases() {
      var sampleBtn = el("button", { type: "button", class: "text-button" }, "use the sample");
      sampleBtn.addEventListener("click", async function () {
        setBusy(sampleBtn, true, "getting the sample…");
        alertSlot.replaceChildren();
        try {
          await fillWithSample(app);
        } catch (err) {
          alertSlot.appendChild(errorAlert(err));
        }
        await loadReleases();
      });
      return el("div", { class: "release-drop empty-pocket" },
        el("strong", null, "Nothing in this pocket yet"),
        el("p", null, "Drop your project folder or a ZIP anywhere on this page."),
        el("p", { class: "small muted" }, "Just looking? ", el("a", { href: "/assets/sample-app.zip" }, "Download the sample ZIP"),
          " and drop it here, or ", sampleBtn, "."));
    }

    /* The wizard's "Upload my files" lands here with the dialog open. */
    function openRequestedUpload() {
      if (state.uploadFor === app.id) openUploadDialog();
      state.uploadFor = null;
    }

    var loadedOnce = false;
    async function loadReleases() {
      if (loadedOnce && refreshHead) refreshHead();
      loadedOnce = true;
      while (listSlot.firstChild) listSlot.removeChild(listSlot.firstChild);
      try {
        var body = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/releases");
        var releases = (body && body.releases) || [];
        available = releases;
        uploadBtn.disabled = false;
        updateText(countNote, releases.length ? releases.length + (releases.length === 1 ? " release" : " releases") + ", newest first" : "");
        if (releases.length === 0) {
          listSlot.appendChild(buildEmptyReleases());
          openRequestedUpload();
          return;
        }
        var tableWrap = el("div", { class: "table-wrap releases" });
        var table = el("table", null);
        rowBoxes = [];
        selectAll = el("input", { type: "checkbox", "aria-label": "Select all releases" });
        selectAll.addEventListener("change", function () {
          rowBoxes.forEach(function (b) { b.checked = selectAll.checked; });
          syncSelection();
        });
        table.appendChild(
          el("thead", null, el("tr", null, el("th", { class: "sort-blank select-col" }, selectAll), el("th", null, "Version"), el("th", null, "Name / description"), el("th", null, "PocketBase"),
            el("th", null, "Variables"), el("th", null, "Uploaded"),
            el("th", null, "Size"), el("th", { class: "sort-blank" }, "Actions")))
        );
        var body = table.createTBody();
        var verbs = api.releaseActions(releases);
        releases.forEach(function (rel, index) {
          var tr = buildReleaseRow(app, rel, verbs[index], alertSlot, loadReleases);
          if (verbs[index]) {
            var box = el("input", { type: "checkbox", value: rel.version, "aria-label": "Select " + api.versionLabel(rel.version) });
            box.addEventListener("change", syncSelection);
            rowBoxes.push(box);
            tr.firstChild.appendChild(box);
          }
          body.appendChild(tr);
        });
        syncSelection();
        tableWrap.appendChild(table);
        listSlot.appendChild(tableWrap);
      } catch (err) {
        listSlot.appendChild(errorAlert(err));
      }
    }
    await loadReleases();
  }

  /* A note is rendered as text only — never as markup. Long notes collapse to
   * NOTES_PREVIEW characters with an inline, keyboard-operable expander. */
  function releaseNote(note) {
    var text = String(note);
    var wrap = el("div", { class: "release-note" });
    if (text.length <= NOTES_PREVIEW) {
      wrap.appendChild(el("p", { class: "release-note-text" }, text));
      return wrap;
    }
    var short = text.slice(0, NOTES_PREVIEW).trimEnd() + "…";
    var body = el("p", { class: "release-note-text" }, short);
    var expanded = false;
    var toggle = el(
      "button",
      {
        type: "button",
        class: "release-note-toggle",
        "aria-expanded": "false",
        onclick: function () {
          expanded = !expanded;
          toggle.setAttribute("aria-expanded", expanded ? "true" : "false");
          toggle.textContent = expanded ? "Show less" : "Show full note";
          body.classList.toggle("expanded", expanded);
          body.textContent = expanded ? text : short;
        },
      },
      "Show full note"
    );
    wrap.appendChild(body);
    wrap.appendChild(toggle);
    return wrap;
  }

  function buildReleaseRow(app, rel, verb, alertSlot, reload) {
    var versionCell = el("td", { class: "hash-cell", "data-label": "Version" });
    versionCell.appendChild(el("strong", { class: "release-version", title: rel.version }, api.versionLabel(rel.version)));
    if (rel.active || (rel.staged && verb === "Deploy")) versionCell.appendChild(document.createTextNode(" "));
    if (rel.active) versionCell.appendChild(badge("Active", "ok dot"));
    if (rel.staged && verb === "Deploy") versionCell.appendChild(badge("Staged", "info"));
    var hash = rel.content_hash.replace(/^sha256:/, "");
    versionCell.appendChild(el("div", { class: "mono small muted", title: rel.content_hash }, hash.slice(0, 12)));
    versionCell.setAttribute("data-sort", rel.version);
    var manifest = rel.manifest || {};
    var details = el("td", { "data-label": "Name / description" });
    if (manifest.name) details.appendChild(el("div", { class: "small" }, manifest.name));
    if (manifest.description) details.appendChild(el("div", { class: "small muted" }, manifest.description));
    if (rel.release_notes) details.appendChild(releaseNote(rel.release_notes));

    var runtime = el("td", { "data-label": "PocketBase" }, manifest.pocketbase || "—");
    if (rel.runnable === false) runtime.appendChild(el("div", null, titled(badge("not runnable on " + app.pocketbase, "bad"), "This app runs PocketBase " + app.pocketbase + "; only releases built for it can be activated.")));
    var names = manifest.required_variables || [];
    var count = names.length ? badge(names.length + (names.length === 1 ? " variable" : " variables"), "info") : el("span", { class: "muted" }, "none");
    if (names.length) count.title = names.join("\n");
    var variables = el("td", { "data-sort": String(names.length), "data-label": "Variables" }, count);
    var uploaded = el("td", { "data-sort": rel.uploaded_at, "data-label": "Uploaded" }, api.formatDateTime(rel.uploaded_at));
    var sizeCell = el("td", { "data-sort": String(rel.size_bytes), "data-label": "Size" }, api.formatBytes(rel.size_bytes));
    var actions = el("td", { "data-label": "" });
    var actionRow = el("div", { class: "row" });
    if (verb) {
      var rollback = verb === "Rollback";
      var activateBtn = el("button", { type: "button", class: "button small " + (rollback ? "danger" : "primary") }, verb);
      activateBtn.setAttribute("aria-label", verb + " " + api.versionLabel(rel.version));
      if (rel.runnable === false) {
        activateBtn.disabled = true;
        activateBtn.title = "Built for PocketBase " + manifest.pocketbase + "; this app runs " + app.pocketbase + ".";
      }
      activateBtn.addEventListener("click", function () {
        activateReleaseFlow(app, rel.version, alertSlot, reload, verb);
      });
      actionRow.appendChild(activateBtn);
      var deleteBtn = el("button", { type: "button", class: "button danger small" }, "Delete");
      deleteBtn.addEventListener("click", function () {
        confirmDialog({
          title: "Delete release " + api.versionLabel(rel.version) + "?",
          body: "Its files are removed. Upload the same archive again to bring it back.",
          confirmLabel: "Delete release",
          danger: true,
          action: async function () {
            await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/releases/" + encodeURIComponent(rel.version), { method: "DELETE" });
            toast("success", "Release " + api.versionLabel(rel.version) + " deleted.");
          },
        }).then(function (done) {
          if (done) reload();
        });
      });
      actionRow.appendChild(deleteBtn);
    }
    actions.appendChild(actionRow);
    return el("tr", null, el("td", { class: "select-col" }), versionCell, details, runtime, variables, uploaded, sizeCell, actions);
  }

  /* D85/D86: both actions use the same activation endpoint. */
  async function activateReleaseFlow(app, version, alertSlot, reload, verb) {
    verb = verb || "Activate";
    var rollback = verb === "Rollback";
    var body = rollback
      ? alertBox("error", "Rollback changes code, not data.", api.versionLabel(version) + " will use the current data, including any migrations by newer releases. Restore a deploy backup to roll back data too.")
      : "The app pauses briefly while the new release starts. If it fails, the previous code is restarted; data and migrations are not rolled back.";
    var confirmed = await confirmDialog({
      title: rollback ? "Roll back to " + api.versionLabel(version) + "?" : verb + " " + api.versionLabel(version) + "?",
      body: body,
      confirmLabel: rollback ? "Roll back" : verb,
      danger: rollback,
    });
    if (confirmed) await runActivation(app, version, alertSlot, reload);
  }

  async function runActivation(app, version, alertSlot, reload) {
    while (alertSlot.firstChild) alertSlot.removeChild(alertSlot.firstChild);
    var pending = alertBox("warning", "Activating " + api.versionLabel(version) + "…", "Activation is running. You can leave this page; check Releases for the result.");
    alertSlot.appendChild(pending);
    try {
      var result = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/active", {
        method: "PUT",
        body: { version: version },
      });
      pending.remove();
      alertSlot.appendChild(alertBox("success", "Outcome: " + (result && result.outcome), "Attempted " + api.versionLabel(version) + ", now active: " + (result && result.active_version ? api.versionLabel(result.active_version) : "none") + "."));
    } catch (err) {
      pending.remove();
      if (err && err.code === "activation_timeout") {
        await pollActivation(app, version, err, alertSlot);
      } else if (err && err.code === "activation_failed") {
        alertSlot.appendChild(errorAlert(err));
        var d = err.details || {};
        if (d.errors && d.errors.length) {
          var list = el("ul", null);
          d.errors.forEach(function (e) {
            list.appendChild(el("li", null, api.versionLabel(e.version) + " · " + e.stage + ": " + e.message));
          });
          alertSlot.appendChild(alertBox("warning", "Start errors", list));
        }
        if (d.data_may_have_changed) {
          alertSlot.appendChild(alertBox("warning", null, "data_may_have_changed: migrations from the attempted release may have run. Code was reverted where possible; data was not rolled back."));
        }
      } else if (err && err.code === "missing_variables") {
        alertSlot.appendChild(errorAlert(err));
        var missing = err.details && Array.isArray(err.details.missing) ? err.details.missing : [];
        if (missing.length) {
          var createVariablesBtn = el("button", { type: "button", class: "button primary" }, "Create variables");
          createVariablesBtn.addEventListener("click", async function () {
            setBusy(createVariablesBtn, true, "Creating…");
            var variables = {};
            missing.forEach(function (name) { variables[name] = { value: "", secret: false }; });
            try {
              await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/variables", {
                method: "PATCH",
                body: { variables: variables },
              });
              location.hash = tabHref(app.id, "variables");
            } catch (createErr) {
              alertSlot.appendChild(errorAlert(createErr));
              setBusy(createVariablesBtn, false);
            }
          });
          alertSlot.appendChild(createVariablesBtn);
        }
      } else {
        alertSlot.appendChild(errorAlert(err));
      }
    } finally {
      if (reload) reload();
    }
  }

  async function pollActivation(app, version, timeoutError, alertSlot) {
    var attemptId = timeoutError.details && timeoutError.details.attempt_id;
    var box = alertBox("warning", "Activation is still running", "Checking for the final result…");
    alertSlot.appendChild(box);
    for (var i = 0; i < 45; i++) {
      await new Promise(function (resolve) { setTimeout(resolve, 2000); });
      var view;
      try {
        view = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/active");
      } catch (err) {
        continue;
      }
      if (view.last && attemptId && view.last.attempt_id === attemptId) {
        box.remove();
        var last = view.last;
        var okOutcome = last.outcome === "activated" || last.outcome === "unchanged";
        alertSlot.appendChild(
          alertBox(okOutcome ? "success" : "error", "Final outcome: " + (last.outcome || "—"), "Attempted " + api.versionLabel(last.attempted_version) + (last.recovery ? " · recovery: " + last.recovery : "") + (last.data_may_have_changed ? " · data may have changed" : ""))
        );
        if (last.errors && last.errors.length) alertSlot.appendChild(detailsPre(last.errors));
        return;
      }
      if (!view.in_progress) {
        box.remove();
        alertSlot.appendChild(alertBox("warning", "No activation result found", "Check the app state before trying again."));
        return;
      }
    }
    box.remove();
    alertSlot.appendChild(alertBox("warning", "Activation is still running", "Check Releases again shortly for the result."));
  }

  /* ---------- PocketBase runtime upgrade (D84, host only) ---------- */

  async function openRuntimeUpgradeDialog(app) {
    var targets = api.newerRuntimes(state.pocketbaseVersions, app.pocketbase);
    var releases;
    try {
      releases = (await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/releases")).releases || [];
    } catch (err) {
      toast("error", api.messageOf(err));
      return;
    }
    var alertSlot = el("div", null);
    var releaseSelect = el("select", null);
    var hint = el("p", { class: "small muted" });
    var targetSelect = selectInput(targets.slice().reverse().map(function (v) {
      return { value: v, label: v };
    }), targets[targets.length - 1], fillReleases);
    function fillReleases() {
      while (releaseSelect.firstChild) releaseSelect.removeChild(releaseSelect.firstChild);
      var matching = api.releasesFor(releases, targetSelect.value);
      releaseSelect.appendChild(el("option", { value: "" }, "Keep the current release"));
      matching.forEach(function (r) {
        releaseSelect.appendChild(el("option", { value: r.version }, api.versionLabel(r.version)));
      });
      hint.textContent = "The current release keeps its files and is stored as a new version for PocketBase " + targetSelect.value + ". If your code needs changes for it, upload a release built for that version and pick it here.";
    }
    fillReleases();
    formDialog({
      title: "Upgrade " + app.id + " from PocketBase " + app.pocketbase + "?",
      saveLabel: "Upgrade",
      busyLabel: "Upgrading…",
      nodes: [
        el("p", null, "A verified backup of the current version, release, data and variables is taken first. If the new release does not start, all of it is put back; anything the attempt did outside the app's data, such as sending email, is not undone."),
        alertSlot,
        el("div", { class: "form-grid" },
          field("PocketBase version", targetSelect),
          field("Release", releaseSelect)),
        hint,
        el("p", { class: "small muted" }, "There is no downgrade: going back means restoring that backup with its data."),
      ],
      action: async function () {
        while (alertSlot.firstChild) alertSlot.removeChild(alertSlot.firstChild);
        var result = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/runtime-upgrade", {
          method: "POST",
          body: Object.assign({ pocketbase: targetSelect.value, confirm: true },
            releaseSelect.value ? { release: releaseSelect.value } : {}),
        });
        toast("success", "Now on PocketBase " + result.pocketbase + " with " + api.versionLabel(result.release) + ".");
        renderRoute();
      },
    });
  }

  /* ---------- Hostnames (D51) ---------- */

  var HOSTNAME_KIND_HELP = {
    generated: "generated: {id}.<app base>, always routed",
    custom: "custom: added by the operator",
    retained: "retained: a former generated name kept routing until removed",
  };

  function buildHostnamesCard(app, refresh) {
    var card = el("div", { class: "card hostnames-card" });
    var addBtn = el("button", { type: "button", class: "button primary small" }, "Add hostname");
    var primary = (app.hostnames || []).filter(function (h) { return h.primary; })[0];
    // D72: the app is told its primary public URL at each start; shown once, beside the
    // table where the primary is chosen, instead of as a Settings row of its own.
    var publicUrl = primary
      ? el("p", { class: "muted small hostnames-url" }, "Public URL ", el("span", { class: "mono" }, appUrl(primary.hostname)),
        " — published to the app at its next start.")
      : null;
    card.appendChild(el("div", { class: "row card-head" }, el("h2", null, "Hostnames"), el("div", { class: "card-head-actions" }, addBtn)));
    if (publicUrl) card.appendChild(publicUrl);
    addBtn.addEventListener("click", openAddHostnameDialog);
    var tableWrap = el("div", { class: "table-wrap" });
    var table = el("table", { class: "table hostnames-table" });
    table.appendChild(el("thead", null, el("tr", null, el("th", null, "Hostname"), el("th", null, "Kind"), el("th", { class: "sort-blank" }, ""))));
    var tbody = el("tbody", null);
    (app.hostnames || []).forEach(function (h) {
      var actions = el("div", { class: "row" });
      if (!h.primary) {
        var primaryBtn = el("button", { type: "button", class: "button small" }, "Make primary");
        primaryBtn.addEventListener("click", function () {
          confirmDialog({
            title: "Make " + h.hostname + " primary?",
            body: "Only the label changes. No name is redirected, no worker restarts and PocketBase's Application URL, hooks, OAuth settings and email links stay as they are.",
            confirmLabel: "Make primary",
            action: function () {
              return transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/primary-hostname", { method: "PUT", body: { hostname: h.hostname } });
            },
          }).then(function (done) { if (done) refresh(); });
        });
        actions.appendChild(primaryBtn);
      }
      if (!h.primary && h.kind !== "generated") {
        var removeBtn = el("button", { type: "button", class: "button small danger" }, "Remove");
        removeBtn.addEventListener("click", function () {
          confirmDialog({
            title: "Stop routing " + h.hostname + "?",
            body: "Requests for this name will answer 404 unknown host. Its DNS record and certificate stay yours to clean up.",
            confirmLabel: "Remove hostname",
            danger: true,
            action: function () {
              return transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/hostnames/" + encodeURIComponent(h.hostname), { method: "DELETE" });
            },
          }).then(function (done) { if (done) refresh(); });
        });
        actions.appendChild(removeBtn);
      }
      var kind = badge(h.kind, h.kind === "generated" ? "info" : "");
      kind.title = HOSTNAME_KIND_HELP[h.kind] || h.kind;
      var nameCell = el("td", { class: "mono" }, appHostnameLink(h.hostname));
      if (h.primary) nameCell.appendChild(document.createTextNode(" "));
      if (h.primary) nameCell.appendChild(badge("primary", "info"));
      tbody.appendChild(el("tr", null, nameCell, el("td", null, kind), el("td", { class: "row-actions" }, actions)));
    });
    table.appendChild(tbody);
    tableWrap.appendChild(table);
    card.appendChild(tableWrap);
    function openAddHostnameDialog() {
      var dialogAlert = el("div", null);
      var input = textInput({ placeholder: "notes.example.org" });
      var modal = formDialog({
        title: "Add hostname",
        saveLabel: "Add hostname",
        busyLabel: "Adding…",
        nodes: [
          el("p", { class: "muted small" }, "The name routes to this app as soon as it is added. DNS and certificates are yours to provide."),
          dialogAlert,
          field("Hostname", input),
        ],
        action: async function () {
          var name = input.value.trim();
          if (!name) {
            dialogAlert.replaceChildren(alertBox("error", null, "Enter a hostname first."));
            return false;
          }
          await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/hostnames", { method: "POST", body: { hostname: name } });
          toast("success", name + " now routes to " + app.id + ".");
          refresh();
        },
      });
      var saveBtn = modal.querySelector(".modal-actions .button.primary");
      input.addEventListener("keydown", function (event) {
        if (event.key === "Enter") {
          event.preventDefault();
          if (saveBtn && !saveBtn.disabled) saveBtn.click();
        }
      });
      var first = modal.querySelector("input");
      if (first) first.focus();
      return modal;
    }
    return card;
  }

  /* ---------- Variables tab and Settings tab ---------- */

  // Settings holds the reserved PLATFORM_* fields; Variables holds the app's own.

  // `label` is the short visible name and `details` is one sentence beside it; the
  // PLATFORM_* name is the control's aria-label and the row's tooltip. `more` is the
  // full rule, shown on hover (title) so a row stays one line tall.
  var PLATFORM_FIELDS = {
    PLATFORM_MODE: { label: "Mode", kind: "choice", options: [["on-demand", "On demand"], ["always-on", "Always on"], ["disabled", "Disabled"]], hint: "On demand sleeps when idle; disabled stops the app and its address answers 503.", more: "On demand starts on the first request and sleeps after the idle timeout. Always on keeps it running. Disabled drains and stops the worker; the hostname then answers 503.", reset: "on-demand" },
    PLATFORM_IDLE_TIMEOUT: { label: "Idle timeout", kind: "number", min: 1, max: 86400, unit: "seconds", hint: "An on-demand app sleeps after this long without requests.", more: "1–86400, default 300. No in-flight request or SSE stream for this long stops an on-demand worker.", reset: "300" },
    PLATFORM_EXEC_TIMEOUT: { label: "Execution timeout", kind: "number", min: 1, max: 600, unit: "seconds", hint: "The longest the app may take to start answering, or pause while sending.", more: "1–600, default 30. A long download is fine as long as data keeps moving.", reset: "30" },
    PLATFORM_EGRESS: { label: "Outbound network", kind: "switch", hint: "Lets the app reach public internet addresses.", more: "On allows TCP to public addresses and DNS via the container resolvers only. Private/LAN/metadata addresses stay refused unless LAN egress is on too.", reset: "off" },
    PLATFORM_LAN_EGRESS: { label: "Allow LAN egress", kind: "switch", dependsOn: "PLATFORM_EGRESS", warn: "Increases this application's trust level.", hint: "Allows this application to connect to private network services. Enable only for trusted applications.", more: "Adds RFC 1918 and IPv6 unique-local destinations to the outbound network permission of this app; loopback, link-local, cloud metadata and the platform's own endpoints stay refused. Only effective while Outbound network is on. Enabling LAN access increases this application's trust level: its code can then reach hosts, services and sibling containers on your private network. Changing it restarts a running app once, dropping its open connections.", reset: "off" },
    PLATFORM_ADMIN_UI: { label: "Native admin (/_/)", kind: "admin", hint: "Whether PocketBase's own admin answers on the app's address.", more: "Off (default), on, or a comma-separated IP/CIDR allow-list. Behind a TLS proxy without trusted proxies configured, an allow-list sees the proxy's address and cannot tell clients apart. The host can always open it from this dashboard.", reset: "off" },
    PLATFORM_STORAGE_ALLOWANCE: { label: "Storage allowance", kind: "size", hint: "The most disk the app may use; blank means no limit.", more: "Minimum 1 MiB. Hard for uploads; the app's own writes are measured reactively.", reset: "unlimited" },
    PLATFORM_MEMORY_LIMIT: { label: "Memory limit", kind: "memory", hint: "The most memory the app may use.", more: "64 MiB–1 TiB, or unlimited. Reactive termination on sampled RSS plus a kernel backstop — not a hard quota.", reset: "unlimited" },
    PLATFORM_NOTIFY: { label: "Notifications", kind: "switch", hint: "Sends an alert when something goes wrong with this app.", more: "On (default) sends this app's alerts to the channels on the Host page. Off silences this app only. No restart.", reset: "on" },
  };

  async function renderVariablesTab(app, slot, alertSlot) {
    var wrap = el("div", { class: "stack" });
    var loading = el("p", { class: "muted" }, "Loading variables…");
    wrap.appendChild(loading);
    slot.appendChild(wrap);
    var data;
    try {
      data = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/variables");
    } catch (err) {
      wrap.replaceChildren(errorAlert(err));
      return;
    }
    wrap.replaceChildren();
    var all = (data && data.variables) || [];
    var ordinary = all.filter(function (v) { return !v.reserved; });
    var reserved = all.filter(function (v) { return v.reserved && !v.read_only; });
    /* D72: platform-set, read-only values (the primary public URL): shown greyed out, never editable. */
    var platformSet = all.filter(function (v) { return v.read_only; });

    /* --- Ordinary variables (staged, one atomic PATCH) --- */
    var ordinaryCard = el("div", { class: "card" });
    var addVariableBtn = el("button", { type: "button", class: "button primary small" }, "Add variable");
    ordinaryCard.appendChild(el("div", { class: "row card-head" }, el("h2", null, "Variables"), el("div", { class: "card-head-actions" }, addVariableBtn)));
    addVariableBtn.addEventListener("click", openAddVariableDialog);
    ordinaryCard.appendChild(el("p", { class: "muted small" }, "Your app reads these from its environment. Saving restarts a running app once; secret values are never shown again."));
    var dirty = new Map();
    var stagedDeletes = new Set();
    var adds = [];
    var rowsByName = {};
    var saveBtn = el("button", { type: "button", class: "button primary" }, "Save variable changes");
    var changeCounter = el("span", { class: "small muted" }, "No staged changes");
    function refreshCounter() {
      var n = dirty.size + stagedDeletes.size + adds.length;
      changeCounter.textContent = n === 0 ? "No staged changes" : n + " staged change" + (n === 1 ? "" : "s");
      saveBtn.textContent = n === 0 ? "Save variable changes" : "Save " + n + " variable change" + (n === 1 ? "" : "s");
    }
    function computeWrite(rowState) {
      if (rowState.initialSecret) {
        if (rowState.input.value === "" && rowState.secretBox.checked) return undefined;
        return { value: rowState.input.value, secret: rowState.secretBox.checked };
      }
      if (rowState.input.value === rowState.initialValue && rowState.secretBox.checked === rowState.initialSecret) return undefined;
      return { value: rowState.input.value, secret: rowState.secretBox.checked };
    }
    function markDirty(name) {
      var rowState = rowsByName[name];
      if (!rowState) return;
      var write = computeWrite(rowState);
      if (write === undefined) dirty.delete(name);
      else dirty.set(name, write);
      refreshCounter();
    }
    if (ordinary.length === 0) {
      ordinaryCard.appendChild(el("p", { class: "muted" }, "No variables yet."));
    }
    var tableWrap = el("div", { class: "table-wrap" });
    var table = el("table", null);
    table.appendChild(el("tr", null, el("th", null, "Name"), el("th", null, "Value"), el("th", null, "Secret"), el("th", null, "Updated"), el("th", { class: "sort-blank" }, "")));
    ordinary.forEach(function (variable) {
      var rowState = {
        name: variable.name,
        initialValue: variable.value,
        initialSecret: variable.secret,
        input: textInput({ type: variable.secret ? "password" : "text", value: variable.secret ? "" : variable.value || "", placeholder: variable.secret ? api.MASK + " (leave blank to keep)" : "" }),
        secretBox: el("input", { type: "checkbox" }),
      };
      rowState.secretBox.checked = Boolean(variable.secret);
      rowState.input.addEventListener("input", function () { markDirty(variable.name); });
      rowState.secretBox.addEventListener("change", function () { markDirty(variable.name); });
      var deleteBtn = el("button", { type: "button", class: "button danger small" }, "Delete");
      var tr = el("tr", null);
      var nameCell = el("td", null, el("span", { class: "mono" }, variable.name));
      if (variable.secret) nameCell.appendChild(document.createTextNode(" "));
      if (variable.secret) nameCell.appendChild(badge("secret · write-only"));
      var updatedCell = datedCell(variable.updated_at, api.formatDateTime(variable.updated_at), "small muted");
      var actionsCell = el("td", { "data-label": "" }, deleteBtn);
      tr.appendChild(nameCell);
      tr.appendChild(el("td", null, rowState.input));
      tr.appendChild(el("td", null, rowState.secretBox));
      tr.appendChild(updatedCell);
      tr.appendChild(actionsCell);
      table.appendChild(tr);
      rowsByName[variable.name] = rowState;
      deleteBtn.addEventListener("click", function () {
        if (stagedDeletes.has(variable.name)) {
          stagedDeletes.delete(variable.name);
          tr.classList.remove("staged-delete");
          deleteBtn.textContent = "Delete";
          markDirty(variable.name);
        } else {
          stagedDeletes.add(variable.name);
          dirty.delete(variable.name);
          tr.classList.add("staged-delete");
          deleteBtn.textContent = "Undo delete";
        }
        refreshCounter();
      });
    });
    tableWrap.appendChild(table);
    ordinaryCard.appendChild(tableWrap);

    var addList = el("div", null);
    ordinaryCard.appendChild(addList);

    /* The dialog only stages: it never calls the API. The Save button below
     * still applies adds, edits and deletes in one atomic PATCH. */
    function openAddVariableDialog() {
      var dialogAlert = el("div", null);
      var newName = textInput({ placeholder: "SMTP_HOST" });
      var newValue = textInput({ placeholder: "value" });
      var newSecret = el("input", { type: "checkbox" });
      var modal = formDialog({
        title: "Add a variable",
        saveLabel: "Stage new variable",
        nodes: [
          dialogAlert,
          field("Name", newName),
          field("Value", newValue),
          el("label", { class: "checkbox-line" }, newSecret, document.createTextNode("Secret (write-only)")),
        ],
        action: function () {
          var name = newName.value.trim();
          if (!/^[A-Z_][A-Z0-9_]*$/.test(name)) {
            dialogAlert.replaceChildren(alertBox("error", null, "Variable names must match [A-Z_][A-Z0-9_]*."));
            return false;
          }
          if (rowsByName[name] || adds.some(function (a) { return a.name === name; })) {
            dialogAlert.replaceChildren(alertBox("error", null, "A variable named " + name + " already exists or is staged."));
            return false;
          }
          var entry = { name: name, value: newValue.value, secret: newSecret.checked };
          adds.push(entry);
          var line = el("div", { class: "row" }, el("span", { class: "mono" }, name), entry.secret ? badge("secret · write-only") : el("span", { class: "small" }, entry.value), el("span", { class: "small muted" }, "(staged)"));
          var removeBtn = el("button", { type: "button", class: "button small" }, "Remove");
          removeBtn.addEventListener("click", function () {
            adds = adds.filter(function (a) { return a !== entry; });
            line.remove();
            refreshCounter();
          });
          line.appendChild(removeBtn);
          addList.appendChild(line);
          refreshCounter();
        },
      });
      var first = modal.querySelector("input");
      if (first) first.focus();
      return modal;
    }
    ordinaryCard.appendChild(el("div", { class: "spacer-1" }));
    ordinaryCard.appendChild(el("div", { class: "form-actions" }, saveBtn, changeCounter));
    saveBtn.addEventListener("click", async function () {
      var patch = {};
      adds.forEach(function (a) { patch[a.name] = { value: a.value, secret: a.secret }; });
      dirty.forEach(function (write, name) { patch[name] = write; });
      stagedDeletes.forEach(function (name) { patch[name] = null; });
      if (Object.keys(patch).length === 0) {
        toast("error", "Nothing staged to save.");
        return;
      }
      setBusy(saveBtn, true, "Saving…");
      try {
        var result = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/variables", { method: "PATCH", body: { variables: patch } });
        var outcome = result && result.restart ? result.restart.outcome : "";
        var outcomeText = { restarted: "a running app was restarted once", dormant: "app is stopped and will pick values up on next start", not_needed: "no restart needed", stopped: "worker stopped (mode change)" }[outcome] || outcome;
        toast("success", "Variables saved" + (outcomeText ? " — " + outcomeText + "." : "."));
        renderApp(app.id, "variables");
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
      } finally {
        setBusy(saveBtn, false);
      }
    });
    platformSet.forEach(function (variable) {
      var input = textInput({ value: variable.value || "", placeholder: "(not set: no valid primary hostname)" });
      input.disabled = true;
      var tr = el("tr", { class: "is-disabled", title: "Set by the platform at each start from the app's primary hostname; read-only." },
        el("td", null, el("span", { class: "mono" }, variable.name), document.createTextNode(" "), badge("platform-set · read-only", "info")),
        el("td", null, input), el("td", null, ""), el("td", { class: "small muted" }, "next start"), el("td", null, ""));
      table.appendChild(tr);
    });
    wrap.appendChild(ordinaryCard);
  }

  /* PLATFORM_ADMIN_UI is "off", "on" or an IP/CIDR allow-list: three buttons, and
   * the list field appears only when it is the choice. `value` is the stored string. */
  function adminUiInput(current) {
    var listed = current !== "on" && current !== "off" && current !== "";
    var choice = choiceInput([
      { value: "off", label: "Off" },
      { value: "on", label: "On" },
      { value: "list", label: "Allow list" },
    ], listed ? "list" : (current || "off"));
    var list = textInput({ value: listed ? current : "", placeholder: "203.0.113.4, 10.0.0.0/8" });
    list.setAttribute("aria-label", "Native admin allow-list");
    var wrap = el("div", { class: "choice-with-field" }, choice, list);
    function sync() { list.hidden = choice.value !== "list"; }
    choice.addEventListener("change", function () {
      sync();
      if (choice.value === "list") list.focus();
    });
    sync();
    Object.defineProperty(wrap, "value", {
      get: function () { return choice.value === "list" ? list.value : choice.value; },
    });
    Object.defineProperty(wrap, "disabled", {
      get: function () { return choice.disabled; },
      set: function (v) { choice.disabled = v; list.disabled = v; },
    });
    // settingRow names the radio group, not the wrapper.
    wrap.labelTarget = choice;
    return wrap;
  }

  /* Platform settings (host only; the dashboard is host-only): the reserved
   * PLATFORM_* fields in one table, one atomic patch. `data` is the app's
   * variables response, which carries both the ordinary and the reserved rows. */
  function renderPlatformSettings(app, card, data, alertSlot, hostSettings, memoryTotal) {
    var all = (data && data.variables) || [];
    var reserved = all.filter(function (v) { return v.reserved && !v.read_only; });
    /* D72's read-only public URL is still listed by the API but not shown here: it is
     * derived from the primary hostname, which the Hostnames card above shows. */
    card.appendChild(el("h2", null, "Platform settings"));
    card.appendChild(el("p", { class: "muted small" }, "Network and memory changes restart a running app once."));
    var editors = {};
    var platformTable = el("table", { class: "host-settings-table" },
      el("tr", null, el("th", null, "Variable"), el("th", null, "Value"), el("th", null, "Details")));
    var fieldOrder = Object.keys(PLATFORM_FIELDS);
    reserved.slice().sort(function (x, y) {
      var i = fieldOrder.indexOf(x.name), j = fieldOrder.indexOf(y.name);
      return (i < 0 ? 99 : i) - (j < 0 ? 99 : j);
    }).forEach(function (variable) {
      var spec = PLATFORM_FIELDS[variable.name];
      var current = variable.value === null || variable.value === undefined ? "" : String(variable.value);
      if (!spec) {
        var shown = current || "(default)";
        var readonly = el("span", { class: "small" }, shown);
        platformTable.appendChild(settingRow(variable.name, readonly, null, "No dashboard editor for this setting yet — use the API."));
        return;
      }
      var control;
      if (spec.kind === "choice") control = choiceInput(spec.options.map(function (o) { return { value: o[0], label: o[1] }; }), current || spec.reset);
      else if (spec.kind === "switch") control = switchInput((current || spec.reset) === "on", true);
      else if (spec.kind === "admin") control = adminUiInput(current || spec.reset);
      else if (spec.kind === "number") control = textInput({ type: "number", value: current || spec.reset });
      else if (spec.kind === "size") control = sizeInput(current, spec.label);
      else if (spec.kind === "memory") control = memoryInput(current, memoryTotal, spec.label);
      else control = textInput({ value: current });
      var unit = spec.unit || null;
      var hint = spec.hint;
      if (spec.warn) hint += " " + spec.warn;
      var rowBlock = settingRow(spec.label, control, unit, hint);
      rowBlock.title = spec.more || spec.hint;
      platformTable.appendChild(rowBlock);
      editors[variable.name] = { spec: spec, control: control, initial: current || spec.reset, variable: variable, rowBlock: rowBlock, details: rowBlock.lastChild };
    });
    /* D135: Allow custom runtimes, saved with the platform settings below it. */
    var customInput = switchInput(!!app.custom_runtime);
    customInput.disabled = !app.custom_runtime_available || !isHostCaller();
    var customDetails = hostSettings.custom_runtimes_available
      ? "Lets this app's releases run their own PocketBase binary."
      : "Set APPS_CUSTOM_RUNTIME=true to enable.";
    platformTable.appendChild(settingRow("Allow custom runtimes", customInput, null, customDetails));
    card.appendChild(el("div", { class: "table-wrap" }, platformTable));
    // D66: a dependent setting is disabled and says why, so LAN egress cannot even be staged
    // while ordinary egress is off. Clearing the parent leaves the stored value alone.
    function syncDependencies() {
      Object.keys(editors).forEach(function (name) {
        var ed = editors[name];
        if (!ed.spec.dependsOn) return;
        var parent = editors[ed.spec.dependsOn];
        var enabled = !parent || String(parent.control.value) === "on";
        ed.control.disabled = !enabled;
        ed.rowBlock.classList.toggle("is-disabled", !enabled);
        ed.details.textContent = enabled ? ed.spec.hint : "Turn on " + (parent ? parent.spec.label : "the permission it depends on") + " first.";
      });
    }
    Object.keys(editors).forEach(function (name) {
      editors[name].control.addEventListener("change", syncDependencies);
    });
    syncDependencies();
    var platformSave = el("button", { type: "button", class: "button primary" }, "Save platform settings");
    platformSave.addEventListener("click", async function () {
      var patch = {};
      var invalid = null;
      Object.keys(editors).forEach(function (name) {
        if (invalid) return;
        var ed = editors[name];
        // A disabled dependent control (D66) is not part of this patch.
        if (ed.control.disabled) return;
        var raw = String(ed.control.value === undefined ? "" : ed.control.value).trim();
        var value;
        if (ed.spec.kind === "number") {
          var n = Number(raw);
          if (!/^\d+$/.test(raw) || n < ed.spec.min || n > ed.spec.max) {
            invalid = ed.spec.label + " must be a whole number between " + ed.spec.min + " and " + ed.spec.max + ".";
            return;
          }
          value = raw;
        } else if (ed.spec.kind === "size" || ed.spec.kind === "memory") {
          if (raw === "" || raw === "unlimited") value = null;
          else if (/^\d+$/.test(raw)) value = raw;
          else { invalid = ed.spec.label + " must be a positive number."; return; }
        } else {
          value = raw;
        }
        var initialComparable = value === null ? "" : String(value);
        var initialRaw = ed.variable.value === null || ed.variable.value === undefined ? "" : String(ed.variable.value);
        var changed = value === null ? initialRaw !== "" && initialRaw !== "unlimited" : String(value) !== initialRaw;
        // A select showing the documented default while the stored row has no explicit value is unchanged.
        if (value !== null && initialRaw === "" && String(value) === ed.initial) changed = false;
        if (changed) patch[name] = value === null ? null : { value: String(value), secret: false };
      });
      if (invalid) {
        toast("error", invalid);
        return;
      }
      var customChanged = !customInput.disabled && customInput.checked !== !!app.custom_runtime;
      if (Object.keys(patch).length === 0 && !customChanged) {
        toast("error", "No platform settings changed.");
        return;
      }
      setBusy(platformSave, true, "Saving…");
      try {
        var saved = [];
        if (Object.keys(patch).length) {
          var result = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/variables", { method: "PATCH", body: { variables: patch } });
          var outcome2 = result && result.restart ? result.restart.outcome : "";
          saved.push("Platform settings saved" + (outcome2 ? " (restart: " + outcome2 + ")" : ""));
        }
        if (customChanged) {
          await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/custom-runtime", { method: "PUT", body: { enabled: customInput.checked } });
          saved.push("Custom runtimes " + (customInput.checked ? "allowed" : "turned off"));
        }
        toast("success", saved.join("; ") + ".");
        renderApp(app.id, "settings");
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
      } finally {
        setBusy(platformSave, false);
      }
    });
      card.appendChild(el("div", { class: "form-actions" }, platformSave));
    }

  /* ---------- Logs tab ---------- */

  function renderLogsTab(app, slot, alertSlot, requestedView) {
    var view = requestedView === "pocketbase" ? "pocketbase" : "platform";
    var wrap = el("div", { class: "stack" });
    slot.appendChild(wrap);
    renderLogSubTabs(app, view, wrap);
    var body = el("div");
    wrap.appendChild(body);
    if (view === "pocketbase") renderPocketbaseLogs(app, body, alertSlot);
    else renderPlatformLogs(app, body, alertSlot);
  }

  /* A log row's JSON opens in that row: the disclosure sits in the control column
   * and the block joins the message cell under the text, so the row grows downward
   * and no row is added. The block is hidden until the disclosure opens. */
  function logDetail(label, value, messageCell) {
    var box = detailsPre(value);
    box.hidden = true;
    messageCell.appendChild(box);
    var details = el("details", null, el("summary", { class: "small" }, label));
    details.addEventListener("toggle", function () { box.hidden = !details.open; });
    return details;
  }

  var LOG_LEVEL_CHOICES = [
    { value: "", label: "All" },
    { value: "debug", label: "Debug+", title: "Debug and above" },
    { value: "info", label: "Info+", title: "Info and above" },
    { value: "warn", label: "Warn+", title: "Warn and above" },
    { value: "error", label: "Error", title: "Errors only" },
  ];

  /* D120: the host log page. The same table as an app's platform logs, pointed at the host log:
     * the source column becomes the app each entry is about, and a text box narrows the loaded
     * entries (an app id, an event name, a reason). */
  function renderHostLogs() {
    markNav("logs");
    var page = el("div", { class: "logs-page" });
    page.appendChild(pageHeader("Logs", null));
    var alertSlot = el("div", null);
    var slot = el("div", null);
    page.appendChild(alertSlot);
    page.appendChild(slot);
    replaceMain(page);
    renderPlatformLogs({ id: "host" }, slot, alertSlot, {
      host: true,
      path: "/api/v1/host/logs",
      title: "Host log",
      blurb: "Starts, stops, sign-ins and changes on this host, newest first.",
      clearTitle: "Clear the host log?",
      clearBody: "Every retained host entry is deleted, leaving one “logs cleared” entry.",
    });
  }

  function renderPlatformLogs(app, slot, alertSlot, cfg) {
    cfg = cfg || {};
    var logsPath = cfg.path || "/api/v1/apps/" + encodeURIComponent(app.id) + "/logs";
    var wrap = el("div", { class: "stack" });
    var card = el("div", { class: "card" });
    card.appendChild(el("h2", null, cfg.title || "Platform logs"));
    card.appendChild(el("p", { class: "muted small" }, cfg.blurb || "Your app's output and its start, stop and deploy events, newest first."));
    var matchInput = textInput({ type: "text", placeholder: "app, event or reason" });
    var sinceInput = textInput({ type: "datetime-local" });
    var untilInput = textInput({ type: "datetime-local" });
    var levelSelect = choiceInput(LOG_LEVEL_CHOICES, "");
    var sourceSelect = choiceInput([
      { value: "", label: "All" },
      { value: "app", label: "App output" },
      { value: "lifecycle", label: "Lifecycle" },
    ], "");
    var limitInput = textInput({ type: "number", value: "200" });
    var fetchBtn = el("button", { type: "button", class: "button primary" }, "Fetch logs");
    var clearBtn = el("button", { type: "button", class: "button danger" }, "Clear logs");
    var copyBtn = el("button", { type: "button", class: "button" }, "Copy page");
    copyBtn.hidden = true;
    card.appendChild(
      el("div", { class: "log-filters" },
        el("div", { class: "row log-choices" },
          choiceField("Minimum level", levelSelect),
          cfg.host ? field("Match", matchInput) : choiceField("Source", sourceSelect)),
        el("div", { class: "log-range" },
          field("Since", sinceInput),
          field("Until", untilInput),
          field("Entries per page", limitInput)))
    );
    card.appendChild(el("div", { class: "form-actions" }, fetchBtn, copyBtn, el("span", { class: "spacer" }), clearBtn));
    wrap.appendChild(card);
    var results = el("div", null);
    wrap.appendChild(results);
    slot.appendChild(wrap);

    var nextCursor = null;
    var shownCount = 0;
    var currentEntries = [];
    async function copyPage() {
      var text = api.logsToText(currentEntries, true);
      if (!text) {
        toast("error", "No entries to copy.");
        return;
      }
      if (await copyToClipboard(text, results)) toast("success", "Copied " + currentEntries.length + " log entries.");
      else toast("error", "Copy failed — select the log text and copy it manually.");
    }
    copyBtn.addEventListener("click", copyPage);
    function entryLevelKind(level) {
      if (level === "error") return "bad";
      if (level === "info") return "info";
      return "";
    }
    /* One row per entry, never a stack: time, level, source and the message
     * share a line so the log scans as a grid down the time column. Severity
     * keeps its badge (error and warn must catch the eye); the source is a word
     * in its own column, and unknown level is a dash rather than a wide pill. */
    function drawEntry(entry) {
      var levelCell = el("td", { class: "logs-level" });
      if (entry.level) levelCell.appendChild(badge(entry.level, entryLevelKind(entry.level)));
      else levelCell.appendChild(el("span", { class: "muted", title: "No level was recorded (worker output carries none)" }, "—"));
      var messageCell = el("td", { class: "logs-message" }, el("span", { class: "message" }, entry.message));
      var fieldsCell = el("td", { class: "logs-fields" });
      if (entry.fields && Object.keys(entry.fields).length) {
        fieldsCell.appendChild(logDetail("fields", entry.fields, messageCell));
      }
      return el("tr", { class: "logs-row" },
        el("td", { class: "logs-time", "data-sort": entry.time }, el("span", { class: "mono" }, api.formatDateTime(entry.time))),
        levelCell,
        el("td", { class: "logs-source" }, el("span", { class: "mono" },
          cfg.host ? ((entry.fields && entry.fields.app_id) || "host") : entry.source)),
        messageCell,
        fieldsCell);
    }
    async function fetchLogs(append) {
      var params = [];
      if (!append) {
        nextCursor = null;
        shownCount = 0;
        currentEntries = [];
        while (results.firstChild) results.removeChild(results.firstChild);
      }
      if (sinceInput.value) params.push("since=" + encodeURIComponent(api.fromLocalInput(sinceInput.value).toISOString()));
      if (untilInput.value) params.push("until=" + encodeURIComponent(api.fromLocalInput(untilInput.value).toISOString()));
      if (levelSelect.value) params.push("level=" + encodeURIComponent(levelSelect.value));
      if (!cfg.host && sourceSelect.value) params.push("source=" + encodeURIComponent(sourceSelect.value));
      var limit = Math.max(1, Math.min(1000, parseInt(limitInput.value || "200", 10) || 200));
      params.push("limit=" + limit);
      if (append && nextCursor) params.push("cursor=" + encodeURIComponent(nextCursor));
      setBusy(fetchBtn, true, "Loading…");
      try {
        var page = await transport.request(logsPath + "?" + params.join("&"));
        var entries = (page && page.entries) || [];
        nextCursor = (page && page.next_cursor) || null;
        if (!append && entries.length === 0) {
          results.appendChild(alertBox("warning", null, "No log entries match these filters."));
        }
        /* Built once and kept across pages: "Load older entries" appends rows.
           The header row labels every cell for the stacked layout on narrow
           screens (labelTables reads it). */
        var body = results.querySelector(".logs-table tbody");
        if (!body) {
          var table = el("table", { class: "logs-table", "aria-label": "Log entries, newest first" },
            el("colgroup", null,
              el("col", { class: "logs-col-time" }),
              el("col", { class: "logs-col-level" }),
              el("col", { class: "logs-col-source" }),
              el("col", { class: "logs-col-message" }),
              el("col", { class: "logs-col-fields" })),
            el("thead", null, el("tr", null,
              el("th", { scope: "col" }, "Time"),
              el("th", { scope: "col" }, "Level"),
              el("th", { scope: "col" }, cfg.host ? "App" : "Source"),
              el("th", { scope: "col" }, "Message"),
              el("th", { scope: "col" }, "Fields"))),
            el("tbody"));
          body = table.querySelector("tbody");
          results.appendChild(el("div", { class: "table-wrap" }, table));
        }
        var needle = cfg.host ? matchInput.value.trim().toLowerCase() : "";
        if (needle) {
          entries = entries.filter(function (entry) {
            var hay = (entry.message + " " + JSON.stringify(entry.fields || {})).toLowerCase();
            return hay.indexOf(needle) >= 0;
          });
        }
        entries.forEach(function (entry) {
          body.appendChild(drawEntry(entry));
          currentEntries.push(entry);
          shownCount++;
        });
        copyBtn.hidden = currentEntries.length === 0;
        var moreSlot = results.querySelector(".logs-more");
        if (moreSlot) moreSlot.remove();
        if (nextCursor) {
          var moreBtn = el("button", { type: "button", class: "button" }, "Load older entries");
          moreBtn.addEventListener("click", function () {
            fetchLogs(true);
          });
          results.appendChild(el("div", { class: "logs-more row" }, moreBtn, el("span", { class: "small muted" }, shownCount + " shown")));
        } else if (shownCount) {
          results.appendChild(el("p", { class: "small muted logs-more" }, shownCount + " entries shown — end of the retained log for these filters."));
        }
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
      } finally {
        setBusy(fetchBtn, false);
      }
    }
    fetchBtn.addEventListener("click", function () {
      fetchLogs(false);
    });
    // A level or source chip is a filter: it applies at once.
    levelSelect.addEventListener("change", function () { fetchLogs(false); });
    sourceSelect.addEventListener("change", function () { fetchLogs(false); });
    matchInput.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter") { ev.preventDefault(); fetchLogs(false); }
    });
    clearBtn.addEventListener("click", function () {
      confirmDialog({
        title: cfg.clearTitle || "Clear logs for " + app.id + "?",
        body: cfg.clearBody || "Every retained entry for this app is deleted, leaving one “logs cleared” entry.",
        confirmLabel: "Clear logs",
        danger: true,
        action: async function () {
          await transport.request(logsPath, { method: "DELETE" });
          toast("success", "Logs cleared.");
        },
      }).then(function (done) {
        if (done) fetchLogs(false);
      });
    });
    fetchLogs(false);
  }

  /* D74: PocketBase's own log. Host-only and read-only: PocketBase owns the `_logs` table and
     its retention settings, so there is deliberately no Clear here and nothing is written. The
     header note states PocketBase's own bound from the response, never the platform's. */
  function renderPocketbaseLogs(app, slot, alertSlot) {
    var wrap = el("div", { class: "stack" });
    var card = el("div", { class: "card" });
    card.appendChild(el("h2", null, "PocketBase logs"));
    // Keep the read-only fact, which the copy no longer states. PocketBase's own
    // retention bound replaces this sentence once a page comes back.
    var retentionNote = el("p", { class: "muted small" }, "Read-only; PocketBase owns this log and its retention.");
    card.appendChild(retentionNote);
    var sinceInput = textInput({ type: "datetime-local" });
    var untilInput = textInput({ type: "datetime-local" });
    var levelSelect = choiceInput(LOG_LEVEL_CHOICES, "");
    var limitInput = textInput({ type: "number", value: "200" });
    var fetchBtn = el("button", { type: "button", class: "button primary" }, "Fetch PocketBase logs");
    var copyBtn = el("button", { type: "button", class: "button" }, "Copy page");
    copyBtn.hidden = true;
    card.appendChild(
      el("div", { class: "log-filters" },
        el("div", { class: "row log-choices" }, choiceField("Minimum level", levelSelect)),
        el("div", { class: "log-range" },
          field("Since", sinceInput),
          field("Until", untilInput),
          field("Entries per page", limitInput)))
    );
    card.appendChild(el("div", { class: "form-actions" }, fetchBtn, copyBtn));
    wrap.appendChild(card);
    var results = el("div", null);
    wrap.appendChild(results);
    slot.appendChild(wrap);

    var nextCursor = null;
    var shownCount = 0;
    var currentEntries = [];
    async function copyPage() {
      /* PocketBase rows have `data`, not `fields`, and no `source` column. */
      var text = api.logsToText(currentEntries, false);
      if (!text) {
        toast("error", "No entries to copy.");
        return;
      }
      if (await copyToClipboard(text, results)) toast("success", "Copied " + currentEntries.length + " log entries.");
      else toast("error", "Copy failed — select the log text and copy it manually.");
    }
    copyBtn.addEventListener("click", copyPage);
    function entryLevelKind(level) {
      if (level === "error") return "bad";
      if (level === "info") return "info";
      return "";
    }
    /* The same row grid as the platform table so the two sub-tabs read alike. There is no
       Source column (everything here is PocketBase) and no Clear button: the table belongs
       to PocketBase (D74). */
    function drawEntry(entry) {
      var levelCell = el("td", { class: "logs-level" });
      if (entry.level) levelCell.appendChild(badge(entry.level, entryLevelKind(entry.level)));
      else levelCell.appendChild(el("span", { class: "muted", title: "PocketBase recorded a level this API does not map" }, "—"));
      var messageCell = el("td", { class: "logs-message" }, el("span", { class: "message" }, entry.message));
      var dataCell = el("td", { class: "logs-fields" });
      if (entry.data && Object.keys(entry.data).length) {
        dataCell.appendChild(logDetail("data", entry.data, messageCell));
      }
      return el("tr", { class: "logs-row pb-logs-row" },
        el("td", { class: "logs-time", "data-sort": entry.time }, el("span", { class: "mono" }, api.formatDateTime(entry.time))),
        levelCell,
        dataCell,
        messageCell);
    }
    function noteRetention(retention) {
      if (!retention) return;
      var parts = [];
      if (retention.max_days !== null && retention.max_days !== undefined) {
        parts.push("PocketBase keeps " + retention.max_days + " day(s) of this log (its own setting, not the platform's log retention)");
      }
      if (retention.oldest) parts.push("oldest retained entry: " + api.formatDateTime(retention.oldest));
      if (parts.length) retentionNote.textContent = retentionNote.textContent.replace(/\s*$/, "") + " " + parts.join("; ") + ".";
    }
    async function fetchLogs(append) {
      var params = [];
      if (!append) {
        nextCursor = null;
        shownCount = 0;
        currentEntries = [];
        while (results.firstChild) results.removeChild(results.firstChild);
      }
      if (sinceInput.value) params.push("since=" + encodeURIComponent(api.fromLocalInput(sinceInput.value).toISOString()));
      if (untilInput.value) params.push("until=" + encodeURIComponent(api.fromLocalInput(untilInput.value).toISOString()));
      if (levelSelect.value) params.push("level=" + encodeURIComponent(levelSelect.value));
      var limit = Math.max(1, Math.min(1000, parseInt(limitInput.value || "200", 10) || 200));
      params.push("limit=" + limit);
      if (append && nextCursor) params.push("cursor=" + encodeURIComponent(nextCursor));
      setBusy(fetchBtn, true, "Loading…");
      try {
        var page = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/pocketbase-logs?" + params.join("&"));
        var entries = (page && page.entries) || [];
        nextCursor = (page && page.next_cursor) || null;
        if (!append) noteRetention(page && page.retention);
        if (!append && entries.length === 0) {
          results.appendChild(alertBox("warning", null, "No PocketBase log entries match these filters. An app that has never started has no PocketBase log yet."));
        }
        var body = results.querySelector(".pb-logs-table tbody");
        if (!body) {
          var table = el("table", { class: "logs-table pb-logs-table", "aria-label": "PocketBase log entries, newest first" },
            el("colgroup", null,
              el("col", { class: "logs-col-time" }),
              el("col", { class: "logs-col-level" }),
              el("col", { class: "logs-col-fields" }),
              el("col", { class: "logs-col-message" })),
            el("thead", null, el("tr", null,
              el("th", { scope: "col" }, "Time"),
              el("th", { scope: "col" }, "Level"),
              el("th", { scope: "col" }, "Data"),
              el("th", { scope: "col" }, "Message"))),
            el("tbody"));
          body = table.querySelector("tbody");
          results.appendChild(el("div", { class: "table-wrap" }, table));
        }
        entries.forEach(function (entry) {
          body.appendChild(drawEntry(entry));
          currentEntries.push(entry);
          shownCount++;
        });
        copyBtn.hidden = currentEntries.length === 0;
        var moreSlot = results.querySelector(".logs-more");
        if (moreSlot) moreSlot.remove();
        if (nextCursor) {
          var moreBtn = el("button", { type: "button", class: "button" }, "Load older entries");
          moreBtn.addEventListener("click", function () {
            fetchLogs(true);
          });
          results.appendChild(el("div", { class: "logs-more row" }, moreBtn, el("span", { class: "small muted" }, shownCount + " shown")));
        } else if (shownCount) {
          results.appendChild(el("p", { class: "small muted logs-more" }, shownCount + " entries shown — end of PocketBase's retained log for these filters."));
        }
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
      } finally {
        setBusy(fetchBtn, false);
      }
    }
    fetchBtn.addEventListener("click", function () {
      fetchLogs(false);
    });
    levelSelect.addEventListener("change", function () { fetchLogs(false); });
    fetchLogs(false);
  }

  /* ---------- Host notifications card (D41, D134) ---------- */

  /* Every channel receives every alert; the list of alerts is fixed on the server. */
  var ALERT_CHANNELS = [
    { value: "webhook", label: "Webhook" },
    { value: "telegram", label: "Telegram" },
    { value: "email", label: "Email" },
  ];

  /* The form of one channel. `build()` yields its PATCH value, or null after a toast. */
  function channelForm(type, current) {
    if (type === "webhook") {
      var url = textInput({ placeholder: "https://example.test/hook", value: current ? current.url : "" });
      var headers = el("textarea", { rows: 3, placeholder: "Authorization: Bearer …" });
      return {
        nodes: [
          field("Webhook URL", url, "Receives one JSON POST per alert."),
          field("Secret headers (optional, one per line)", headers, current && current.headers === null
            ? "Headers are stored. Leave blank to keep them, or enter new ones to replace them."
            : "For example a token your receiver checks. Never shown again."),
        ],
        build: function () {
          var value = { url: url.value.trim() };
          var lines = headers.value.split(/\r?\n/).filter(function (line) { return line.trim() !== ""; });
          if (!lines.length) return value;
          value.headers = {};
          for (var i = 0; i < lines.length; i++) {
            var colon = lines[i].indexOf(":");
            if (colon < 1) { toast("error", "Write each header as “Name: value”."); return null; }
            value.headers[lines[i].slice(0, colon).trim()] = lines[i].slice(colon + 1).trim();
          }
          return value;
        },
      };
    }
    if (type === "telegram") {
      var token = textInput({ type: "password", autocomplete: "off" });
      var chat = textInput({ placeholder: "e.g. 812345678", value: current ? current.chat_id : "" });
      return {
        nodes: [
          field("Telegram bot token", token, current ? "A token is stored. Leave blank to keep it." : "From @BotFather in Telegram."),
          field("Chat ID", chat, "Your own ID (message @userinfobot to find it), a group ID, or a public @channel. Send your bot a message first, or add it to the group."),
        ],
        build: function () {
          var value = { chat_id: chat.value.trim() };
          if (token.value.trim() !== "") value.bot_token = token.value.trim();
          return value;
        },
      };
    }
    var to = textInput({ placeholder: "ops@example.test, alerts@example.test", value: current ? current.to.join(", ") : "" });
    return {
      nodes: [field("Recipients (comma-separated)", to, "Sent with the Email settings above, which must be set up first.")],
      build: function () {
        return { to: to.value.split(/[\s,]+/).filter(function (address) { return address !== ""; }) };
      },
    };
  }

  function channelSummary(type, current) {
    if (!current) return "Not set up";
    if (type === "webhook") return current.url;
    return type === "telegram" ? "chat " + current.chat_id : current.to.join(", ");
  }

  /* Read-only dialog with arbitrary content; close only. */
  function infoDialog(title, nodes) {
    closeModal();
    var closeBtn = el("button", { type: "button", class: "button primary" }, "Close");
    var modal = el("div", { class: "modal modal-wide", role: "dialog", "aria-modal": "true" });
    modal.appendChild(el("h2", null, title));
    nodes.forEach(function (n) { modal.appendChild(n); });
    modal.appendChild(el("div", { class: "modal-actions" }, closeBtn));
    var backdrop = el("div", { class: "modal-backdrop" }, modal);
    backdrop.addEventListener("click", function (event) { if (event.target === backdrop) closeModal(); });
    closeBtn.addEventListener("click", closeModal);
    document.addEventListener("keydown", modalEscape, true);
    modalRoot.appendChild(backdrop);
    closeBtn.focus();
    return modal;
  }

  /* Generic modal with arbitrary content and an async save. */
  /* Single-step forms close at once on Cancel, Esc or a backdrop click. Only complex flows
   * (`confirmDiscard: true`) ask before throwing away typed edits. */
  function formDialog(opts) {
    closeModal();
    var errorSlot = el("div", null);
    var cancelBtn = el("button", { type: "button", class: "button" }, "Cancel");
    var saveBtn = el("button", { type: "button", class: "button primary" }, opts.saveLabel || "Save");
    var modal = el("div", { class: "modal modal-wide" + (opts.className ? " " + opts.className : ""), role: "dialog", "aria-modal": "true" });
    modal.appendChild(el("h2", null, opts.title));
    opts.nodes.forEach(function (n) { modal.appendChild(n); });
    modal.appendChild(errorSlot);
    modal.appendChild(el("div", { class: "modal-actions" }, cancelBtn, saveBtn));
    var backdrop = el("div", { class: "modal-backdrop" }, modal);
    // Every control opens with its initial state recorded, so Cancel, Esc and a click
    // on the dim backdrop can tell whether the operator has typed anything yet.
    var controlState = formControlState(modal);
    var busy = false;
    var prompting = false;
    function onKey(event) {
      if (event.key !== "Escape") return;
      event.preventDefault();
      if (prompting) {
        var keep = modalRoot.querySelector("[data-confirm-cancel]");
        if (keep) keep.click();
        return;
      }
      close(false);
    }
    function teardown() {
      document.removeEventListener("keydown", onKey, true);
      if (modalKeyGuard === onKey) modalKeyGuard = null;
    }
    function close(skipped) {
      if (busy || prompting) return;
      if (!skipped && opts.confirmDiscard && formDialogDirty(controlState)) {
        prompting = true;
        guardDiscard(opts.title, backdrop, function (discard) {
          prompting = false;
          if (discard) { teardown(); closeModal(); return; }
          // Put the form back exactly as it was, Escape listener included.
          modalRoot.appendChild(backdrop);
          modalKeyGuard = onKey;
          document.addEventListener("keydown", onKey, true);
          cancelBtn.focus();
        });
        return;
      }
      teardown();
      closeModal();
    }
    backdrop.addEventListener("click", function (event) { if (event.target === backdrop) close(false); });
    cancelBtn.addEventListener("click", function () { close(false); });
    // Escape is handled here, not by modalEscape, so the discard check sees the
    // same path as Cancel and a click on the dim backdrop.
    modalKeyGuard = onKey;
    document.addEventListener("keydown", onKey, true);
    saveBtn.addEventListener("click", async function () {
      while (errorSlot.firstChild) errorSlot.removeChild(errorSlot.firstChild);
      setBusy(saveBtn, true, opts.busyLabel || "Saving…");
      busy = true;
      try {
        var done = await opts.action();
        if (done === false) { busy = false; setBusy(saveBtn, false); return; }
        busy = false;
        teardown();
        closeModal();
      } catch (err) {
        busy = false;
        errorSlot.appendChild(errorAlert(err));
        setBusy(saveBtn, false);
      }
    });
    modalRoot.appendChild(backdrop);
    return modal;
  }

  /* D108: Host → Email. One upstream account and From address; the password is write-only. */
  async function renderMailCard(wrap, alertSlot, existing) {
    var card = existing || el("div", { class: "card mail-card", "aria-label": "Email" });
    card.replaceChildren(el("div", { class: "row card-head" }, el("h2", null, "Email")));
    if (!existing) wrap.appendChild(card);
    var cfg;
    try {
      cfg = await transport.request("/api/v1/host/mail");
    } catch (err) {
      card.appendChild(errorAlert(err));
      return;
    }
    card.appendChild(el("p", { class: "muted small" }, "One upstream account for apps that use host mail, and for email notifications. The password is never shown again."));
    var hostIn = textInput({ value: cfg.host || "", placeholder: "smtp.example.com" });
    var portIn = textInput({ type: "number", value: cfg.port ? String(cfg.port) : "587" });
    var userIn = textInput({ value: cfg.username || "", autocomplete: "off" });
    var passIn = textInput({ type: "password", placeholder: cfg.password_set ? "Unchanged" : "", autocomplete: "new-password" });
    var fromIn = textInput({ value: cfg.from || "", placeholder: "noreply@example.com" });
    var table = el("table", { class: "mail-table" },
      el("tr", null, el("th", null, "Variable"), el("th", null, "Value"), el("th", null, "Details")));
    table.appendChild(settingRow("SMTP host", hostIn, null, "The upstream mail server."));
    table.appendChild(settingRow("SMTP port", portIn, null, "465 uses TLS; any other port uses STARTTLS."));
    table.appendChild(settingRow("SMTP username", userIn, null, "The upstream account."));
    table.appendChild(settingRow("SMTP password", passIn, null, "Kept on the host only."));
    table.appendChild(settingRow("From address", fromIn, null, "The one address every app message is sent from."));
    card.appendChild(el("div", { class: "table-wrap" }, table));
    var saveBtn = el("button", { type: "button", class: "button primary" }, "Save email settings");
    var testBtn = el("button", { type: "button", class: "button" }, "Send test email");
    var actions = el("div", { class: "form-actions" }, saveBtn);
    if (cfg.configured) actions.appendChild(testBtn);
    card.appendChild(actions);
    saveBtn.addEventListener("click", async function () {
      var patch = {};
      if (hostIn.value.trim() !== (cfg.host || "")) patch.host = hostIn.value.trim();
      if (portIn.value.trim() !== (cfg.port ? String(cfg.port) : "")) patch.port = Number(portIn.value);
      if (userIn.value.trim() !== (cfg.username || "")) patch.username = userIn.value.trim();
      if (passIn.value !== "") patch.password = passIn.value;
      if (fromIn.value.trim() !== (cfg.from || "")) patch.from = fromIn.value.trim();
      if (!Object.keys(patch).length) { toast("error", "No email settings changed."); return; }
      setBusy(saveBtn, true, "Saving…");
      try {
        await transport.request("/api/v1/host/mail", { method: "PATCH", body: patch });
        toast("success", "Email settings saved.");
        renderMailCard(wrap, alertSlot, card);
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
        setBusy(saveBtn, false);
      }
    });
    testBtn.addEventListener("click", function () {
      var to = textInput({ type: "email", placeholder: "you@example.com", autocomplete: "email" });
      formDialog({
        title: "Send test email",
        saveLabel: "Send test email",
        busyLabel: "Sending…",
        nodes: [field("Recipient", to)],
        action: async function () {
          if (!to.value.trim()) { toast("error", "Enter a recipient."); return false; }
          await transport.request("/api/v1/host/mail/test", { method: "POST", body: { to: to.value.trim() } });
          toast("success", "Test email accepted by the upstream.");
          renderMailCard(wrap, alertSlot, card);
        },
      });
    });
  }

  /* D108: App Settings → Email. Explicit opt-in; replaces the app's own SMTP settings. */
  async function renderAppMailCard(app, wrap, alertSlot, existing) {
    var card = existing || el("div", { class: "card mail-card", "aria-label": "Email" });
    card.replaceChildren(el("h2", null, "Email"));
    if (!existing) wrap.appendChild(card);
    var mail;
    try {
      mail = await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/mail");
    } catch (err) {
      card.appendChild(errorAlert(err));
      return;
    }
    var useIn = switchInput(mail.use_host_mail);
    useIn.disabled = !mail.use_host_mail && !mail.host_from;
    var fromIn = textInput({ value: mail.host_from || "" });
    fromIn.readOnly = true;
    var nameIn = textInput({ value: mail.sender_name || "", placeholder: app.id, maxlength: 64 });
    var table = el("table", { class: "mail-table" },
      el("tr", null, el("th", null, "Variable"), el("th", null, "Value"), el("th", null, "Details")));
    table.appendChild(settingRow("Use host mail", useIn, null,
      mail.host_from ? "Replaces this app's own SMTP settings; off disables them." : "Set up Email on the Host page first."));
    table.appendChild(settingRow("From address", fromIn, null, "Set by the host."));
    table.appendChild(settingRow("Sender name", nameIn, null, "Shown as the sender; defaults to the app id."));
    card.appendChild(el("div", { class: "table-wrap" }, table));
    var saveBtn = el("button", { type: "button", class: "button primary" }, "Save email settings");
    card.appendChild(el("div", { class: "form-actions" }, saveBtn));
    if (managedAccessOff(app)) {
      useIn.disabled = true;
      nameIn.disabled = true;
      saveBtn.disabled = true;
      card.insertBefore(managedAccessNote(app), card.children[1]);
    }
    saveBtn.addEventListener("click", async function () {
      var body = { use_host_mail: useIn.checked };
      if (useIn.checked) body.sender_name = nameIn.value.trim() === "" ? null : nameIn.value.trim();
      setBusy(saveBtn, true, "Saving…");
      try {
        await transport.request("/api/v1/apps/" + encodeURIComponent(app.id) + "/mail", { method: "PUT", body: body });
        toast("success", useIn.checked ? "This app now sends through host mail." : "This app's email is turned off.");
        renderAppMailCard(app, wrap, alertSlot, card);
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
        setBusy(saveBtn, false);
      }
    });
  }

  async function renderNotificationsCard(wrap, alertSlot) {
    var card = el("div", { class: "card" });
    var actions = el("div", { class: "card-head-actions" });
    card.appendChild(el("div", { class: "row card-head" }, el("h2", null, "Notifications"), actions));
    card.appendChild(el("p", { class: "muted small" }, "Get a message when something goes wrong: an app crashes or won't start, a deployment or backup fails, a limit is reached, a scheduled job is missed, or the disk is nearly full. Each app can opt out in its settings."));
    wrap.appendChild(card);
    var cfg;
    try {
      cfg = await transport.request("/api/v1/host/notifications");
    } catch (err) {
      card.appendChild(errorAlert(err));
      return;
    }
    var healthBtn = el("button", { type: "button", class: "button small" }, "Delivery health");
    healthBtn.addEventListener("click", function () { openDeliveryHealth(cfg.delivery); });
    actions.appendChild(healthBtn);

    async function save(type, value) {
      var patch = {};
      patch[type] = value;
      await transport.request("/api/v1/host/notifications", { method: "PATCH", body: patch });
      toast("success", "Notification settings saved.");
      renderHost();
    }

    /* D134: what an upgrade could not carry over stays here until that channel is saved. */
    if (cfg.retired.indexOf("smtp") >= 0) {
      var dismiss = el("button", { type: "button", class: "button small" }, "I don't need email alerts");
      dismiss.addEventListener("click", async function () {
        try {
          await save("email", null);
        } catch (err) {
          alertSlot.appendChild(errorAlert(err));
        }
      });
      card.appendChild(alertBox("warning", "Email alerts are off", [
        el("p", null, "Your old mail server settings for alerts were not carried over. Set up Email above, then enter the recipients here again."), dismiss]));
    }
    if (cfg.retired.indexOf("webhook_format") >= 0) {
      card.appendChild(alertBox("warning", "Webhook messages have a new format",
        "Your old body template or ntfy preset is no longer used. The webhook now receives standard JSON. Check that your receiver accepts it, then edit and save the webhook to clear this notice."));
    }

    function openEditor(channel) {
      var form = channelForm(channel.value, cfg[channel.value]);
      formDialog({
        title: (cfg[channel.value] ? "Edit " : "Set up ") + channel.label,
        nodes: form.nodes,
        saveLabel: "Save notification settings",
        action: async function () {
          var value = form.build();
          if (value === null) return false;
          await save(channel.value, value);
        },
      });
    }

    async function sendTest(channel, button) {
      setBusy(button, true, "Sending…");
      try {
        var result = await transport.request("/api/v1/host/notifications/test", { method: "POST", body: { channel: channel.value } });
        if (result.delivered) toast("success", "Test " + channel.label + " delivered.");
        else toast("error", "Test " + channel.label + " failed: " + result.error);
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
      } finally {
        setBusy(button, false);
      }
    }

    function confirmRemove(channel) {
      confirmDialog({
        title: "Remove " + channel.label + " notifications?",
        body: "Its settings are deleted. Other channels keep working.",
        confirmLabel: "Remove",
        danger: true,
        action: function () { return save(channel.value, null); },
      });
    }

    var table = el("table", null,
      el("tr", null, el("th", null, "Channel"), el("th", null, "Sends to"), el("th", { class: "sort-blank" }, "")));
    ALERT_CHANNELS.forEach(function (channel) {
      var current = cfg[channel.value];
      var edit = el("button", { type: "button", class: "button small", "aria-label": (current ? "Edit " : "Set up ") + channel.label }, current ? "Edit" : "Set up");
      edit.addEventListener("click", function () { openEditor(channel); });
      var buttons = [edit];
      if (current) {
        var test = el("button", { type: "button", class: "button small", "aria-label": "Test " + channel.label }, "Test");
        test.addEventListener("click", function () { sendTest(channel, test); });
        var remove = el("button", { type: "button", class: "button danger small", "aria-label": "Remove " + channel.label }, "Remove");
        remove.addEventListener("click", function () { confirmRemove(channel); });
        buttons = [test, edit, remove];
      }
      table.appendChild(el("tr", null,
        el("td", null, el("strong", null, channel.label)),
        el("td", { class: current ? "small mono" : "small muted" }, channelSummary(channel.value, current)),
        el("td", { "data-label": "", class: "row-actions" }, buttons)));
    });
    card.appendChild(el("div", { class: "table-wrap" }, table));
  }

  /* In-memory delivery counters (D48) in a dialog: counters only, never a
   * payload or destination. Opened fresh each time from the live settings. */
  function openDeliveryHealth(delivery) {
    infoDialog("Delivery health", [
      kvList([
        ["Delivered", String(delivery.delivered)],
        ["Dropped (queue or concurrency full)", String(delivery.dropped)],
        ["Failed for good", String(delivery.failed)],
        ["Retried attempts", String(delivery.retried)],
        ["Recovered by a retry", String(delivery.retry_succeeded)],
        ["Queue / concurrency", delivery.queue_capacity + " queued capacity, " + delivery.concurrency + " at once"],
        ["Attempts per channel", "up to " + delivery.max_attempts_per_channel],
      ]),
      el("p", { class: "small muted", "data-testid": "delivery-health-note" },
        "Counters for this gateway process only, and they reset on restart. Dropped messages had no attempt. Failed deliveries had no confirmed success. A webhook can process a request before returning an error, so retries can produce duplicates."),
    ]);
  }

  /* ---------- Host page ---------- */

  async function renderHost() {
    markNav("host");
    var page = el("div", null);
    page.appendChild(pageHeader("Host"));
    var wrap = el("div", { class: "stack" });
    var alertSlot = el("div", null);
    wrap.appendChild(alertSlot);
    page.appendChild(wrap);
    replaceMain(page);
    var loading = el("p", { class: "muted" }, "Loading host settings…");
    wrap.appendChild(loading);

    var settings;
    var status;
    try {
      [settings, status] = await Promise.all([
        transport.request("/api/v1/host/settings"),
        transport.request("/api/v1/host/status").catch(function () { return null; }),
      ]);
    } catch (err) {
      loading.remove();
      alertSlot.appendChild(errorAlert(err));
      return;
    }
    if (!page.isConnected) return;
    loading.remove();

    var settingsCard = el("div", { class: "card" });
    settingsCard.appendChild(el("h2", null, "Host settings"));
    var appDefaults = settings.application_defaults;
    var defaults = {
      mode: choiceInput([{value:"on-demand",label:"On demand"},{value:"always-on",label:"Always on"},{value:"disabled",label:"Disabled"}], appDefaults.mode),
      managed_access: switchInput(appDefaults.managed_access !== false),
      egress: switchInput(appDefaults.egress),
      lan_egress: switchInput(appDefaults.lan_egress),
      admin_ui: switchInput(appDefaults.admin_ui),
      idle_timeout: textInput({type:"number",value:String(appDefaults.idle_timeout)}),
      exec_timeout: textInput({type:"number",value:String(appDefaults.exec_timeout)}),
      storage_allowance: sizeInput(appDefaults.storage_allowance, "Storage allowance"),
      memory_limit: memoryInput(appDefaults.memory_limit, status && status.memory_total_bytes, "Memory limit"),
    };
    var baseInput = textInput({ value: settings.base_domain || "", placeholder: settings.app_base });
    baseInput.readOnly = !!settings.base_domain_supplied;
    var workersInput = textInput({ type: "number", placeholder: "Unlimited", value: settings.max_active_workers == null ? "" : String(settings.max_active_workers) });
    var floorInput = textInput({ type: "number", value: toMibString(settings.storage_floor_bytes) });
    var bodyInput = textInput({ type: "number", value: toMibString(settings.request_body_max_bytes) });
    var logBytesInput = textInput({ type: "number", value: toMibString(settings.log_max_bytes) });
    var logAgeInput = textInput({ type: "number", value: String(settings.log_max_age_days) });
    var sleepInput = switchInput(!!settings.scheduled_jobs_may_sleep);
    var customInput = switchInput(!!settings.allow_custom_runtimes);
    var zones = typeof Intl.supportedValuesOf === "function" ? Intl.supportedValuesOf("timeZone") : [];
    ["UTC", settings.timezone].forEach(function (z) { if (z && zones.indexOf(z) < 0) zones.unshift(z); });
    var zoneInput = el("select", null, el("option", { value: "" }, "Server default"));
    zones.forEach(function (z) { zoneInput.appendChild(el("option", { value: z }, z)); });
    zoneInput.value = settings.timezone || "";
    customInput.disabled = !settings.custom_runtimes_available;
    var unknownAppInput = textInput({ value: settings.unknown_app_redirect_url || "", placeholder: "(show 404)" });
    var unknownHostInput = textInput({ value: settings.unknown_host_redirect_url || "", placeholder: "(show 404)" });
    var saveBtn = el("button", { type: "button", class: "button primary" }, "Save host settings");
    var initial = {
      base_domain: settings.base_domain,
      max_active_workers: settings.max_active_workers == null ? "" : String(settings.max_active_workers),
      storage_floor_bytes: toMibString(settings.storage_floor_bytes),
      request_body_max_bytes: toMibString(settings.request_body_max_bytes),
      log_max_bytes: toMibString(settings.log_max_bytes),
      log_max_age_days: String(settings.log_max_age_days),
      scheduled_jobs_may_sleep: !!settings.scheduled_jobs_may_sleep,
      timezone: settings.timezone,
      allow_custom_runtimes: !!settings.allow_custom_runtimes,
      unknown_app_redirect_url: settings.unknown_app_redirect_url,
      unknown_host_redirect_url: settings.unknown_host_redirect_url,
    };
    var hostRow = settingRow;
    // Column widths are a CSS rule on .host-settings-table, not an inline
    // `col.style.width`: the dashboard's CSP allows style-src 'self' and no inline
    // style, so a style attribute is refused (the widths never applied) and logs
    // a console error.
    var settingsTable = el("table", { class: "host-settings-table" },
      el("tr", null, el("th", null, "Variable"), el("th", null, "Value"), el("th", null, "Details")));
    settingsTable.appendChild(hostRow("Base domain", baseInput, null,
      "What follows an app's name in its address.",
      settings.base_domain_supplied ? "Set by BASE_DOMAIN in the container environment." : null));
    settingsTable.appendChild(hostRow("Timezone", zoneInput, null,
      "Backup schedules run, and times are shown, in this zone."));
    settingsTable.appendChild(hostRow("Max apps running", workersInput, null,
      "The most apps awake at once; blank means no limit.",
      status && status.suggested_max_active_workers ? "This host's memory fits about " + status.suggested_max_active_workers + "." : null));
    settingsTable.appendChild(hostRow("Min host storage free", floorInput, "MiB",
      "Uploads and deploys pause below this much free disk; 0 turns it off.", mibNote(settings.storage_floor_bytes)));
    settingsTable.appendChild(hostRow("Max app request size", bodyInput, "MiB",
      "The largest single request an app accepts.", mibNote(settings.request_body_max_bytes)));
    settingsTable.appendChild(hostRow("Log max size per app", logBytesInput, "MiB",
      "Older entries are pruned past this size.", mibNote(settings.log_max_bytes)));
    settingsTable.appendChild(hostRow("Log retention", logAgeInput, "days",
      "Older entries are pruned after this many days."));
    settingsTable.appendChild(hostRow("Sleep apps with scheduled jobs", sleepInput, null,
      "On lets an app with scheduled jobs sleep between runs."));
    settingsTable.appendChild(hostRow("Allow custom runtimes", customInput, null,
      "Lets apps you switch on run their own PocketBase binary.",
      settings.custom_runtimes_available ? null : "Set APPS_CUSTOM_RUNTIME=true to enable."));
    settingsTable.appendChild(hostRow("Unknown app redirect", unknownAppInput, null,
      "Where an unused name under the base domain goes; blank shows a 404."));
    settingsTable.appendChild(hostRow("Unknown host redirect", unknownHostInput, null,
      "Where any other unmatched host goes; blank shows a 404."));
    // Application defaults are a sub-section with their own border and table.
    var defaultsTable = el("table", { class: "host-settings-table app-defaults-table" },
      el("tr", null, el("th", null, "Variable"), el("th", null, "Value"), el("th", null, "Details")));
    var defaultRows = {
      mode: ["Runtime mode", "On demand sleeps when idle; always on keeps the app running."],
      managed_access: ["Managed PocketBase access", "Lets " + productLabel() + " manage users, data and email in the app."],
      egress: ["Outbound internet access", "Lets the app reach public internet addresses."],
      lan_egress: ["Private LAN access", "Lets the app reach services on your private network."],
      admin_ui: ["PocketBase admin on the app's address", "On allows access to /_/ on the app's URL; off allows access via this interface in the app page."],
      idle_timeout: ["Idle timeout", "An on-demand app sleeps after this long without requests."],
      exec_timeout: ["Execution timeout", "The longest an app may take to start answering, or pause while sending."],
      storage_allowance: ["Storage allowance", "The most disk an app may use; blank means no limit."],
      memory_limit: ["Memory limit", "The most memory an app may use."],
    };
    Object.keys(defaults).forEach(function (key) {
      defaultsTable.appendChild(hostRow(defaultRows[key][0], defaults[key], key.indexOf("timeout") >= 0 ? "seconds" : null, defaultRows[key][1]));
    });
    settingsCard.appendChild(el("div", { class: "table-wrap" }, settingsTable));
    // Application defaults are their own card beside Host settings, not nested in it.
    var defaultsCard = el("div", { class: "card app-defaults" },
      el("h2", null, "New app defaults"),
      el("p", { class: "muted small" }, "Each new app starts with these; existing apps keep their own settings."),
      el("div", { class: "table-wrap" }, defaultsTable));
    saveBtn.addEventListener("click", async function () {
      var patch = {};
      var nextDefaults = {
        egress: defaults.egress.checked, lan_egress: defaults.lan_egress.checked,
        admin_ui: defaults.admin_ui.checked, managed_access: defaults.managed_access.checked, mode: defaults.mode.value,
        idle_timeout: Number(defaults.idle_timeout.value), exec_timeout: Number(defaults.exec_timeout.value),
        storage_allowance: defaults.storage_allowance.value.trim(), memory_limit: defaults.memory_limit.value.trim(),
      };
      if (JSON.stringify(nextDefaults) !== JSON.stringify(appDefaults)) patch.application_defaults = nextDefaults;
      var formState = {
        base_domain: baseInput.value.trim() === "" ? null : baseInput.value.trim(),
        max_active_workers: workersInput.value.trim(),
        storage_floor_bytes: floorInput.value.trim(),
        request_body_max_bytes: bodyInput.value.trim(),
        log_max_bytes: logBytesInput.value.trim(),
        log_max_age_days: logAgeInput.value.trim(),
        scheduled_jobs_may_sleep: sleepInput.checked,
        timezone: zoneInput.value || null,
        allow_custom_runtimes: customInput.checked,
        unknown_app_redirect_url: unknownAppInput.value.trim() === "" ? null : unknownAppInput.value.trim(),
        unknown_host_redirect_url: unknownHostInput.value.trim() === "" ? null : unknownHostInput.value.trim(),
      };
      if (formState.base_domain !== initial.base_domain) patch.base_domain = formState.base_domain;
      ["max_active_workers", "storage_floor_bytes", "request_body_max_bytes", "log_max_bytes", "log_max_age_days"].forEach(function (key) {
        if (formState[key] !== initial[key]) {
          if (key === "max_active_workers" && formState[key] === "") {
            patch[key] = null; // D54: blank unsets the cap; the API stores no value
            return;
          }
          var n = Number(formState[key]);
          if (!/^\d+$/.test(formState[key]) || !isFinite(n)) {
            patch[key] = formState[key]; // let the API produce the authoritative error
          } else {
            patch[key] = key === "storage_floor_bytes" || key === "request_body_max_bytes" || key === "log_max_bytes" ? n * BYTES_PER_MIB : n;
          }
        }
      });
      if (formState.scheduled_jobs_may_sleep !== initial.scheduled_jobs_may_sleep) patch.scheduled_jobs_may_sleep = formState.scheduled_jobs_may_sleep;
      if (formState.timezone !== initial.timezone) patch.timezone = formState.timezone;
      if (formState.allow_custom_runtimes !== initial.allow_custom_runtimes) patch.allow_custom_runtimes = formState.allow_custom_runtimes;
      ["unknown_app_redirect_url", "unknown_host_redirect_url"].forEach(function (key) {
        if (formState[key] !== initial[key]) patch[key] = formState[key];
      });
      if (Object.keys(patch).length === 0) {
        toast("error", "No host settings changed.");
        return;
      }
      setBusy(saveBtn, true, "Saving…");
      try {
        var saved = await transport.request("/api/v1/host/settings", { method: "PATCH", body: patch });
        api.setTimeZone(saved.timezone);
        toast("success", "Host settings saved. Base domain: " + saved.app_base + ".");
        renderHost();
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
      } finally {
        setBusy(saveBtn, false);
      }
    });
    wrap.appendChild(settingsCard);
    wrap.appendChild(defaultsCard);
    // One save covers both cards, so it sits below them rather than in either.
    wrap.appendChild(el("div", { class: "form-actions" }, saveBtn));
    renderMailCard(wrap, alertSlot);
    renderNotificationsCard(wrap, alertSlot);

    if (status) wrap.insertBefore(hostStatusCard(status), settingsCard);
  }

  /* The host's live state, first on the page: four facts and a disk meter, with the
     enforcement detail one click away rather than spread across the page. */
  function hostStatusCard(status) {
    var card = el("div", { class: "card host-status" });
    var used = Math.max(0, (status.total_bytes || 0) - (status.free_bytes || 0));
    var meter = status.total_bytes ? meterBar([{ value: used, className: status.below_floor ? "hot" : "" }], status.total_bytes, "Disk used") : null;
    card.appendChild(el("div", { class: "card-head" }, el("h2", null, "Live host status")));
    card.appendChild(el("div", { class: "host-stats" },
      el("div", { class: "host-stat host-stat-disk" },
        el("span", { class: "gauge-label" }, "Free disk"),
        el("span", { class: "gauge-value" }, api.formatBytes(status.free_bytes)),
        meter,
        el("span", { class: "gauge-note" }, "of " + api.formatBytes(status.total_bytes) + " · uploads pause below " + api.formatBytes(status.storage_floor_bytes))),
      el("div", { class: "host-stat" },
        el("span", { class: "gauge-label" }, "Apps awake"),
        el("span", { class: "gauge-value" }, String(status.active_workers)),
        el("span", { class: "gauge-note" }, status.max_active_workers == null ? "no limit" : "of " + status.max_active_workers + " allowed")),
      el("div", { class: "host-stat" },
        el("span", { class: "gauge-label" }, "Apps"),
        el("span", { class: "gauge-value" }, String(status.apps)),
        el("span", { class: "gauge-note" }, "on this host"))));
    if (status.below_floor) card.appendChild(alertBox("error", "Below the storage floor", "Uploads, activations and portability operations are refused until free space recovers."));
    var hasLimits = status.limits && status.limits.length;
    if (hasLimits || status.capabilities) {
      var more = el("details", { class: "disclosure" }, el("summary", null, "How limits are enforced"));
      if (hasLimits) {
        var table = el("table", { class: "limits-table" });
        table.appendChild(el("tr", null, el("th", null, "Limit"), el("th", null, "Kind"), el("th", null, "Note")));
        status.limits.forEach(function (limit) {
          table.appendChild(el("tr", null, el("td", { class: "mono" }, limit.name), el("td", null, badge(limit.kind, limit.kind === "hard" ? "ok" : "")), el("td", { class: "small" }, limit.note)));
        });
        more.appendChild(el("div", { class: "table-wrap" }, table));
      }
      if (status.capabilities) {
        more.appendChild(el("h3", null, "Capabilities"));
        Object.keys(status.capabilities).forEach(function (name) {
          var cap = status.capabilities[name];
          more.appendChild(el("div", { class: "capability" },
            el("div", { class: "row" }, el("strong", { class: "mono" }, name), cap && cap.mode ? badge(cap.mode, cap.mode === "unsupported" ? "bad" : "info") : null),
            cap && cap.reason ? el("span", { class: "small muted" }, cap.reason) : null));
        });
      }
      card.appendChild(more);
    }
    return card;
  }

  /* ---------- Keys page ---------- */

  /* D60: one app's permission bits as a short, readable list. */
  var KEY_PERMISSION_LABELS = [
    ["upload_releases", "upload"],
    ["deploy", "deploy"],
    ["data_access", "data access"],
  ];

  var KEY_PERMISSION_COLUMNS = [
    { key: "upload_releases", name: "Upload code", head: "Upload code", sub: "upload only",
      help: "Stage release bundles without running them" },
    { key: "deploy", name: "Deploy & manage", head: "Deploy & manage", sub: "make live, settings",
      help: "Activate, roll back or delete releases, control app availability, change variables and secrets, read and clear logs and manage external domains" },
    { key: "data_access", name: "Data access", head: "Data access", sub: "app records",
      help: "Read, create, update and delete records in current and future ordinary collections. Bypasses app rules. Excludes auth and system collections." },
  ];

  function permissionSummary(permissions) {
    permissions = permissions || {};
    var on = KEY_PERMISSION_LABELS.filter(function (p) { return permissions[p[0]]; })
      .map(function (p) { return p[1]; });
    return on.length ? on.join(", ") : "none";
  }

  /* D63: a key that is revoked or past its expiry cannot authenticate, so it belongs in
     the collapsed stub table rather than beside the working keys. */
  function isDeadKey(key) {
    if (key.revoked_at) return true;
    if (!key.expires_at) return false;
    var at = Date.parse(key.expires_at);
    return isFinite(at) && at <= Date.now();
  }

  /* A cell showing a date sorts by the timestamp behind it, not by the form it takes:
     `—` for a missing value keeps it last whichever way the column sorts. */
  function datedCell(iso, shown, className) {
    return el("td", { class: className, "data-sort": iso || null }, shown);
  }

  /* A "nothing here yet" line is a table row for its colspan, not a record: it is
     never sorted among the records the operator is ordering. */
  function fillerRow(colspan, text) {
    return el("tr", { class: "is-filler" }, el("td", { colspan: String(colspan), class: "muted" }, text));
  }

  /* One table renderer for every list: `stubs` adds the deletion action and the
     dead-key wording, so the tables cannot drift apart.
     D63: host-scope keys and app-scope keys are the two things an operator looks
     for here, so they get separate tables. Both are built by buildKeysTable and
     share the .keys-table column widths, so the two read as one grid split by
     purpose. */
  function isHostKey(key) {
    return !!(key.scope && key.scope.type === "host");
  }

  // Column widths live in app.css (.keys-table), not in inline styles: the
  // dashboard's CSP allows style-src 'self' and no inline style, so `col.style`
  // was refused and logged a console error.
  function buildKeysTable(rows, stubs, canRotate, appOptions) {
    appOptions = appOptions || [];
    var table = el("table", { class: "keys-table" });
    // No hidden text in the action heading: the buttons name their own action, and
    // an absolutely-positioned visually-hidden span escapes the table's overflow and
    // widens the page on a phone.
    table.appendChild(el("tr", null,
      el("th", null, "Name"),
      el("th", null, "ID"),
      el("th", null, "Apps"),
      el("th", { title: "Whether the key may create apps, and how many it may hold" }, "Create apps"),
      el("th", { title: "Whether the key may delete the apps in its set" }, "Delete Own Apps"),
      el("th", { title: "A disabled key is refused until it is switched on again; nothing else about it changes" }, "Enabled"),
      el("th", null, "Created"),
      el("th", null, "Expires"),
      el("th", null, "Last used"),
      el("th", { class: "sort-blank" }, "")));
    rows.forEach(function (key) {
      var scope = key.scope || {};
      var duties = scope.app_management || {};
      var appsCell = el("td", { class: "key-apps" });
      var createCell = el("td", { class: "key-flag" });
      var deleteCell = el("td", { class: "key-flag" });
      if (scope.type === "host") {
        // D4/D5: a host key reaches the whole platform, so every column says so.
        appsCell.appendChild(titled(badge("all apps"), "Host key: every app and every host operation."));
        createCell.appendChild(badge("unlimited"));
        deleteCell.appendChild(el("span", { class: "key-flag-text" }, "yes"));
      } else if (scope.type === "apps") {
        // D60: the tooltip lists each app with its permissions, so a review needs no second request.
        var list = scope.apps || [];
        var countText = list.length === 1 ? "1 app" : list.length + " apps";
        var detail = list.map(function (entry) { return entry.app + ": " + permissionSummary(entry.permissions); });
        appsCell.appendChild(titled(badge(countText), detail.length ? detail.join("\n") : "No apps yet."));
        // D64: the optional duties.
        createCell.appendChild(duties.create_apps ? badge(duties.unlimited ? "unlimited" : "up to " + duties.max_apps) : el("span", { class: "muted" }, "no"));
        deleteCell.appendChild(el("span", { class: "key-flag-text" }, duties.delete_apps ? "yes" : "no"));
      } else {
        appsCell.appendChild(titled(badge("1 app"), "app: " + (scope.app || "?")));
        createCell.appendChild(el("span", { class: "muted" }, "no"));
        deleteCell.appendChild(el("span", { class: "key-flag-text" }, "no"));
      }
      // D77: on by default; the environment-supplied key cannot be switched off.
      var enabledCell = el("td", { class: "key-flag" });
      if (!stubs) {
        var toggle = el("input", { type: "checkbox", class: "key-enabled" });
        toggle.checked = key.enabled !== false;
        toggle.setAttribute("aria-label", "Enabled: " + key.name);
        if (key.supplied) {
          toggle.disabled = true;
          toggle.title = "Supplied by the environment: always enabled.";
        } else if (!canRotate) {
          toggle.disabled = true;
          toggle.title = "Only a host key can change this.";
        } else {
          toggle.addEventListener("change", async function () {
            var want = toggle.checked;
            toggle.disabled = true;
            try {
              await transport.request("/api/v1/keys/" + encodeURIComponent(key.id), { method: "PATCH", body: { enabled: want } });
              toast("success", want ? "Key enabled." : "Key disabled.");
            } catch (err) {
              toast("error", (err && err.message) || "Could not change the key.");
            }
            renderKeys();
          });
        }
        enabledCell.appendChild(toggle);
      }
      // The action buttons sit in a flex row so they keep a gap; a bare td ignores gap.
      var actionBox = el("div", { class: "key-actions" });
      var actionCell = el("td", { "data-label": "" }, actionBox);
      if (stubs) {
        actionBox.appendChild(badge(key.revoked_at ? "revoked" : "expired"));
        // D63: the environment-owned row comes back on the next start, so it has no delete.
        if (!key.supplied) {
          var deleteBtn = el("button", { type: "button", class: "button danger small" }, "Delete");
          deleteBtn.addEventListener("click", function () {
            confirmDialog({
              title: "Delete the key row \"" + key.name + "\" (" + key.id + ")?",
              body: "The row is removed from the key list permanently; there is no undo. The key already cannot authenticate, so nothing changes for any client. Its name, scope and dates are no longer listed here.",
              confirmLabel: "Delete row",
              danger: true,
              action: async function () {
                await transport.request("/api/v1/keys/" + encodeURIComponent(key.id) + "?purge=true", { method: "DELETE" });
                toast("success", "Key row deleted.");
              },
            }).then(function (done) {
              if (done) renderKeys();
            });
          });
          actionBox.appendChild(deleteBtn);
        }
      } else if (key.supplied) {
        // The token comes from the operator's environment, so the API refuses a
        // revoke (409 supplied_key) and the next start would re-apply it anyway.
        actionBox.appendChild(
          el("span", {
            class: "badge supplied",
            title: "Supplied by the environment (the configured management key). Change or remove that variable and restart the platform instead of revoking it here.",
          }, "Docker supplied")
        );
      } else {
        var revokeBtn = el("button", { type: "button", class: "button danger small" }, "Revoke");
        revokeBtn.addEventListener("click", function () {
          confirmDialog({
            title: "Revoke key \"" + key.name + "\" (" + key.id + ")?",
            body: "Requests with this key stop working immediately and its sessions end. The row moves to the collapsed list below, where it can be deleted permanently. The platform refuses to revoke the last non-expiring host key, so create a replacement first if needed.",
            confirmLabel: "Revoke key",
            danger: true,
            action: async function () {
              await transport.request("/api/v1/keys/" + encodeURIComponent(key.id), { method: "DELETE" });
              toast("success", "Key revoked.");
            },
          }).then(function (done) {
            if (done) renderKeys();
          });
        });
        // D67: change what this key may do without issuing a new token, through the same
        // wizard used to create one, pre-filled from the row.
        if (canRotate) {
          var editBtn = el("button", { type: "button", class: "button small" }, "Edit");
          editBtn.addEventListener("click", function () {
            openKeyDialog(appOptions, key);
          });
          actionBox.appendChild(editBtn);
        }
        // D65: replace the token in place; the key keeps its id, name, scope and
        // expiry, so nothing else has to be re-entered. Only a host key or
        // session can rotate, so the button appears only for a host caller.
        if (canRotate) {
          var rotateBtn = el("button", { type: "button", class: "button small" }, "Rotate");
          rotateBtn.addEventListener("click", function () {
            var action = async function () {
              var rotated = await transport.request("/api/v1/keys/" + encodeURIComponent(key.id) + "/rotate", { method: "POST", body: {} });
              return rotated;
            };
            confirmDialog({
              title: "Rotate key \"" + key.name + "\" (" + key.id + ")?",
              body: "The current token stops working immediately and any dashboard session signed in with it ends. The key keeps its ID, name, scope and expiry, and nothing else about the platform changes. The new token is shown once, right after — copy it into whatever uses this key, or give an agent the new prompt.",
              confirmLabel: "Rotate key",
              action: async function () {
                var rotated = await action();
                showNewToken(key, rotated && rotated.token, null, rotated);
              },
            }).then(function (done) {
              if (done) renderKeys();
            });
          });
          actionBox.appendChild(rotateBtn);
        }
        actionBox.appendChild(revokeBtn);
      }
      // Dates: Created is the day; the exact moment is the tooltip. Last used is how long ago,
      // with the exact moment as the tooltip. Expires keeps the full reading.
      var lastUsedCell = el("td", { class: "small key-date" }, api.formatAgo(key.last_used_at, Date.now()));
      if (key.last_used_at) {
        lastUsedCell.title = api.formatDateTime(key.last_used_at);
        lastUsedCell.setAttribute("data-sort", key.last_used_at);
      }
      table.appendChild(
        el("tr", null,
          el("td", null, el("strong", null, key.name)),
          el("td", { class: "mono small" }, key.id),
          appsCell,
          createCell,
          deleteCell,
          enabledCell,
          datedCell(key.created_at, api.formatDate(key.created_at), "small key-date"),
          datedCell(key.expires_at, key.expires_at ? api.formatDateTime(key.expires_at) : "never", "small"),
          lastUsedCell,
          actionCell)
      );
    });
    return table;
  }

  /* D65: the rotated token exists only in this response, so it is shown once, in
     the same token box creation uses. Nothing is written to browser storage. */
  function showNewToken(key, token, email, rotated) {
    var shown = el("input", { type: "text", readonly: true, class: "mono", value: token || "" });
    shown.setAttribute("aria-label", email ? "Generated password" : "New key token (shown once)");
    var copyBtn = el("button", { type: "button", class: "button small" }, "Copy");
    copyBtn.addEventListener("click", function () {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(token).then(
          function () { toast("success", email ? "Password copied." : "Token copied."); },
          function () {
            shown.select();
            toast("error", "Copy failed — copy the selected text manually.");
          }
        );
      } else {
        shown.select();
        toast("error", "Clipboard unavailable — copy the selected text manually.");
      }
    });
    var dismissBtn = el("button", { type: "button", class: "button small" }, "Dismiss — I saved it");
    dismissBtn.addEventListener("click", function () {
      shown.value = "";
      closeModal();
    });
    var status = el("span", { class: "small muted", role: "status" });
    var prompt = rotated && rotated.claim ? agentPromptNodes(key.scope, rotated, status).concat([status]) : [];
    var modal = infoDialog(email ? "Password for " + email : "New token for \"" + key.name + "\"", [
      alertBox("warning", "Shown once", email ? "Save this password now. You cannot view it again." : "The previous token no longer works and its sessions have ended. Copy this one now; only its hash is stored."),
      el("div", { class: "token-box" }, shown, el("div", { class: "row" }, copyBtn, dismissBtn)),
    ].concat(prompt));
    shown.focus();
    shown.select();
    return modal;
  }

  async function renderKeys() {
    markNav("keys");
    var page = el("div", { class: "keys-page" });
    page.appendChild(pageHeader("API keys", null));
    var wrap = el("div", { class: "stack" });
    var alertSlot = el("div", null);
    wrap.appendChild(alertSlot);
    page.appendChild(wrap);
    replaceMain(page);
    wrap.appendChild(el("p", { class: "muted" }, "Loading keys…"));

    var keysBody;
    var appsBody = null;
    try {
      [keysBody, appsBody] = await Promise.all([
        transport.request("/api/v1/keys"),
        transport.request("/api/v1/apps").catch(function () { return null; }),
      ]);
    } catch (err) {
      if (!isSignedOut()) wrap.replaceChildren(errorAlert(err));
      return;
    }
    if (isSignedOut()) return;
    if (!page.isConnected) return;
    wrap.replaceChildren(alertSlot);
    var keys = (keysBody && keysBody.keys) || [];
    var appOptions = ((appsBody && appsBody.apps) || []).map(function (a) {
      return { value: a.id, label: a.id };
    });

    // D63: a dead key (revoked or past its expiry) can no longer authenticate, so it is
    // noise in the working table. It moves to a collapsed table at the bottom, which is
    // also where a stub can be permanently deleted.
    var liveKeys = keys.filter(function (k) { return !isDeadKey(k); });
    var deadKeys = keys.filter(isDeadKey);
    var liveHostKeys = liveKeys.filter(isHostKey);
    var liveAppKeys = liveKeys.filter(function (k) { return !isHostKey(k); });
    // D65: rotation is host authority; an app-set or single-app key never sees the
    // control, so the page offers nothing the API would answer 403 to.
    var canRotate = !!(state.caller && state.caller.scope && state.caller.scope.type === "host");
    // D64: whether the caller holds the Create apps duty, which decides the hint
    // the empty App keys card shows.
    var canCreateApps = !!(state.caller && state.caller.scope && state.caller.scope.app_management && state.caller.scope.app_management.create_apps);
    var listCard = el("div", { class: "card" });
    var newHostKey = el("button", { type: "button", class: "button primary" }, "+ New key");
    newHostKey.addEventListener("click", function () { openKeyDialog(appOptions, null, "host"); });
    listCard.appendChild(el("div", { class: "row card-head" }, el("h2", null, "Host Admin Keys"), el("div", { class: "card-head-actions" }, newHostKey)));
    listCard.appendChild(el("p", { class: "muted small" }, "Full access to every app and this dashboard."));
    if (liveHostKeys.length === 0) {
      listCard.appendChild(el("p", { class: "muted empty-note" }, "No host keys yet."));
    } else {
      var tableWrap = el("div", { class: "table-wrap" });
      tableWrap.appendChild(buildKeysTable(liveHostKeys, false, canRotate, appOptions));
      listCard.appendChild(tableWrap);
    }
    // App keys are drawn first, below, and this Host Admin Keys card second, so the
    // scoped credential an agent usually needs is the first thing on the page. The
    // card is built here but appended after the app card.

    // Only shown when the key list can contain them — except for a host caller,
    // who always gets the card (and its New key button) so a first app key can be
    // made from the empty table. An app-set key that can create apps likewise
    // gets an affordance to make its first app here.
    if (liveAppKeys.length || (keys.length && !liveHostKeys.length) || canCreateApps || canRotate) {
      var appCard = el("div", { class: "card" });
      var newAppKey = el("button", { type: "button", class: "button primary" }, "+ New key");
      newAppKey.addEventListener("click", function () { openKeyDialog(appOptions, null, "apps"); });
      appCard.appendChild(el("div", { class: "row card-head" }, el("h2", null, "App keys"), el("div", { class: "card-head-actions" }, newAppKey)));
      appCard.appendChild(el("p", { class: "muted small" }, "Scoped keys for agents and scripts; each reaches only the apps it lists."));
      if (liveAppKeys.length === 0) {
        appCard.appendChild(el("p", { class: "muted empty-note" }, canCreateApps
          ? "A key with Create apps can make its first app with the API; see the agent guide at /SKILL.md."
          : "No app keys yet."));
      } else {
        var appTableWrap = el("div", { class: "table-wrap" });
        appTableWrap.appendChild(buildKeysTable(liveAppKeys, false, canRotate, appOptions));
        appCard.appendChild(appTableWrap);
      }
      wrap.appendChild(appCard);
    }
    wrap.appendChild(listCard);

    if (deadKeys.length) {
      var deadCard = el("details", { class: "card", id: "revoked-keys" });
      deadCard.appendChild(el("summary", null, el("span", { class: "summary-text" },
        el("strong", null, "Revoked and expired keys (" + deadKeys.length + ")"),
        el("span", null, "These keys cannot authenticate."))));
      var deadBody = el("div", null,
        el("p", { class: "muted small" }, "Deleting a row removes it from this list; it stays invalid either way."));
      var deadWrap = el("div", { class: "table-wrap" });
      deadWrap.appendChild(buildKeysTable(deadKeys, true, canRotate, appOptions));
      deadBody.appendChild(deadWrap);
      deadCard.appendChild(deadBody);
      wrap.appendChild(deadCard);
    }
  }

  function openKeyDialog(appOptions, editing, presetType) {
    closeModal();
    // D67: `editing` is a key from the list; the same wizard then saves its settings in
    // place instead of issuing a new credential. The token is never part of an edit.
    var dialog = el("dialog", { class: "modal", "aria-label": editing ? "Edit key" : "New key" });
    var alertSlot = el("div", null);
    var nameInput = textInput({ placeholder: "e.g. notes agent", maxlength: 64, required: true });
    var initialScope = editing ? (editing.scope || {}) : { type: "apps" };
    // A key made before D60 (or by the API directly) may still be a single-app key; the
    // dashboard cannot express that shape, so it edits the same app as a one-app set.
    var legacyApp = (initialScope.apps || []).length ? null : initialScope.app || null;
    var initialApps = editing ? (initialScope.apps || []) : [];
    // No type selector: creating takes its type from the table button clicked
    // (presetType); editing keeps the opened key's type.
    var keyType = editing ? (initialScope.type === "host" ? "host" : "apps") : (presetType === "host" ? "host" : "apps");
    var isAppKey = keyType === "apps";
    // Creating a host key is titled for what it is (and warned about below); creating
    // an app key and editing any key keep their existing titles.
    dialog.setAttribute("aria-label", editing ? "Edit key" : keyType === "host" ? "New Host Admin Key" : "New key");
    // The wizard's heading also moves to "New app" while the pane is open, so the dialog
    // always names what it is showing.
    function wizardTitle() {
      return editing ? "Edit key settings" : keyType === "host" ? "New Host Admin Key" : "New key";
    }
    // D60: the explicit set. Each app is a row with the three app permissions beside it and
    // no separate include checkbox: an app is in the set exactly when at least one of its
    // switches is on, since inclusion and permission are then one decision. Nothing is
    // selected by default and no app is implied later, so the operator names exactly what
    // the credential reaches, and a row with nothing ticked stays out of the set entirely.
    function makeAppRow(opt) {
      var permissions = {};
      var cells = KEY_PERMISSION_COLUMNS.map(function (col) {
        var box = el("input", { type: "checkbox" });
        box.setAttribute("aria-label", col.name + " on " + opt.value + (col.help ? " (" + col.help + ")" : ""));
        box.checked = false;
        permissions[col.key] = box;
        return el("label", { class: "perm-cell" }, box, el("span", { class: "perm-text" }, col.name));
      });
      function setPermissions(perms) {
        perms = perms || {};
        Object.keys(permissions).forEach(function (key) { permissions[key].checked = !!perms[key]; });
      }
      function included() {
        return Object.keys(permissions).some(function (key) { return permissions[key].checked; });
      }
      var row = el("div", { class: "perm-row" },
        el("span", { class: "perm-app mono" }, opt.value),
        cells);
      return { app: opt.value, permissions: permissions, row: row, setPermissions: setPermissions, included: included };
    }
    var appScopeRows = appOptions.map(function (opt) { return makeAppRow(opt); });
    var permHead = el("div", { class: "perm-row perm-head", "aria-hidden": "true" },
      el("span", null, "App"),
      KEY_PERMISSION_COLUMNS.map(function (col) {
        return el("span", { class: "perm-col", title: col.help || "", "aria-label": col.help || null },
          el("span", { class: "perm-name" }, col.head),
          el("span", { class: "perm-sub" }, col.sub));
      }));
    var appRowsStack = el("div", { class: "perm-grid" }, [permHead].concat(appScopeRows.map(function (r) { return r.row; })));
    // D64: the optional duties. Both default off; the maximum box reads
    // "Unlimited" (its grey placeholder) and caps the key only when a number is entered.
    var createAppsBox = el("input", { type: "checkbox" });
    var deleteAppsBox = el("input", { type: "checkbox" });
    var maxInput = textInput({ placeholder: "Unlimited", maxlength: 7 });
    maxInput.setAttribute("inputmode", "numeric");
    maxInput.setAttribute("aria-label", "Maximum number of apps");
    maxInput.title = "Counts selected and newly created apps. Deleting an app frees its slot.";
    var limitWrap = el("label", { class: "key-limit" }, "Max apps in total", maxInput);
    limitWrap.hidden = true;
    var dutiesWrap = el("div", { class: "key-section" },
      el("strong", null, "What can this key do?"),
      el("div", { class: "key-line" },
        el("label", { class: "checkbox-line" }, createAppsBox, document.createTextNode(" Create apps")),
        limitWrap),
      el("label", { class: "checkbox-line" }, deleteAppsBox, document.createTextNode(" Delete apps")));
    // D64: pick existing apps, or create one that replaces the wizard window (the
    // dialog scrolls, and the grid needs the room). An app made there is a real host app
    // (the same call the Apps page makes) and stays even if the wizard is cancelled.
    var newAppBtn = el("button", { type: "button", class: "button small", title: "Makes a new, empty app on this host now and adds it to this key. It stays if you cancel." }, "Make new app");
    var inlineCreated = false;
    var savedSettings = false;
    var appsWrap = el("div", { class: "key-section" },
      el("div", { class: "key-line" }, el("strong", null, "Which existing apps can it reach?"), newAppBtn),
      appRowsStack);
    var expirySelect = choiceInput([
      { value: "never", label: "Never" },
      { value: "at", label: "On a date" },
    ], "never", function () {
      expiryWrap.hidden = expirySelect.value !== "at";
    });
    var expiryInput = textInput({ type: "datetime-local" });
    expiryInput.setAttribute("aria-label", "Expiry date/time");
    expiryInput.title = "Choose a future date within 10 years.";
    var expiryWrap = el("div", { class: "key-date-input" }, expiryInput);
    expiryWrap.hidden = true;
    if (editing) {
      nameInput.value = editing.name || "";
      var mgmt = initialScope.app_management || {};
      createAppsBox.checked = !!mgmt.create_apps;
      deleteAppsBox.checked = !!mgmt.delete_apps;
      // Unlimited is the blank box (grey placeholder); a stored cap is pre-filled.
      if (mgmt.max_apps) maxInput.value = String(mgmt.max_apps);
      if (editing.expires_at) {
        expirySelect.value = "at";
        expiryInput.value = api.toLocalInput(editing.expires_at);
        expiryWrap.hidden = false;
      }
      initialApps.forEach(function (entry) {
        var row = appScopeRows.filter(function (r) { return r.app === entry.app; })[0];
        if (!row) {
          appOptions.push({ value: entry.app, label: entry.app });
          row = makeAppRow({ value: entry.app, label: entry.app });
          appScopeRows.push(row);
          appRowsStack.appendChild(row.row);
        }
        row.setPermissions(entry.permissions);
      });
    }
    var appsEmpty = el("p", { class: "muted small" }, "There are no apps yet. Use Make new app, or tick Create apps above to let this key create its own.");
    appsEmpty.hidden = !!appScopeRows.length;
    appsWrap.insertBefore(appsEmpty, appRowsStack.nextSibling);
    // D64: New app swaps the whole dialog for a one-field pane and comes back here with the
    // app in the grid. The wizard's own state is only hidden, never rebuilt, so every choice
    // already made survives the round trip.
    var title = el("h2", null, wizardTitle());
    var inlineInput = textInput({ placeholder: "new-app-id", maxlength: 32 });
    inlineInput.setAttribute("aria-label", "New app ID");
    // A plain button, not a submit: setBusy disables it mid-request, and a disabled submit
    // button never fires the form's submit event at all.
    var inlineBtn = el("button", { type: "button", class: "button primary" }, "Create app");
    var paneBack = el("button", { type: "button", class: "button" }, "Back to apps");
    var paneAlert = el("div", null);
    var pane = el("form", null,
      el("p", { class: "muted small" }, "Creates a real, empty app on this host immediately. It stays even if you cancel this wizard."),
      field("App name", inlineInput),
      paneAlert,
      el("div", { class: "modal-actions" }, paneBack, inlineBtn));
    pane.hidden = true;
    newAppBtn.addEventListener("click", function () { showPane(true); });
    paneBack.addEventListener("click", function () { showPane(false); });
    inlineBtn.addEventListener("click", function () { pane.requestSubmit ? pane.requestSubmit() : createApp(); });
    function showPane(open) {
      paneAlert.replaceChildren();
      if (open) inlineInput.value = "";
      pane.hidden = !open;
      form.hidden = open;
      title.textContent = open ? "New app" : wizardTitle();
      // The wizard's own visibility fields is recomputed, so returning from the
      // pane never leaves a half-hidden form.
      updateFields();
      dialog.scrollTop = 0;
      (open ? inlineInput : newAppBtn).focus();
    }
    // Escape in the pane returns to the wizard rather than closing it; a create in flight
    // keeps the pane (and the wizard) open.
    pane.addEventListener("keydown", function (event) {
      if (event.key !== "Escape" || inlineBtn.disabled) return;
      event.preventDefault();
      event.stopPropagation();
      showPane(false);
    }, true);
    pane.addEventListener("submit", function (event) {
      event.preventDefault();
      createApp();
    });
    async function createApp() {
      if (inlineBtn.disabled) return;
      var id = inlineInput.value.trim();
      paneAlert.replaceChildren();
      if (!id) {
        paneAlert.appendChild(alertBox("error", null, "Give the new app an ID."));
        return;
      }
      setBusy(inlineBtn, true, "Creating…");
      paneBack.disabled = true;
      try {
        var app = await transport.request("/api/v1/apps", { method: "POST", body: { id: id, mode: "on-demand" } });
        if (!dialog.isConnected) return;
        inlineCreated = true;
        appOptions.push({ value: app.id, label: app.id });
        // A new app starts with upload and deploy, so the key can drive the app it just made;
        // the operator can untick anything before Create.
        var row = makeAppRow({ value: app.id, label: app.id });
        row.setPermissions({ upload_releases: true, deploy: true });
        appScopeRows.push(row);
        appRowsStack.appendChild(row.row);
        appsEmpty.hidden = true;
        showPane(false);
        row.row.scrollIntoView({ block: "nearest" });
      } catch (err) {
        paneAlert.appendChild(errorAlert(err));
      } finally {
        setBusy(inlineBtn, false);
        paneBack.disabled = false;
      }
    }
    function buildScope() {
      if (!isAppKey) return { ok: true, scope: { type: "host" } };
      var duties = {
        createApps: createAppsBox.checked,
        max: maxInput.value,
        deleteApps: deleteAppsBox.checked,
      };
      var chosen = appScopeRows.filter(function (r) { return r.included(); }).map(function (r) {
        var permissions = {};
        KEY_PERMISSION_COLUMNS.forEach(function (col) {
          permissions[col.key] = r.permissions[col.key].checked;
        });
        return { app: r.app, permissions: permissions };
      });
      return api.appSetScope(duties, chosen);
    }
    function updateFields() {
      dutiesWrap.hidden = !isAppKey;
      appsWrap.hidden = !isAppKey;
      // The cap belongs to Create apps; an edit that already holds it shows it at once.
      limitWrap.hidden = !isAppKey || !createAppsBox.checked;
      expiryWrap.hidden = expirySelect.value !== "at";
      createBtn.textContent = editing ? "Save changes" : "Create key";
    }
    var createBtn = el("button", { type: "submit", class: "button primary" }, "Create key");
    var cancel = el("button", { type: "button", class: "button" }, "Cancel");
    var nameField = field("Key name", nameInput);
    var expiryField = choiceField("Expires", expirySelect);
    // Only a newly created host key gets the red warning: it can change every app on
    // the host, where an app key is what an agent or deployment needs. Editing an
    // existing host key is not creating that reach, so it shows no warning.
    var hostWarning = (!editing && keyType === "host")
      ? alertBox("error", "Warning", "Host Admin Keys can make major changes affecting all applications. Generate an App Key instead for agents, or for uploading and managing applications.")
      : null;
    expiryField.appendChild(expiryWrap);
    var fields = el("div", { class: "key-fields" },
      hostWarning, nameField, expiryField, dutiesWrap, appsWrap);
    var form = el("form", null, fields, alertSlot, el("div", { class: "modal-actions" }, cancel, createBtn));
    updateFields();
    createAppsBox.addEventListener("change", updateFields);
    cancel.addEventListener("click", function () { dialog.close(); });
    dialog.addEventListener("cancel", function (event) {
      // While the New app pane is up, Escape returns to the wizard instead of closing it
      // (the pane's own handler already stopped the event; this is the belt and braces).
      if (!pane.hidden) {
        event.preventDefault();
        if (!inlineBtn.disabled) showPane(false);
        return;
      }
      if (createBtn.disabled || !form.isConnected) event.preventDefault();
    });
    dialog.addEventListener("close", function () {
      dialog.remove();
      // An app made in the wizard is real; show it even when no key was issued. A saved
      // edit must refresh the table too, so the row shows the settings that were stored.
      if ((inlineCreated || (editing && savedSettings)) &&
          state.authenticated && api.parseRoute(location.hash).view === "keys") renderKeys();
    });
    dialog.append(title, form, pane);
    modalRoot.appendChild(dialog);
    dialog.showModal();
    form.addEventListener("submit", async function (event) {
      event.preventDefault();
      if (createBtn.disabled) return;
      alertSlot.replaceChildren();
      var scope = { type: "host" };
      if (isAppKey) {
        // D64: one dialog; nothing is issued until Create.
        var built = buildScope();
        if (!built.ok) {
          alertSlot.appendChild(alertBox("error", null, built.error));
          return;
        }
        scope = built.scope;
      }
      // An expiry is only ever sent when one was chosen; on an edit, "never" clears it.
      var expiry = null;
      if (expirySelect.value === "at") {
        if (!expiryInput.value) {
          alertSlot.appendChild(alertBox("error", null, "Pick an expiry date/time, or choose “never”."));
          return;
        }
        expiry = api.fromLocalInput(expiryInput.value).toISOString();
      }
      var name = nameInput.value.trim();
      if (!name) {
        alertSlot.appendChild(alertBox("error", null, "Give the key a name."));
        return;
      }
      setBusy(createBtn, true, editing ? "Saving…" : "Creating…");
      fields.inert = true;
      cancel.disabled = true;
      try {
        if (editing) {
          // D67: the whole new scope replaces the old one; the token is untouched, so
          // whoever already holds this key simply gets the new permissions.
          var saved = await transport.request("/api/v1/keys/" + encodeURIComponent(editing.id), {
            method: "PATCH",
            body: { name: name, scope: scope, expires_at: expiry },
          });
          if (!dialog.isConnected) return;
          savedSettings = true;
          dialog.close();
          toast("success", "Key settings saved. Its token is unchanged.");
          return;
        }
        var payload = { name: name, scope: scope, expires_at: expiry };
        var created = await transport.request("/api/v1/keys", { method: "POST", body: payload });
        if (!dialog.isConnected) return;
        showTokenOnce(created, scope);
        renderKeys();
      } catch (err) {
        alertSlot.appendChild(errorAlert(err));
      } finally {
        setBusy(createBtn, false);
        fields.inert = false;
        cancel.disabled = false;
        updateFields();
      }
    });

    function showTokenOnce(issued, keyScope) {
      var currentToken = issued.token;
      var status = el("span", { class: "small muted", role: "status" });
      // One copy control: a failed copy leaves the source selected to copy by hand.
      function copyButton(name, source, textOf, done, primary) {
        var button = el("button", { type: "button", class: "button small" + (primary ? " primary" : ""), "aria-label": name }, "Copy");
        button.addEventListener("click", async function () {
          status.textContent = await copyToClipboard(textOf(), source)
            ? done
            : "Copy failed. Copy the selected text manually.";
        });
        return button;
      }
      function copyLine(label, value, name, done, primary) {
        var input = textInput({ value: value });
        input.readOnly = true;
        input.className = "mono";
        input.setAttribute("aria-label", label);
        return el("div", { class: "copy-line" }, el("span", { class: "copy-label" }, label), input,
          copyButton(name, input, function () { return input.value; }, done, primary));
      }
      var urlLine = copyLine("API URL", window.location.origin, "Copy URL", "API URL copied.");
      var keyLine = copyLine("API key", currentToken, "Copy key", "Key copied.", true);
      var tokenInput = keyLine.querySelector("input");
      var content = [
        el("h2", null, "Your new key"),
        el("p", { class: "small" }, "Save this key now. It’s shown once."),
        el("div", { class: "key-pane" }, urlLine, keyLine),
      ];
      // An edit has no token and nothing to hand over.
      if (!editing && isAppKey) content = content.concat(agentPromptNodes(keyScope, issued, status));
      var dismissBtn = el("button", { type: "button", class: "button small" }, "Dismiss — I saved it");
      dismissBtn.addEventListener("click", function () {
        currentToken = null;
        tokenInput.value = "";
        dialog.close();
      });
      content.push(el("div", { class: "modal-actions" }, status, dismissBtn));
      dialog.replaceChildren.apply(dialog, content);
      tokenInput.focus();
      tokenInput.select();
    }
  }

  /* ---------- Drag and drop ----------

     On the Releases tab (and nowhere else) a file dragged anywhere over the window
     shows a full-window drop veil; dropping uploads it. The veil never takes pointer
     events, so it cannot break dragleave counting or a drop on the page beneath. */
  var dropVeil = null;
  var dragDepth = 0;

  function hasFiles(event) {
    var dt = event.dataTransfer;
    if (!dt) return false;
    var types = Array.from(dt.types || []);
    return types.indexOf("Files") >= 0 || (dt.files && dt.files.length > 0);
  }

  function showDropVeil(on) {
    if (on && !dropVeil) {
      var title = el("strong", null, "Drop to upload a release");
      var hint = el("span", null, "Archive, project folder or files — the upload form opens with what you dropped.");
      dropVeil = el("div", { class: "drop-veil", "aria-hidden": "true" }, el("div", { class: "drop-veil-box" }, title, hint));
      document.body.appendChild(dropVeil);
    } else if (!on && dropVeil) {
      dropVeil.remove();
      dropVeil = null;
    }
    document.body.classList.toggle("dragging-files", !!on);
  }

  function dropAllowed() {
    return state.authenticated && !!state.dropUpload;
  }

  window.addEventListener("dragenter", function (event) {
    if (!dropAllowed() || !hasFiles(event)) return;
    event.preventDefault();
    dragDepth++;
    showDropVeil(true);
  });
  window.addEventListener("dragover", function (event) {
    if (!dropAllowed() || !hasFiles(event)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
  });
  window.addEventListener("dragleave", function (event) {
    if (!dropVeil) return;
    // Leaving the window is the only reset; moves between children do not count.
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0 || event.relatedTarget === null) { dragDepth = 0; showDropVeil(false); }  });
  window.addEventListener("drop", function (event) {
    if (!dropVeil && !dropAllowed()) return;
    dragDepth = 0;
    showDropVeil(false);
    if (!dropAllowed() || !hasFiles(event)) return;
    event.preventDefault();
    state.dropUpload(event.dataTransfer);
  });

  /* ---------- Router & boot ---------- */

  function renderRoute() {
    closeModal();
    state.dropUpload = null;
    dragDepth = 0;
    showDropVeil(false);
    if (!state.authenticated) {
      renderLogin(state.booting ? null : undefined);
      return;
    }
    var route = api.parseRoute(location.hash);
    if (route.view === "host") renderHost();
    else if (route.view === "keys") renderKeys();
    else if (route.view === "backups") renderBackups();
    else if (route.view === "logs") renderHostLogs();
    else if (route.view === "app" && route.id) renderApp(route.id, route.tab || "overview", route.query && route.query.view);
    else renderApps();
  }

  window.addEventListener("hashchange", renderRoute);

  async function boot() {
    updateShell();
    // Brand the login page from the anonymous discovery document (no secrets in it).
    try {
      // Always anonymous: a stale session cookie must not turn branding into a 401.
      var res = await fetch(api.INFO_PATH, { credentials: "omit", headers: { Accept: "application/json" } });
      if (res.ok) {
        var info = await res.json();
        rememberRuntimes(info);
        if (info && info.product) {
          state.productName = info.product;
          updateShell();
        }
      }
    } catch (e) {
      /* leave the neutral title */
    }
    if (transport.mode === "session" && typeof transport.restore === "function") {
      try {
        var restored = await transport.restore();
        if (restored) {
          enterAuthenticated(restored);
          state.booting = false;
          renderRoute();
          return;
        }
      } catch (e) {
        /* fall through to login */
      }
    }
    state.booting = false;
    renderLogin();
  }

  boot();
})();



