// Test-only job and routes for the Phase 4 e2e group (egress, scheduled jobs, memory).
// All data is synthetic; every destination is a local mock or unreachable (no network).

// A PocketBase job whose schedule and duration come from ordinary app variables.
cronAdd("tick", $os.getenv("JOB_SCHEDULE") || "0 0 1 1 *", () => {
    console.log("JOB start " + new Date().toISOString());
    sleep(parseInt($os.getenv("JOB_MS") || "0"));
    console.log("JOB end " + new Date().toISOString());
});

// Outbound HTTP through PocketBase's own client (DNS, redirects, connect).
routerAdd("GET", "/api/test/fetch", (e) => {
    const url = e.request.url.query().get("url");
    try {
        const r = $http.send({ url: url, method: "GET", timeout: 4 });
        return e.json(200, { status: r.statusCode, body: r.raw });
    } catch (err) {
        return e.json(200, { error: String(err) });
    }
});

// The CA bundle is readable only with egress on.
routerAdd("GET", "/api/test/ca", (e) => {
    try {
        return e.json(200, { bytes: $os.readFile("/etc/ssl/certs/ca-certificates.crt").length });
    } catch (err) {
        return e.json(200, { error: String(err) });
    }
});

// A job registered at runtime, not at startup.
routerAdd("GET", "/api/test/dyn", (e) => {
    cronAdd("late", "0 0 1 1 *", () => {});
    return e.json(200, { ok: true });
});

// Hold roughly `mb` MiB for `hold` ms.
routerAdd("GET", "/api/test/alloc", (e) => {
    const mb = parseInt(e.request.url.query().get("mb"));
    const hold = parseInt(e.request.url.query().get("hold") || "0");
    const keep = [];
    for (let i = 0; i < mb; i++) {
        keep.push("y".repeat(1024 * 1024) + i);
    }
    sleep(hold);
    return e.json(200, { held: keep.length });
});

// Block one OS thread until something writes to the FIFO `gate` in pb_data.
routerAdd("GET", "/api/test/block", (e) => {
    return e.json(200, { read: $os.readFile($app.dataDir() + "/gate").length });
});
