// The database: one table of things found in the pocket. Anyone may look, only the hook may add.
migrate((app) => {
    app.save(new Collection({
        type: "base",
        name: "finds",
        listRule: "",
        viewRule: "",
        fields: [
            { name: "item", type: "text", required: true, max: 120 },
            { name: "found", type: "autodate", onCreate: true },
        ],
    }))
}, (app) => {
    app.delete(app.findCollectionByNameOrId("finds"))
})
