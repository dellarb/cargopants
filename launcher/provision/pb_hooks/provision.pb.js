// Image-owned provisioning hook (D6). Runs only under `migrate up` started by the
// platform launcher's provision mode; never shipped in or loaded from ./data.
// Reads one JSON line {"email","password"} from the 0600 FIFO in the private tmp dir,
// creates the first superuser (never updates one) and records the outcome.
// The password is never logged, echoed or written anywhere except PocketBase's own
// bcrypt hash. Errors reported back never include request text.
onBootstrap((e) => {
    const tmp = $os.getenv("TMPDIR");
    const result = (obj) => $os.writeFile(tmp + "/provision.result", JSON.stringify(obj), 384);
    // Records the outcome for this request. Every operation runs inside `attempt`, which
    // turns an unexpected throw into a generic outcome; a `fail` here is the operation's
    // own answer and is never overwritten by that generic one.
    class Outcome extends Error {}
    const fail = (message, code) => {
        result({ ok: false, message: message, code: code });
        throw new Outcome();
    };
    const attempt = (body, onUnexpected) => {
        try {
            body();
        } catch (err) {
            if (err instanceof Outcome) throw err;
            onUnexpected(err);
        }
    };
    let request;
    try {
        request = JSON.parse(toString($os.readFile(tmp + "/provision.fifo")));
    } catch (_) {
        fail("invalid provisioning request");
    }
    const restoringSettings = request && request.managed === "export_finish";
    e.next();
    if (restoringSettings) {
        attempt(() => {
            const settings = $app.settings();
            const portable = JSON.parse(toString($os.readFile(tmp + "/portable-settings.json")));
            for (const key of Object.keys(portable)) {
                settings[key] = portable[key];
            }
            settings.markAsNotNew();
            $app.save(settings);
            // Compact the staged data with PocketBase's native model API so
            // removed password hashes and old settings pages do not travel.
            $app.vacuum();
            $os.remove(tmp + "/portable-settings.json");
            result({ ok: true, count: $app.countRecords("_superusers") });
        }, () => fail("portable settings could not be saved"));
        return;
    }
    if (request && request.managed) {
        attempt(() => {
            const collection = $app.findCollectionByNameOrId("_superusers");
            const records = $app.findAllRecords(collection);
            let record = records.find((item) => item.id === request.id);
            // A verified mismatch between the stored identity and native data is reported
            // with its own code so the caller can tell drift from an unrelated failure
            // (which keeps `superuser_exists` below) and answer for it separately.
            if (records.some((item) => item.id !== request.id &&
                item.email().toLowerCase() === request.email.toLowerCase())) {
                fail("managed identity drift", "managed_identity_drift");
            }
            if (record && request.managed !== "rotate" &&
                (record.email() !== request.email ||
                    (!record.validatePassword(request.password) &&
                        !(request.next && record.validatePassword(request.next))))) {
                fail("managed identity drift", "managed_identity_drift");
            }
            if (request.managed === "export") {
                if (record) {
                    if (records.length === 1) {
                        // PocketBase refuses to delete its final superuser through
                        // the model API. This is a stopped export snapshot, never
                        // the live app. Delete only the verified managed record.
                        $app.db().newQuery("DELETE FROM _superusers WHERE id = {:id}")
                            .bind({id: request.id}).execute();
                        if ($app.countRecords("_superusers") !== 0) {
                            fail("managed identity removal failed");
                        }
                    } else {
                        $app.delete(record);
                    }
                }
                // The source is already stopped. Only the staged copy is changed.
                const settings = $app.settings();
                const portable = JSON.parse(toString(settings.marshalJSON()));
                delete portable.smtp.password;
                // Preserve existing native file and backup settings. Neither
                // contains the delegated SMTP or managed identity credentials.
                portable.s3.secret = settings.s3.secret;
                portable.backups.s3.secret = settings.backups.s3.secret;
                const portableJson = JSON.stringify(portable);
                // Replace the encrypted settings in this stopped snapshot before
                // the next PocketBase process starts without the source key.
                $app.db().newQuery("UPDATE _params SET value = {:value} WHERE id = 'settings'")
                    .bind({value: portableJson}).execute();
                $os.writeFile(tmp + "/portable-settings.json", portableJson, 384);
            } else if (!record) {
                if (request.managed === "rotate" || request.next) {
                    fail("managed identity is missing");
                }
                record = new Record(collection);
                record.id = request.id;
                record.set("email", request.email);
                record.set("password", request.password);
                $app.save(record);
            } else if (request.next && !record.validatePassword(request.next)) {
                record.set("password", request.next);
                $app.save(record);
            }
            result({ ok: true, count: $app.countRecords("_superusers") });
        }, () => fail("managed identity operation failed", "superuser_exists"));
        return;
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
