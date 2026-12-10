// Public notes collection with a file field (synthetic fixture data only).
migrate((app) => {
    const notes = new Collection({
        type: "base", name: "notes",
        listRule: "", viewRule: "", createRule: "", updateRule: "", deleteRule: null,
        fields: [{ name: "title", type: "text", required: true },
                 { name: "attachment", type: "file", maxSelect: 1, maxSize: 1048576 }]
    });
    app.save(notes);
}, (app) => {
    app.delete(app.findCollectionByNameOrId("notes"));
});
