// Image-owned provisioning hook (D6). Runs only under `migrate up` started by the
// platform launcher's provision mode; never shipped in or loaded from ./data.
// Reads one JSON line {"email","password"} from the 0600 FIFO in the private tmp dir,
// creates the first superuser (never updates one) and records the outcome.
// The password is never logged, echoed or written anywhere except PocketBase's own
// bcrypt hash. Errors reported back never include request text.
onBootstrap((e) => {
    e.next();
    const tmp = $os.getenv("TMPDIR");
    const result = (obj) => $os.writeFile(tmp + "/provision.result", JSON.stringify(obj), 384);
    const fail = (message, code) => {
        result({ ok: false, message: message, code: code });
        throw new Error("provisioning failed");
    };
    let request;
    try {
        request = JSON.parse(toString($os.readFile(tmp + "/provision.fifo")));
    } catch (_) {
        fail("invalid provisioning request");
    }
    if (request && request.importing && request.email === undefined) {
        const count = $app.countRecords("_superusers");
        if (count === 0) {
            fail("a superuser is required", "superuser_required");
        }
        result({ ok: true, count: count });
        return;
    }
    if (!request || typeof request.email !== "string" || typeof request.password !== "string") {
        fail("invalid provisioning request");
    }
    if (request.importing) {
        if ($app.countRecords("_superusers", $dbx.exp("[[email]] = {:email} COLLATE NOCASE", { email: request.email })) !== 0) {
            fail("superuser already exists", "superuser_exists");
        }
    } else if ($app.countRecords("_superusers") !== 0) {
        fail("superuser already exists");
    }
    try {
        const collection = $app.findCollectionByNameOrId("_superusers");
        const record = new Record(collection);
        record.set("email", request.email);
        record.set("password", request.password);
        $app.save(record);
        result({ ok: true, id: record.id, count: $app.countRecords("_superusers") });
    } catch (err) {
        // PocketBase validation errors name the field and the rule, never the value.
        let message = "superuser rejected";
        try {
            const text = (typeof err.value?.error === "function" ? err.value.error() : String(err.message || err));
            message = String(text).replace(/\s+/g, " ").slice(0, 300);
        } catch (_) {}
        fail(message);
    }
});
