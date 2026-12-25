//! The program from the command line, as a shell or an agent starts it.

/// Purpose: asking how kernway is started answers and ends; it opened a
/// window on the person's screen instead. Input: `--help` and `-h`, with
/// a HOME of their own. Expected: each ends well within 20 s, prints the ways
/// to start it, and writes nothing where a window would say that it runs.
#[test]
fn asking_for_help_opens_no_window() {
    for ask in ["--help", "-h"] {
        let home = std::env::temp_dir().join(format!("kernway-help-{}{ask}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut p = std::process::Command::new(env!("CARGO_BIN_EXE_kernway")).arg(ask).env("HOME", &home).env("APPDATA", &home).env("XDG_CONFIG_HOME", &home).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let from = std::time::Instant::now();
        while p.try_wait().unwrap().is_none() && from.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let ended = p.try_wait().unwrap();
        let _ = p.kill();
        let said = String::from_utf8(p.wait_with_output().unwrap().stdout).unwrap();
        let wrote = std::fs::read_dir(&home).unwrap().count();
        let _ = std::fs::remove_dir_all(&home);
        assert!(ended.is_some_and(|s| s.success()), "{ask} did not end");
        assert!(said.contains("kernway mcp") && said.contains("--attach"), "{ask}: {said}");
        assert_eq!(wrote, 0, "{ask} left files as a window does");
    }
}
