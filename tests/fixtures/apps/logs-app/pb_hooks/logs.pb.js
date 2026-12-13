// Test-only routes for the Phase 3 log, resource and drain tests. All data is synthetic.
routerAdd("GET", "/api/test/log", (e) => {
    console.log(e.request.url.query().get("m"));
    return e.json(200, { ok: true });
});
routerAdd("GET", "/api/test/flood", (e) => {
    const n = parseInt(e.request.url.query().get("n"));
    const pad = "x".repeat(480);
    for (let i = 0; i < n; i++) {
        console.log("flood " + i + " " + pad);
    }
    return e.json(200, { printed: n });
});
routerAdd("GET", "/api/test/secret", (e) => {
    console.log("using secret " + $os.getenv("TOP_SECRET") + " and /_/#/pbinstall/abc.def-ghi");
    return e.json(200, { ok: true });
});
routerAdd("GET", "/api/test/pb-log", (e) => {
    // D74: PocketBase's own log (its `_logs` table), which never reaches the worker's stdout.
    $app.logger().info("pb native log " + e.request.url.query().get("m"));
    return e.json(200, { ok: true });
});
routerAdd("GET", "/api/test/secret-case", (e) => {
    // D31: redaction ignores ASCII case, so an echo in capitals is masked too.
    console.log("shouting " + $os.getenv("TOP_SECRET").toUpperCase());
    return e.json(200, { ok: true });
});
routerAdd("GET", "/api/test/bigfile", (e) => {
    // 70 MiB: above the old 64 MiB RLIMIT_FSIZE, which killed the worker (D33).
    const path = $os.getenv("TMPDIR") + "/big.bin";
    $os.writeFile(path, toBytes("x".repeat(70 * 1024 * 1024)), 0o600);
    return e.json(200, { path: path });
});
routerAdd("GET", "/api/test/sleep", (e) => {
    const until = Date.now() + parseInt(e.request.url.query().get("ms"));
    while (Date.now() < until) {}
    return e.json(200, { slept: true });
});
