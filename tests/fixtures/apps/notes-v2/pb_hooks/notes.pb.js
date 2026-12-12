// A variable can make this release refuse to load, to exercise failed restarts and reverts.
if ($os.getenv("NOTES_FAIL") === "1") { throw new Error("NOTES_FAIL is set"); }
// Reports the release version and what the worker environment holds. The secret is
// only ever returned as a SHA-256, so tests can check it without echoing it.
routerAdd("GET", "/api/notes/info", (e) => {
    const env = (n) => $os.getenv(n);
    return e.json(200, {
        version: "2.0.0",
        greeting: env("NOTES_GREETING"),
        secret_sha256: $security.sha256(env("NOTES_SECRET")),
        leaked: ["PLATFORM_MODE", "PLATFORM_HOSTNAME", "PATH", "LD_PRELOAD"]
            .concat(JSON.parse(env("NOTES_PROBE") || "[]"))
            .filter((n) => env(n) !== ""),
        home_is_tmp: env("HOME") === env("TMPDIR"),
        dirs: {public: env("PLATFORM_APP_PUBLIC_DIR"), release: env("PLATFORM_APP_RELEASE_DIR"),
               data: env("PLATFORM_APP_DATA_DIR"), hooks: env("PLATFORM_APP_HOOKS_DIR"), self: __hooks},
    });
});
