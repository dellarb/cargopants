migrate((app) => {
    const members = new Collection({
        type: "auth", name: "members", createRule: ""
    });
    app.save(members);
    const tasks = new Collection({
        type: "base", name: "tasks",
        listRule: "@request.auth.id != ''",
        viewRule: "@request.auth.id != ''",
        createRule: "@request.auth.id != ''",
        updateRule: "@request.auth.id != ''",
        deleteRule: "@request.auth.id != ''",
        fields: [{ name: "title", type: "text", required: true },
                 { name: "attachment", type: "file", maxSelect: 1, maxSize: 1048576 }]
    });
    app.save(tasks);
}, (app) => {
    app.delete(app.findCollectionByNameOrId("tasks"));
    app.delete(app.findCollectionByNameOrId("members"));
});
