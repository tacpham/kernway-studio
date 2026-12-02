//! Remote Hosts' logins against a real OpenSSH server (Docker):
//! `tests/support/ssh-docker.sh`, then `KERNWAY_SSH_LIVE=1 cargo test --test ssh_live`.
//!
//! Host keys (unknown → accepted and remembered; changed → refused), password,
//! key and protected-key logins, a refused password, and a terminal: keys in,
//! the screen out, resize.

use kernway::ssh::{AuthKind, Conn, ConsoleCmd, Event, FsCmd, FsReply, HostKeyIssue, Target};
use kernway::terminal::TermView;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn live() -> bool {
    std::env::var("KERNWAY_SSH_LIVE").is_ok()
}

fn keys() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/ssh-studio/keys")
}

fn target(known_hosts: &std::path::Path, auth: AuthKind) -> Target {
    Target {
        host: "127.0.0.1".into(),
        port: 2232,
        user: "kw".into(),
        auth,
        password: None,
        passphrase: None,
        known_hosts: known_hosts.to_path_buf(),
        accept: None,
    }
}

/// The next event (or panic after `secs`).
fn next(c: &Conn, secs: u64) -> Event {
    c.events.recv_timeout(Duration::from_secs(secs)).unwrap_or_else(|_| panic!("no event in {secs}s"))
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kw-ssh-live-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn host_keys_are_asked_remembered_and_a_changed_one_is_refused() {
    if !live() {
        return;
    }
    let d = tmp("hostkeys");
    let kh = d.join("known_hosts");
    // Unknown: the fingerprint to show.
    let c = Conn::open(target(&kh, AuthKind::Key(keys().join("id_ed25519").display().to_string())), || {});
    let fp = match next(&c, 20) {
        Event::HostKey(HostKeyIssue::Unknown { fingerprint, .. }) => fingerprint,
        e => panic!("{e:?}"),
    };
    assert!(fp.starts_with("SHA256:"), "{fp}");
    assert!(!kh.exists(), "nothing written before the user accepts");
    // Accepted: connected, and remembered.
    let mut t = target(&kh, AuthKind::Key(keys().join("id_ed25519").display().to_string()));
    t.accept = Some(fp.clone());
    let c = Conn::open(t, || {});
    assert!(matches!(next(&c, 20), Event::Connected { fingerprint, .. } if fingerprint == fp));
    let line = std::fs::read_to_string(&kh).unwrap();
    assert!(line.starts_with("[127.0.0.1]:2232 ssh-ed25519 "), "{line}");
    drop(c);
    // Next time: no question.
    let c = Conn::open(target(&kh, AuthKind::Key(keys().join("id_ed25519").display().to_string())), || {});
    assert!(matches!(next(&c, 20), Event::Connected { .. }));
    drop(c);
    // A different key of the same type for this host: CHANGED, never a question.
    let fake = "[127.0.0.1]:2232 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n";
    std::fs::write(&kh, fake).unwrap();
    let c = Conn::open(target(&kh, AuthKind::Key(keys().join("id_ed25519").display().to_string())), || {});
    assert!(matches!(next(&c, 20), Event::HostKey(HostKeyIssue::Changed { .. })));
    let _ = std::fs::remove_dir_all(&d);
}

/// known_hosts with the server's key (as after accepting it once).
fn trusted(d: &std::path::Path) -> PathBuf {
    let kh = d.join("known_hosts");
    let c = Conn::open(target(&kh, AuthKind::Key(keys().join("id_ed25519").display().to_string())), || {});
    if let Event::HostKey(HostKeyIssue::Unknown { fingerprint, .. }) = next(&c, 20) {
        let mut t = target(&kh, AuthKind::Key(keys().join("id_ed25519").display().to_string()));
        t.accept = Some(fingerprint);
        let c = Conn::open(t, || {});
        assert!(matches!(next(&c, 20), Event::Connected { .. }));
    }
    kh
}

#[test]
fn passwords_keys_and_protected_keys() {
    if !live() {
        return;
    }
    let d = tmp("auth");
    let kh = trusted(&d);
    // Password.
    let mut t = target(&kh, AuthKind::Password);
    t.password = Some("pässwörd 123".into());
    assert!(matches!(next(&Conn::open(t, || {}), 20), Event::Connected { .. }), "password login");
    // A wrong password: refused, with what the server still allows.
    let mut t = target(&kh, AuthKind::Password);
    t.password = Some("wrong".into());
    match next(&Conn::open(t, || {}), 30) {
        Event::AuthFailed { allowed } => assert!(allowed.iter().any(|m| m == "password" || m == "publickey"), "{allowed:?}"),
        e => panic!("{e:?}"),
    }
    // A protected key: the passphrase is asked; with it, logged in.
    let enc = keys().join("id_ed25519_enc").display().to_string();
    assert!(matches!(next(&Conn::open(target(&kh, AuthKind::Key(enc.clone())), || {}), 20), Event::NeedPassphrase(_)));
    let mut t = target(&kh, AuthKind::Key(enc.clone()));
    t.passphrase = Some("not it".into());
    assert!(matches!(next(&Conn::open(t, || {}), 20), Event::NeedPassphrase(_)), "a wrong passphrase asks again");
    let mut t = target(&kh, AuthKind::Key(enc));
    t.passphrase = Some("a passphrase".into());
    assert!(matches!(next(&Conn::open(t, || {}), 20), Event::Connected { .. }));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_terminal_runs_commands_and_full_screen_programs() {
    if !live() {
        return;
    }
    let d = tmp("term");
    let kh = trusted(&d);
    let c = Conn::open(target(&kh, AuthKind::Key(keys().join("id_ed25519").display().to_string())), || {});
    assert!(matches!(next(&c, 20), Event::Connected { .. }));
    let mut view = TermView::new(80, 24);
    let con = c.console(1, 80, 24).expect("console");
    let pump = |view: &mut TermView, until: &dyn Fn(&str) -> bool, secs: u64| {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            if let Ok(e) = c.events.recv_timeout(Duration::from_millis(200)) {
                match e {
                    Event::ConsoleData(1, b) => view.feed(&b),
                    Event::ConsoleFailed(_, e) => panic!("{e}"),
                    _ => {}
                }
            }
            if until(&view.screen_text()) {
                return;
            }
        }
        panic!("screen never matched:\n{}", view.screen_text());
    };
    // A prompt, then a command and its output.
    pump(&mut view, &|s| s.contains('$') || s.contains('#'), 20);
    con.send(ConsoleCmd::Data(b"echo kernway-$((6*7))\r".to_vec()));
    pump(&mut view, &|s| s.contains("kernway-42"), 20);
    // The size the program sees follows a resize.
    con.send(ConsoleCmd::Resize(100, 30));
    con.send(ConsoleCmd::Data(b"stty size\r".to_vec()));
    pump(&mut view, &|s| s.contains("30 100"), 20);
    // A full-screen program (the alternate screen) and back.
    con.send(ConsoleCmd::Data(b"printf '\\033[?1049h\\033[2J\\033[HFULLSCREEN'; sleep 1; printf '\\033[?1049l'\r".to_vec()));
    pump(&mut view, &|s| s.starts_with("FULLSCREEN"), 20);
    pump(&mut view, &|s| s.contains("kernway-42") && !s.starts_with("FULLSCREEN"), 20);
    // exit: the terminal closes.
    con.send(ConsoleCmd::Data(b"exit\r".to_vec()));
    let t0 = Instant::now();
    loop {
        match c.events.recv_timeout(Duration::from_secs(10)) {
            Ok(Event::ConsoleClosed(1, _)) => break,
            Ok(_) if t0.elapsed() < Duration::from_secs(20) => {}
            r => panic!("not closed: {r:?}"),
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_file_browser_lists_changes_and_transfers_files_and_folders() {
    if !live() {
        return;
    }
    let d = tmp("sftp");
    let kh = trusted(&d);
    let c = Conn::open(target(&kh, AuthKind::Key(keys().join("id_ed25519").display().to_string())), || {});
    assert!(matches!(next(&c, 20), Event::Connected { .. }));
    let fs = c.files().expect("files");
    let reply = |want: &dyn Fn(&FsReply) -> bool| -> FsReply {
        let t0 = Instant::now();
        loop {
            match c.events.recv_timeout(Duration::from_secs(30)) {
                Ok(Event::Fs(r)) if want(&r) => return r,
                Ok(_) if t0.elapsed() < Duration::from_secs(60) => {}
                r => panic!("no reply: {r:?}"),
            }
        }
    };
    fs.send(FsCmd::Home { req: 1 });
    let FsReply::Home { path: home, .. } = reply(&|r| matches!(r, FsReply::Home { req: 1, .. } | FsReply::Failed { req: 1, .. })) else { panic!() };
    let base = format!("{home}/kw-studio-test");
    fs.send(FsCmd::Remove { req: 2, path: base.clone() });
    reply(&|r| matches!(r, FsReply::Done { req: 2 } | FsReply::Failed { req: 2, .. }));
    fs.send(FsCmd::Mkdir { req: 3, path: format!("{base}/a/b") });
    assert_eq!(reply(&|r| matches!(r, FsReply::Done { req: 3 } | FsReply::Failed { req: 3, .. })), FsReply::Done { req: 3 });
    fs.send(FsCmd::Write { req: 4, path: format!("{base}/a/hello.txt"), data: "xin chào\n".as_bytes().to_vec() });
    assert_eq!(reply(&|r| matches!(r, FsReply::Done { req: 4 } | FsReply::Failed { req: 4, .. })), FsReply::Done { req: 4 });
    fs.send(FsCmd::List { req: 5, path: format!("{base}/a") });
    let FsReply::Listed { entries, .. } = reply(&|r| matches!(r, FsReply::Listed { req: 5, .. } | FsReply::Failed { req: 5, .. })) else { panic!() };
    assert_eq!(entries.iter().map(|e| (e.name.as_str(), e.is_dir)).collect::<Vec<_>>(), [("b", true), ("hello.txt", false)], "folders first");
    assert_eq!(entries[1].size, "xin chào\n".len() as u64);
    fs.send(FsCmd::Rename { req: 6, from: format!("{base}/a/hello.txt"), to: format!("{base}/a/hi.txt") });
    reply(&|r| matches!(r, FsReply::Done { req: 6 }));
    fs.send(FsCmd::Read { req: 7, path: format!("{base}/a/hi.txt") });
    let FsReply::Data { data, .. } = reply(&|r| matches!(r, FsReply::Data { req: 7, .. } | FsReply::Failed { req: 7, .. })) else { panic!() };
    assert_eq!(String::from_utf8(data).unwrap(), "xin chào\n");
    // A file up and down, and a folder up and down.
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(d.join("big.bin"), &big).unwrap();
    fs.send(FsCmd::Upload { xfer: 1, local: d.join("big.bin"), remote: format!("{base}/big.bin"), dir: false });
    // The browser answers while the transfer runs.
    fs.send(FsCmd::List { req: 8, path: base.clone() });
    reply(&|r| matches!(r, FsReply::Listed { req: 8, .. }));
    assert!(matches!(reply(&|r| matches!(r, FsReply::XferDone { xfer: 1, .. } | FsReply::XferFailed { xfer: 1, .. })), FsReply::XferDone { bytes: 3_000_000, .. }));
    fs.send(FsCmd::Download { xfer: 2, remote: format!("{base}/big.bin"), local: d.join("back.bin"), dir: false });
    assert!(matches!(reply(&|r| matches!(r, FsReply::XferDone { xfer: 2, .. } | FsReply::XferFailed { xfer: 2, .. })), FsReply::XferDone { .. }));
    assert_eq!(std::fs::read(d.join("back.bin")).unwrap(), big, "the same bytes back");
    std::fs::create_dir_all(d.join("tree/sub")).unwrap();
    std::fs::write(d.join("tree/sub/x.txt"), "x").unwrap();
    fs.send(FsCmd::Upload { xfer: 3, local: d.join("tree"), remote: format!("{base}/tree"), dir: true });
    assert!(matches!(reply(&|r| matches!(r, FsReply::XferDone { xfer: 3, .. } | FsReply::XferFailed { xfer: 3, .. })), FsReply::XferDone { .. }));
    fs.send(FsCmd::Download { xfer: 4, remote: format!("{base}/tree"), local: d.join("tree-back"), dir: true });
    assert!(matches!(reply(&|r| matches!(r, FsReply::XferDone { xfer: 4, .. } | FsReply::XferFailed { xfer: 4, .. })), FsReply::XferDone { .. }));
    assert_eq!(std::fs::read_to_string(d.join("tree-back/sub/x.txt")).unwrap(), "x");
    // Cancel a transfer.
    let huge: Vec<u8> = vec![7u8; 60_000_000];
    std::fs::write(d.join("huge.bin"), &huge).unwrap();
    fs.send(FsCmd::Upload { xfer: 5, local: d.join("huge.bin"), remote: format!("{base}/huge.bin"), dir: false });
    reply(&|r| matches!(r, FsReply::Progress { xfer: 5, .. }));
    fs.send(FsCmd::Cancel { xfer: 5 });
    assert_eq!(reply(&|r| matches!(r, FsReply::XferDone { xfer: 5, .. } | FsReply::XferFailed { xfer: 5, .. })), FsReply::XferFailed { xfer: 5, error: "cancelled".into() });
    // Clean up.
    fs.send(FsCmd::Remove { req: 9, path: base.clone() });
    assert_eq!(reply(&|r| matches!(r, FsReply::Done { req: 9 } | FsReply::Failed { req: 9, .. })), FsReply::Done { req: 9 });
    let _ = std::fs::remove_dir_all(&d);
}
