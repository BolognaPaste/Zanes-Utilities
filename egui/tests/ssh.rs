//! Interoperability check against an in-memory, loopback-only ssh2 fixture.
use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};
use zanes_utilities::ssh::{files::*, *};
struct Fixture(Child, std::path::PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = fs::remove_dir_all(&self.1);
    }
}
fn event(session: &mut Session) -> Event {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match session.events.try_recv() {
            Ok(Event::End(msg)) => panic!("{msg}"),
            Ok(Event::Progress(_)) => continue,
            Ok(e) => return e,
            Err(e) => assert!(deadline > Instant::now() && e == tokio::sync::mpsc::error::TryRecvError::Empty, "{e:?}"),
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
fn files(session: &mut Session, op: Op) -> Listing {
    let (_keep, cancel) = oneshot::channel();
    assert!(session.files.try_send(Request { dir: "/".into(), op, cancel }).is_ok());
    match event(session) {
        Event::Files(result) => result.unwrap(),
        _ => panic!("Expected a directory listing"),
    }
}
#[test]
#[ignore = "run tests/interop.ps1 for the external SSH fixture"]
fn localhost_terminal_and_file_transfers() {
    let dir = std::env::temp_dir().join(format!("zu-ssh-{}-{}", std::process::id(), chrono::Utc::now().timestamp_micros()));
    fs::create_dir(&dir).unwrap();
    let key = dir.join("fixture-key");
    let node = Command::new("node").arg("tests/fixtures/ssh.cjs").arg(&key).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut fixture = Fixture(node, dir);
    let port =
        BufReader::new(fixture.0.stdout.take().unwrap()).lines().next().expect("ssh2 fixture did not start").unwrap().parse().unwrap();
    let (lock, rx) = watch::channel(0);
    let profile = Profile { host: "127.0.0.1".into(), user: "fixture".into(), port, key: None };
    let mut session = Session::start(profile.clone(), Secret::new("example".into()), rx).unwrap();
    let Event::Verify { answer, fp, .. } = event(&mut session) else { panic!("Expected host verification") };
    assert!(fp.starts_with("SHA256:"));
    answer.send(true).unwrap();
    assert!(matches!(event(&mut session), Event::Ready));
    assert!(session.input.try_send(Input::Resize(99, 36)).is_ok());
    assert!(session.input.try_send(Input::Data(b"hello".to_vec())).is_ok());
    let Event::Output(bytes) = event(&mut session) else { panic!("Expected echo") };
    assert_eq!(bytes, b"hello");
    assert_eq!(files(&mut session, Op::List).entries[0].name, "sample.txt");
    let dir = &fixture.1;
    fs::write(dir.join("sample.txt"), "keep").unwrap();
    files(&mut session, Op::Download(vec!["sample.txt".into()], dir.clone()));
    assert_eq!(fs::read(dir.join("sample.txt")).unwrap(), b"keep");
    assert_eq!(fs::read(dir.join("sample (1).txt")).unwrap(), b"fixture contents");
    let list = files(&mut session, Op::Upload(vec![dir.join("sample (1).txt")], false));
    assert_eq!(list.entries.len(), 2);
    files(&mut session, Op::Rename("sample (1).txt".into(), "renamed".into()));
    assert_eq!(files(&mut session, Op::Remove(vec!["renamed".into()])).entries.len(), 1);
    lock.send(1).unwrap();
    for _ in 0..100 {
        if session.input.is_closed() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20))
    }
    assert!(session.input.is_closed());
    for (user, key) in [("testkey", Some(key)), ("challenge", None)] {
        let options = Profile { user: user.into(), key, ..profile.clone() };
        let mut extra = Session::start(options, Secret::new("example".into()), lock.subscribe()).unwrap();
        let Event::Verify { answer, fp: seen, .. } = event(&mut extra) else { panic!("Expected host verification") };
        assert_eq!(fp, seen);
        answer.send(true).unwrap();
        if user == "challenge" {
            let Event::Challenge { prompts, answer, .. } = event(&mut extra) else { panic!("Expected keyboard prompt") };
            assert_eq!(prompts, vec![("Example input".to_owned(), false)]);
            assert!(answer.send(vec![Secret::new("answer".into())]).is_ok());
        }
        assert!(matches!(event(&mut extra), Event::Ready));
    }
    let mut denied = Session::start(profile, Secret::new("example".into()), lock.subscribe()).unwrap();
    let Event::Verify { answer, .. } = event(&mut denied) else { panic!("Expected verification") };
    answer.send(false).unwrap();
    for _ in 0..100 {
        if denied.input.is_closed() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(denied.input.is_closed());
    assert!(matches!(denied.events.try_recv(), Ok(Event::End(_))));
}

#[test]
fn profiles_and_fingerprints_are_scoped_and_no_secrets_are_serialized() {
    let mut p = Profile { host: "SERVER".into(), port: 22, user: "user".into(), key: None };
    let mut prefs = Preferences::default();
    assert!(p.validate().is_ok());
    assert_eq!(prefs.trust(&p.endpoint(), "first"), Trust::New);
    prefs.known.insert(p.endpoint(), "first".into());
    p.host = "server".into();
    assert_eq!(prefs.trust(&p.endpoint(), "first"), Trust::Match);
    assert_eq!(prefs.trust(&p.endpoint(), "second"), Trust::Changed);
    p.port = 2222;
    assert_eq!(prefs.trust(&p.endpoint(), "first"), Trust::New);
    for i in 0..40 {
        p.user = i.to_string();
        prefs.remember(p.clone());
    }
    prefs.remember(p.clone());
    assert_eq!(prefs.profiles.len(), 30);
    assert_ne!(prefs.profiles[0], prefs.profiles[1]);
    assert_eq!(serde_json::to_value(&p).unwrap().as_object().unwrap().len(), 4);
    for invalid in ["", "ssh://host", "-flag", "user@host", "host\n"] {
        p.host = invalid.into();
        assert!(p.validate().is_err());
    }
}
