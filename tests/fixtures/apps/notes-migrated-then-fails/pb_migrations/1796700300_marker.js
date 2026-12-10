// Commits a schema change, after which the release fails to serve (see the hook): reverting
// the code cannot undo this collection. Tests check that this is reported honestly.
migrate((app) => {
    app.save(new Collection({ type: "base", name: "v3_marker" }));
}, (app) => {});
