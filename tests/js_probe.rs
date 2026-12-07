#![cfg(feature = "js-probe")]
use std::process::Command;

#[test]
fn supervised_javascript_probe() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("js");
    let output = Command::new(env!("CARGO_BIN_EXE_esky"))
        .arg("js-probe").arg(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stdout: {}\nstderr: {}", stdout, String::from_utf8_lossy(&output.stderr));
    assert!(stdout.contains("javascript_probe=passed"));
    assert_eq!(stdout.matches("js_runaway=out_of_fuel").count(), 2);
    assert_eq!(stdout.matches("js_ungranted_globals=absent").count(), 2);
    assert_eq!(stdout.matches("js_memory=denied").count(), 2);
    assert_eq!(stdout.matches("js_sql_security=passed").count(), 2);
    assert_eq!(stdout.matches("js_invocation=").count(), 4);
    assert_eq!(stdout.matches("engine_load_us=").count(), 2);
    assert!(!stdout.contains("engine_compile_ms="));
}
