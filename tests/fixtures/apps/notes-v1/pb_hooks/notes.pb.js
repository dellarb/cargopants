// Reports the release version and what the worker environment holds. The secret is
// only ever returned as a SHA-256, so tests can check it without echoing it.
routerAdd("GET", "/api/notes/info", (e) => {
    const env = (n) => $os.getenv(n);
    return e.json(200, {
        version: "1.0.0",
        greeting: env("NOTES_GREETING"),
        secret_sha256: $security.sha256(env("NOTES_SECRET")),
        leaked: ["PLATFORM_MODE", "PLATFORM_HOSTNAME", "PATH", "LD_PRELOAD"]
            .concat(JSON.parse(env("NOTES_PROBE") || "[]"))
            .filter((n) => env(n) !== ""),
        home_is_tmp: env("HOME") === env("TMPDIR"),
    });
});
