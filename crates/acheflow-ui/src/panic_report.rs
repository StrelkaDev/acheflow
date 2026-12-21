use std::{backtrace::Backtrace, fs::OpenOptions, io::Write, path::Path, sync::Once};

pub(super) fn install() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let Ok(path) = crate::workspaces::storage_path() else {
            return;
        };
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // Panic payloads can contain workspace data and credentials.
            static REPORTED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if let Some(parent) = path.parent()
                && !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                let _ = record(parent, info.location());
            }
            previous(info);
        }));
    });
}

fn record(dir: &Path, location: Option<&std::panic::Location<'_>>) -> std::io::Result<()> {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    std::fs::create_dir_all(dir)?;
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(dir.join(format!("client-panic-{time}.log")))?;
    writeln!(file, "Acheflow {} {time}", env!("CARGO_PKG_VERSION"))?;
    if let Some(location) = location {
        writeln!(file, "{location}")?;
    }
    writeln!(file, "{}", Backtrace::force_capture())
}

#[test]
fn report_omits_panic_payload() {
    const CHILD: &str = "ACHEFLOW_PANIC_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        install();
        panic!("private-test-value");
    }
    let dir = std::env::temp_dir().join(format!("acheflow-panic-{}", crate::project::new_token()));
    std::fs::create_dir(&dir).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "panic_report::report_omits_panic_payload"])
        .env(CHILD, "1")
        .env("ACHEFLOW_WORKSPACE_FILE", dir.join("workspaces.json"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    let path = std::fs::read_dir(&dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let report = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
    assert!(report.contains("panic_report.rs:"));
    assert!(report.lines().count() > 2);
    assert!(!report.contains("private-test-value"));
}
