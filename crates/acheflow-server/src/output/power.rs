use std::process::Stdio;
use tokio::process::{Child, Command};

// Each output owns its helper. Dropping the task releases only its own assertion.
// A missing power service (e.g. in a container) must not prevent broadcasting.
pub(super) fn prevent_idle_sleep() -> Option<Child> {
    let mut command = helper()?;
    match command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => Some(child),
        Err(error) => {
            eprintln!("Could not prevent idle sleep while streaming: {error}");
            None
        }
    }
}

#[cfg(target_os = "macos")]
fn helper() -> Option<Command> {
    let mut command = Command::new("/usr/bin/caffeinate");
    // Watch the server PID as well, so even a crash releases the assertion.
    command
        .args(["-i", "-w"])
        .arg(std::process::id().to_string());
    Some(command)
}

#[cfg(target_os = "linux")]
fn helper() -> Option<Command> {
    let mut command = Command::new("systemd-inhibit");
    // cat exits on EOF when the server closes its end of the pipe.
    command.args([
        "--what=sleep:idle",
        "--who=Acheflow",
        "--why=Streaming live video",
        "--mode=block",
        "cat",
    ]);
    Some(command)
}

#[cfg(target_os = "windows")]
fn helper() -> Option<Command> {
    let mut command = Command::new("powershell.exe");
    // Keep ES_CONTINUOUS | ES_SYSTEM_REQUIRED on one thread until stdin closes.
    command.creation_flags(0x0800_0000).args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        r#"
        Add-Type -Namespace Acheflow -Name Power -MemberDefinition '
            [System.Runtime.InteropServices.DllImport("kernel32.dll")]
            static extern uint SetThreadExecutionState(uint flags);
            public static void Hold() {
                if (SetThreadExecutionState(0x80000001) == 0)
                    throw new System.InvalidOperationException("Cannot prevent idle sleep");
                System.Console.ReadLine();
            }'
        [Acheflow.Power]::Hold()
        "#,
    ]);
    Some(command)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn helper() -> Option<Command> {
    None
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use tokio::time::{Duration, sleep, timeout};

    async fn wait_for_assertion(pid: u32, expected: bool) {
        timeout(Duration::from_secs(5), async {
            loop {
                let report = Command::new("/usr/bin/pmset")
                    .args(["-g", "assertions"])
                    .output()
                    .await
                    .unwrap();
                assert!(report.status.success());
                let held = String::from_utf8_lossy(&report.stdout).lines().any(|line| {
                    line.contains(&format!("pid {pid}(caffeinate)"))
                        && line.contains("PreventUserIdleSystemSleep")
                });
                if held == expected {
                    return;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("unexpected macOS idle sleep assertion state");
    }

    #[tokio::test]
    async fn independent_outputs_release_idle_sleep_assertions() {
        let first = prevent_idle_sleep().unwrap();
        let second = prevent_idle_sleep().unwrap();
        let a = first.id().unwrap();
        let b = second.id().unwrap();
        wait_for_assertion(a, true).await;
        wait_for_assertion(b, true).await;
        drop(first);
        wait_for_assertion(a, false).await;
        wait_for_assertion(b, true).await;
        drop(second);
        wait_for_assertion(b, false).await;
    }
}
