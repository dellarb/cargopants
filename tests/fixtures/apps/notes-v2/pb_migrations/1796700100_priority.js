// v2 adds a field; v1 code keeps working against it (additive migration).
migrate((app) => {
    const notes = app.findCollectionByNameOrId("notes");
    notes.fields.add(new NumberField({ name: "priority" }));
    app.save(notes);
}, (app) => {
    const notes = app.findCollectionByNameOrId("notes");
    notes.fields.removeByName("priority");
    app.save(notes);
});
