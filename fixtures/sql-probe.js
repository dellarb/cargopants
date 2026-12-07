// Synthetic test executed inside a fresh QuickJS WASM instance.
const db = esky.db;
const literal = "x'); DROP TABLE tasks; --";
const assert = (condition, message) => { if (!condition) throw Error(message); };
const denied = (callback) => {
    let rejected = false;
    try { callback(); } catch (_) { rejected = true; }
    assert(rejected, "operation should be denied");
};
assert(db.execute("INSERT INTO tasks VALUES (?)", [literal]).changes === 1, "insert");
assert(db.query("SELECT name FROM tasks").rows[0][0] === literal, "bound parameter");
denied(() => db.transaction([
    {kind:"execute",sql:"INSERT INTO tasks VALUES (?)",params:["rolled back"]},
    {kind:"execute",sql:"INSERT INTO tasks VALUES (?)",params:[literal]}
]));
assert(db.query("SELECT count(*) FROM tasks").rows[0][0] === 1, "rollback");
denied(() => db.execute("ATTACH DATABASE '../beta/app.db' AS other"));
denied(() => db.query("SELECT * FROM esky_private"));
denied(() => db.query("SELECT count(*) FROM esky_private"));
denied(() => db.query("SELECT * FROM sqlite_schema"));
denied(() => db.query("SELECT count(*) FROM sqlite_schema"));
denied(() => db.query("SELECT load_extension('bad')"));
denied(() => db.execute("PRAGMA writable_schema=ON"));
denied(() => db.query("SELECT 1; SELECT 2"));
denied(() => db.execute("CREATE TABLE forbidden(x)"));
denied(() => db.query("WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM t) SELECT sum(x) FROM t"));
denied(() => db.query("SELECT name FROM tasks", ["unused"]));
assert(db.query("SELECT name FROM tasks").rows[0][0] === literal, "recovery after denied SQL");
"sql-probe-passed";
