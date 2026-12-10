// Registers a route that clashes with PocketBase's own health route; serving fails only
// after migrations have been committed.
routerAdd("GET", "/api/health", (e) => e.json(200, {}));
