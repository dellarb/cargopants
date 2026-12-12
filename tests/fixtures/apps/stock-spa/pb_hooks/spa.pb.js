/// <reference path="../pb_data/types.d.ts" />
// Stock PocketBase only: no platform variable. The staff app at /admin/ uses path routing, so
// its deep links get the staff shell; real files are matched by the static handler. The public
// dir is found the stock way, next to the hooks dir (as GateMate does).
routerAdd("GET", "/admin/{path...}", (e) => {
  return e.fileFS($os.dirFS(`${__hooks}/../pb_public`), "admin/index.html")
})

// What a hook sees of the stock layout around __hooks.
routerAdd("GET", "/api/stock/layout", (e) => {
  const seen = (p) => {
    try {
      $os.stat(p)
      return true
    } catch (_) {
      return false
    }
  }
  const migrations = $os.readDir(`${__hooks}/../pb_migrations`).map((d) => d.name())
  return e.json(200, {
    public: String(toString($os.readFile(`${__hooks}/../pb_public/admin/index.html`))).length > 0,
    migrations: migrations,
    data: seen(`${__hooks}/../pb_data/data.db`),
    hooks: $os.readDir(__hooks).map((d) => d.name()).sort(),
  })
})

cronAdd("nightly_cleanup", "17 3 * * *", () => {
  console.log("stock-spa nightly cleanup")
})
