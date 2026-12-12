// Synthetic fixture: the stock users collection gains a required select field,
// and a rule-protected base collection stands in for the app's own data.
migrate((app) => {
    const users = app.findCollectionByNameOrId("users");
    users.fields.add(new SelectField({ name: "role", required: true, maxSelect: 1, values: ["admin", "member"] }));
    app.save(users);
    app.save(new Collection({
        type: "base", name: "entries",
        listRule: "@request.auth.id != ''", viewRule: "@request.auth.id != ''",
        createRule: "@request.auth.id != ''", updateRule: null, deleteRule: null,
        fields: [{ name: "title", type: "text", required: true }]
    }));
}, (app) => {
    app.delete(app.findCollectionByNameOrId("entries"));
});
