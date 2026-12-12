// The first staff account, from the app's own variables (synthetic values only).
migrate((app) => {
    const users = app.findCollectionByNameOrId("users");
    const r = new Record(users);
    r.setEmail($os.getenv("STAFF_EMAIL"));
    r.setPassword($os.getenv("STAFF_PASSWORD"));
    r.setVerified(true);
    app.save(r);
}, (app) => {
    app.delete(app.findAuthRecordByEmail("users", $os.getenv("STAFF_EMAIL")));
});
