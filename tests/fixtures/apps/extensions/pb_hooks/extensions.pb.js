// Test-only routes for the extension e2e group (D95). Every document is synthetic. They call the
// private extension channel exactly as app code would: the URL comes from the worker's own
// environment, the document and options travel as a multipart form, and the caller's identity
// is never sent (the gateway knows it from the connection).

// (PocketBase runs every handler in its own scope: helpers live inside the handler.)

// POST /api/test/extensions/{extension}/{op}: multipart `document` (file) and `options` (JSON text).
// The extension's answer is passed through: status, content type, Extension-Meta and body.
routerAdd("POST", "/api/test/extensions/{extension}/{op}", (e) => {
  try {
    // PocketBase exposes response headers as lower-case names with `_` for `-`.
    const firstHeader = (res, name) => {
        for (const k of Object.keys(res.headers)) {
            if (k.toLowerCase().replace(/-/g, "_") === name) {
                const v = res.headers[k];
                return Array.isArray(v) ? v[0] : v;
            }
        }
        return undefined;
    };
    // A missing upload throws in PocketBase. Forward the incomplete form so the
    // channel itself decides whether the document is required.
    let files = [];
    try { files = e.findUploadedFiles("document"); } catch (err) {
        if (!String(err).includes("no such file")) throw err;
    }
    const form = new FormData();
    if (files.length) {
        // The uploaded file object goes straight into the form: bytes are never touched in JS.
        form.append("document", files[0]);
    }
    const options = e.request.formValue("options");
    const other = e.request.formValue("other");
    if (other) form.append("other", other);
    if (options) {
        form.append("options", options);
    }
    const timeout = parseInt(e.request.url.query().get("timeout") || "120");
    const url = $os.getenv("PLATFORM_EXTENSION_URL") + "/v1/extensions/" + e.request.pathValue("extension") + "/" + e.request.pathValue("op");
    let res;
    try {
        res = $http.send({ url: url, method: "POST", body: form, timeout: timeout });
    } catch (err) {
        return e.json(599, { client_error: String(err) });
    }
    const meta = firstHeader(res, "extension_meta");
    if (meta) {
        e.response.header().set("Extension-Meta", meta);
    }
    const disposition = firstHeader(res, "content_disposition");
    if (disposition) {
        e.response.header().set("Content-Disposition", disposition);
    }
    return e.blob(res.statusCode, firstHeader(res, "content_type") || "application/octet-stream", res.body);
  } catch (err) {
    return e.json(598, { js_error: String(err) });
  }
}, $apis.bodyLimit(200 * 1024 * 1024));

// GET /api/test/extensions: the catalogue as this app sees it.
routerAdd("GET", "/api/test/extensions", (e) => {
    const res = $http.send({ url: $os.getenv("PLATFORM_EXTENSION_URL") + "/v1/extensions", method: "GET", timeout: 10 });
    return e.json(res.statusCode, res.json);
});

// GET /api/test/channel?url=...: any other destination must stay refused.
routerAdd("GET", "/api/test/channel", (e) => {
    try {
        const res = $http.send({ url: e.request.url.query().get("url"), method: "GET", timeout: 4 });
        return e.json(200, { status: res.statusCode });
    } catch (err) {
        return e.json(200, { error: String(err) });
    }
});

// GET /api/test/env: what the worker sees of the channel.
routerAdd("GET", "/api/test/env", (e) => {
    return e.json(200, { url: $os.getenv("PLATFORM_EXTENSION_URL") });
});

// A normal PocketBase route, to show the app is otherwise untouched.
routerAdd("GET", "/api/test/ping", (e) => e.json(200, { pong: true }));

// ------------------------------------------------------------------ workspace (D99)
// The app manages its own workspace files exactly as real app code would: through the directory
// the launcher publishes, with ordinary file calls. Invocations then name files by relative path.
// (Each handler keeps its helpers inside, as PocketBase runs every handler in its own scope.)

// GET /api/test/workspace/env: where the workspace is.
routerAdd("GET", "/api/test/workspace/env", (e) => {
    return e.json(200, { dir: $os.getenv("PLATFORM_APP_WORKSPACE_DIR"), data: $os.getenv("PLATFORM_APP_DATA_DIR") });
});

// PUT /api/test/workspace/file?path=rel: write the request body (hex text, so binary survives) to a workspace file.
routerAdd("PUT", "/api/test/workspace/file", (e) => {
    try {
        const full = $os.getenv("PLATFORM_APP_WORKSPACE_DIR") + "/" + e.request.url.query().get("path");
        const slash = full.lastIndexOf("/");
        $os.mkdirAll(full.substring(0, slash), 0o700);
        const hex = readerToString(e.request.body, 16 * 1024 * 1024).trim();
        const bytes = new Uint8Array(hex.length / 2);
        for (let i = 0; i < bytes.length; i++) bytes[i] = parseInt(hex.substr(i * 2, 2), 16);
        $os.writeFile(full, bytes, 0o600);
        return e.json(200, { ok: true });
    } catch (err) {
        return e.json(598, { js_error: String(err) });
    }
}, $apis.bodyLimit(200 * 1024 * 1024));

// GET /api/test/workspace/file?path=rel: read a workspace file.
routerAdd("GET", "/api/test/workspace/file", (e) => {
    try {
        const bytes = $os.readFile($os.getenv("PLATFORM_APP_WORKSPACE_DIR") + "/" + e.request.url.query().get("path"));
        return e.blob(200, "application/octet-stream", bytes);
    } catch (err) {
        return e.json(404, { js_error: String(err) });
    }
});

// DELETE /api/test/workspace/file?path=rel: remove a file or a whole directory.
routerAdd("DELETE", "/api/test/workspace/file", (e) => {
    try {
        $os.removeAll($os.getenv("PLATFORM_APP_WORKSPACE_DIR") + "/" + e.request.url.query().get("path"));
        return e.json(200, { ok: true });
    } catch (err) {
        return e.json(598, { js_error: String(err) });
    }
});

// GET /api/test/workspace/list: every file below the workspace, relative, sorted.
routerAdd("GET", "/api/test/workspace/list", (e) => {
    try {
        const out = [];
        const walk = (dir, rel) => {
            const entries = $os.readDir(dir);
            for (let i = 0; i < entries.length; i++) {
                const name = entries[i].name();
                const path = rel ? rel + "/" + name : name;
                if (entries[i].isDir()) { walk(dir + "/" + name, path); } else { out.push(path); }
            }
        };
        walk($os.getenv("PLATFORM_APP_WORKSPACE_DIR"), "");
        out.sort();
        return e.json(200, { files: out });
    } catch (err) {
        return e.json(598, { js_error: String(err) });
    }
});

// POST /api/test/workspace/invoke/{extension}/{op}: a workspace request (JSON body), answered as is.
routerAdd("POST", "/api/test/workspace/invoke/{extension}/{op}", (e) => {
    try {
        const url = $os.getenv("PLATFORM_EXTENSION_URL") + "/v1/extensions/" + e.request.pathValue("extension") + "/" + e.request.pathValue("op");
        const res = $http.send({ url: url, method: "POST", body: toString(e.request.body), headers: { "content-type": "application/json" }, timeout: 120 });
        return e.json(res.statusCode, res.json);
    } catch (err) {
        return e.json(599, { client_error: String(err) });
    }
}, $apis.bodyLimit(1024 * 1024));
