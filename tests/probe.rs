use std::process::Command;

#[test]
fn supervised_fixed_guest_probe() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("probe");
    let output = Command::new(env!("CARGO_BIN_EXE_esky"))
        .arg("probe")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("fixed_fixture_probe=passed"));
    assert_eq!(stdout.matches("runaway=out_of_fuel").count(), 2);
    assert!(root.join("alpha/app.db").is_file());
    assert!(root.join("beta/app.db").is_file());

    let duplicate = Command::new(env!("CARGO_BIN_EXE_esky"))
        .arg("probe")
        .arg(&root)
        .output()
        .unwrap();
    assert!(!duplicate.status.success());
}
