//! A panic leaves its trace in `<config>/kernway/crash.log` (the app started
//! from the Dock has no terminal for stderr).

#[test]
fn a_panic_is_written_to_the_crash_log() {
    let home = std::env::temp_dir().join(format!("kw-crash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: this test binary has one test.
    unsafe {
        for k in ["HOME", "APPDATA", "XDG_CONFIG_HOME"] {
            std::env::set_var(k, &home);
        }
    }
    kernway::crash::install();
    let r = std::thread::Builder::new().name("ui".into()).spawn(|| {
        let v: Vec<u8> = vec![];
        let i = v.len();
        v[i]
    });
    assert!(r.unwrap().join().is_err(), "it panicked");
    let log = std::fs::read_to_string(kernway::crash::path().unwrap()).expect("crash.log written");
    assert!(log.contains("panicked") && log.contains("thread 'ui'") && log.contains("index out of bounds") && log.contains("crash_log.rs"), "{log}");
    let _ = std::fs::remove_dir_all(&home);
}
