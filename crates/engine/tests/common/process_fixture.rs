/// Runs a test that owns process-wide state in a fresh instance of the test executable.
#[cfg(not(target_arch = "wasm32"))]
pub fn isolate_process_test(name: &str) -> bool {
    isolate_process_test_with(name, &[])
}

/// [`isolate_process_test`], the fresh instance started with `vars` set in its environment.
#[cfg(not(target_arch = "wasm32"))]
pub fn isolate_process_test_with(name: &str, vars: &[(&str, &std::path::Path)]) -> bool {
    if std::env::var("RUSTGIS_ISOLATED_SCENARIO").as_deref() == Ok(name) {
        return false;
    }
    let started = std::time::Instant::now();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env("RUSTGIS_ISOLATED_SCENARIO", name)
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    if let Some(why) = isolated_run_failure(output.status, &stdout) {
        panic!(
            "isolated process scenario {why} ({:.1} s in all):\n{stdout}\n{}",
            started.elapsed().as_secs_f64(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    true
}

/// Why a fresh instance's run of one test failed, or `None` when it ran that test and passed. Says
/// how the instance ended (its exit code, or on Unix the signal that stopped it), as an instance can
/// pass its test and still end badly: in #5186 one ended non-zero after `test result: ok`, with
/// nothing on standard error, and the message didn't say how.
#[cfg(not(target_arch = "wasm32"))]
pub fn isolated_run_failure(status: std::process::ExitStatus, stdout: &str) -> Option<String> {
    let mut summaries = stdout.lines().filter(|line| line.starts_with("test result:"));
    let ran_one = summaries.next().is_some_and(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
        && summaries.next().is_none();
    match (status.success(), ran_one) {
        (true, true) => None,
        (true, false) => Some("ran no test, or not just the one".to_string()),
        (false, true) => Some(format!("passed its test, then the instance ended with {status}")),
        (false, false) => Some(format!("failed: the instance ended with {status}")),
    }
}
