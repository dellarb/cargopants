// Creates a collection, then fails: PocketBase applies migrations in one transaction,
// so nothing of this release reaches the data.
migrate((app) => {
    app.save(new Collection({ type: "base", name: "broken_marker" }));
    throw new Error("broken migration fixture");
}, (app) => {});
