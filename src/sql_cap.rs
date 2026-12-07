//! App-local SQL capability. Runtime DML only; DDL belongs to trusted migrations.
use anyhow::{Result, Context, ensure, bail};
use rusqlite::{Batch, Connection, fallible_iterator::FallibleIterator, hooks::{AuthAction, AuthContext, Authorization}, limits::Limit, params_from_iter, types::{Value as SqlValue, ValueRef}};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, time::{Duration, Instant}};

pub const MAX_BYTES: usize = 65_536;
const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Op {
    kind: String,
    sql: String,
    params: Vec<Value>,
}

fn app_table(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !name.starts_with("sqlite_") && !name.starts_with("esky_")
        && !name.starts_with("pragma_") && !name.starts_with("dbstat")
}

fn authorize(ctx: AuthContext<'_>, tables: &HashSet<String>) -> Authorization {
    let main = ctx.database_name == Some("main");
    let permitted = match ctx.action {
        AuthAction::Select | AuthAction::Recursive => true,
        // SQLite passes NULL database and an empty column for a table
        // referenced without reading columns (e.g. COUNT(*)). Permit that
        // exact case only for a verified ordinary main-schema app table.
        AuthAction::Read { table_name, column_name } =>
            tables.contains(&table_name.to_ascii_lowercase()) &&
            (main || (ctx.database_name.is_none() && column_name.is_empty())),
        AuthAction::Insert { table_name } | AuthAction::Update { table_name, .. }
        | AuthAction::Delete { table_name } =>
            main && tables.contains(&table_name.to_ascii_lowercase()),
        AuthAction::Function { function_name } => matches!(
            function_name.to_ascii_lowercase().as_str(),
            "abs" | "avg" | "coalesce" | "count" | "ifnull" | "length" | "like" |
            "glob" | "lower" | "upper" | "max" | "min" | "nullif" | "round" |
            "substr" | "substring" | "sum" | "total" | "trim" | "ltrim" | "rtrim" |
            "replace" | "typeof" | "instr" | "date" | "datetime" | "strftime" |
            "unixepoch" | "json" | "json_extract" | "json_valid" | "json_object" |
            "json_array" | "random"
        ),
        // Deny unknown actions, DDL, transactions, savepoints, attach,
        // detach, pragmas, virtual-table creation and extension loading.
        _ => false,
    };
    if permitted { Authorization::Allow } else { Authorization::Deny }
}

pub fn configure(db: &Connection) -> Result<()> {
    db.busy_timeout(Duration::from_millis(100))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;")?;
    for (limit, value) in [
        (Limit::SQLITE_LIMIT_LENGTH, 262_144),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, 16_384),
        (Limit::SQLITE_LIMIT_COLUMN, 64),
        (Limit::SQLITE_LIMIT_VARIABLE_NUMBER, 128),
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
        (Limit::SQLITE_LIMIT_EXPR_DEPTH, 64),
        (Limit::SQLITE_LIMIT_VDBE_OP, 25_000),
        (Limit::SQLITE_LIMIT_TRIGGER_DEPTH, 8),
        (Limit::SQLITE_LIMIT_WORKER_THREADS, 0),
    ] {
        db.set_limit(limit, value)?;
    }
    Ok(())
}

fn bind(v: Value) -> Result<SqlValue> {
    Ok(match v {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Integer(i64::from(b)),
        Value::String(s) => SqlValue::Text(s),
        Value::Number(n) if n.is_i64() || n.is_u64() => {
            let i = n.as_i64().context("integer exceeds range")?;
            ensure!((-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i), "integer exceeds JS safe range");
            SqlValue::Integer(i)
        }
        Value::Number(n) => SqlValue::Real(n.as_f64().context("invalid number")?),
        _ => bail!("only scalar JSON SQL parameters supported"),
    })
}

fn cell(v: ValueRef<'_>) -> Result<Value> {
    Ok(match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => {
            ensure!((-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i), "integer exceeds JS safe range");
            json!(i)
        }
        ValueRef::Real(f) => {
            ensure!(f.is_finite(), "nonfinite SQL result");
            json!(f)
        }
        ValueRef::Text(s) => json!(std::str::from_utf8(s)?),
        ValueRef::Blob(_) => bail!("BLOB results not supported in spike"),
    })
}

fn operation(db: &Connection, op: Op, bytes: &mut usize) -> Result<Value> {
    ensure!(op.sql.len() <= 16_384 && !op.sql.contains('\0'), "invalid SQL");
    ensure!(op.params.len() <= 128, "too many parameters");
    let params = op.params.into_iter().map(bind).collect::<Result<Vec<_>>>()?;
    let mut batch = Batch::new(db, &op.sql);
    let mut stmt = batch.next()?.context("empty SQL")?;
    ensure!(batch.next()?.is_none(), "one SQL statement per operation");
    ensure!(stmt.parameter_count() == params.len(), "parameter count mismatch");

    match op.kind.as_str() {
        "query" => {
            ensure!(stmt.readonly(), "query must be read-only");
            let count = stmt.column_count();
            ensure!(count > 0 && count <= 64, "invalid result columns");
            let columns = stmt.column_names().into_iter().map(str::to_owned).collect::<Vec<_>>();
            *bytes += serde_json::to_vec(&columns)?.len();
            ensure!(*bytes <= MAX_BYTES / 2, "result too large");
            let mut rows = stmt.query(params_from_iter(params.iter()))?;
            let mut values = Vec::new();
            while let Some(row) = rows.next()? {
                ensure!(values.len() < 128, "too many result rows");
                let row = (0..count).map(|i| cell(row.get_ref(i)?)).collect::<Result<Vec<_>>>()?;
                *bytes += serde_json::to_vec(&row)?.len() + 1;
                ensure!(*bytes <= MAX_BYTES / 2, "result too large");
                values.push(row);
            }
            Ok(json!({"columns": columns, "rows": values}))
        }
        "execute" => {
            ensure!(!stmt.readonly() && stmt.column_count() == 0, "execute must be DML without RETURNING");
            let changed = stmt.execute(params_from_iter(params.iter()))?;
            Ok(json!({"changes": changed}))
        }
        _ => bail!("unknown SQL operation"),
    }
}

fn run(db: &Connection, ops: Vec<Op>) -> Result<Vec<u8>> {
    let mut bytes = 0;
    let values = ops.into_iter().map(|op| operation(db, op, &mut bytes)).collect::<Result<Vec<_>>>()?;
    let response = serde_json::to_vec(&json!({"ok":true,"results":values}))?;
    ensure!(response.len() <= MAX_BYTES, "result too large");
    Ok(response)
}

fn rejected() -> Vec<u8> {
    br#"{"ok":false,"error":"SQL operation rejected or limit exceeded"}"#.to_vec()
}

/// Errors in the guest request become a generic JSON error. Infrastructure or
/// hook cleanup failures propagate to the host as traps (never continue with
/// an uncertain transaction or authorization state).
pub fn call(db: &mut Connection, request: &[u8]) -> Result<Vec<u8>> {
    let ops = match serde_json::from_slice::<Vec<Op>>(request) {
        Ok(ops) if !ops.is_empty() && ops.len() <= 16 => ops,
        _ => return Ok(rejected()),
    };
    ensure!(db.is_autocommit(), "unexpected open SQL transaction");
    // Resolve real main tables before installing the guest authorizer.
    // No temp/attached tables, views, virtual tables or shadow tables are
    // accessible through this spike's runtime DML interface.
    let tables = {
        let mut stmt = db.prepare("SELECT name FROM pragma_table_list WHERE schema='main' AND type='table'")?;
        let names = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut tables = HashSet::new();
        for name in names {
            let name = name?;
            if app_table(&name) { tables.insert(name.to_ascii_lowercase()); }
        }
        tables
    };
    if db.execute_batch("BEGIN").is_err() { return Ok(rejected()); }
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut steps = 0;
    db.authorizer(Some(move |ctx: AuthContext<'_>| authorize(ctx, &tables)))?;
    db.progress_handler(1_000, Some(move || {
        steps += 1;
        steps >= 250 || Instant::now() >= deadline
    }))?;
    let result = run(db, ops);
    db.progress_handler(0, None::<fn() -> bool>)?;
    db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
    if let Ok(response) = result {
        if !db.is_autocommit() && db.execute_batch("COMMIT").is_ok() {
            return Ok(response);
        }
    }
    if !db.is_autocommit() { db.execute_batch("ROLLBACK")?; }
    Ok(rejected())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn denial_and_atomic_batch() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE tasks (name TEXT UNIQUE); CREATE TABLE esky_private (secret TEXT);")?;
        configure(&db)?;
        let response = |db: &mut Connection, ops: Value| -> Result<Value> {
            Ok(serde_json::from_slice(&call(db, &serde_json::to_vec(&ops)?)?)?)
        };
        let op = |kind: &str, sql: &str, params: Value| json!({"kind":kind,"sql":sql,"params":params});
        for query in [
            "ATTACH DATABASE ':memory:' AS other", "PRAGMA writable_schema=ON",
            "SELECT * FROM esky_private", "SELECT * FROM sqlite_schema",
            "SELECT count(*) FROM esky_private", "SELECT count(*) FROM sqlite_schema",
            "SELECT count(*) FROM temp.tasks", "SELECT count(*) FROM pragma_database_list",
            "SELECT * FROM pragma_database_list", "SELECT load_extension('bad')",
            "SELECT 1; SELECT 2", "VACUUM INTO 'forbidden.db'", "BEGIN",
            "CREATE TABLE forbidden(x)",
            "WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM t) SELECT sum(x) FROM t",
        ] {
            assert_eq!(response(&mut db, json!([op("query",query,json!([]))]))?["ok"], false, "{query}");
        }
        let literal = "x'); DROP TABLE tasks; --";
        let good = response(&mut db,json!([
            op("execute","INSERT INTO tasks VALUES (?)",json!([literal])),
            op("query","SELECT name FROM tasks",json!([]))
        ]))?;
        assert_eq!(good["results"][1]["rows"][0][0],literal);
        let count = response(&mut db,json!([op("query","SELECT count(*) FROM tasks",json!([]))]))?;
        assert_eq!(count["results"][0]["rows"][0][0],1);
        let bad = response(&mut db,json!([
            op("execute","INSERT INTO tasks VALUES (?)",json!(["rolled back"])),
            op("execute","INSERT INTO tasks VALUES (?)",json!([literal]))
        ]))?;
        assert_eq!(bad["ok"],false);
        assert_eq!(db.query_row("SELECT count(*) FROM tasks",[],|r| r.get::<_,i64>(0))?,1);
        assert!(db.is_autocommit());
        Ok(())
    }
}
