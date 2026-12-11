// Example hook: reads an ordinary (non-secret) variable from the worker
// environment. See contract/SKILL.md section 5 for variables and secrets.
routerAdd("GET", "/api/hello", (e) => {
    return e.json(200, {
        ok: true,
        greeting: $os.getenv("EXAMPLE_GREETING") || "(unset)",
    })
})
