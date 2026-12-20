use serde_json::json;
use zanes_utilities::web_games::*;

#[test]
#[ignore = "requires the public GameMonetize feed"]
fn live_catalog() {
    let (games, warning) = Catalog::default().list(&Preferences::default(), true);
    assert_eq!(warning, None);
    assert!(games.len() > 2, "Only {} games", games.len());
    assert!(games.iter().all(|g| !g.adult));
    let mut res = agent().get(&games[2].thumb).call().unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let data = res.body_mut().with_config().limit(4_000_000).read_to_vec().unwrap();
    assert!(zanes_utilities::library::art::decode(&data, [300, 225]).is_some());
}

#[test]
fn player_destinations() {
    assert!(allowed("https://html5.gamemonetize.co/abcdefg8/", false));
    for url in [
        "https://html5.gamemonetize.co/abcd",
        "https://html5.gamemonetize.co/abcdefg8/?next=x",
        "https://html5.gamemonetize.co.evil.test/abcd1234",
        "file:///c:/test",
        "https://other.test/abcd1234/",
    ] {
        assert!(!allowed(url, false));
    }
    assert!(allowed(COOLMATH, true));
    assert!(allowed("https://m.coolmath4kids.com/a", true));
    for bad in [
        "https://coolmathgames.com@other.net/",
        "http://coolmathgames.com/",
        "https://fakecoolmathgames.com/",
        "https://coolmath.com.test/",
    ] {
        assert!(!allowed(bad, true));
    }
    assert!(ad_url("https://sub.doubleclick.net/ad"));
    assert!(ad_url("wss://a.b.adsrvr.org/"));
    assert!(!ad_url("https://notdoubleclick.net/"));
    assert!(!ad_url("https://example.org/?doubleclick.net"));
}

#[test]
fn filter_and_normalize() {
    let row = json!({"title":"  &lt;b&gt;A&amp;amp;B&lt;/b&gt;  &#x2605; ","url":"https://html5.gamemonetize.co/abc12345","thumb":"https://img.gamemonetize.com/a.jpg","tags":"Jump, Sprint","width":"1200","height":9999,"category":"Arcade"});
    let mut rows = vec![row.clone()];
    for (key, value) in [
        ("title", "Match the Cards"),
        ("title", "Pinocchio"),
        ("tags", "memory-card"),
        ("url", "javascript:x"),
        ("thumb", "https://other.test/x"),
        ("thumb", "https://img.gamemonetize.com/a/../x"),
    ] {
        let mut bad = row.clone();
        bad[key] = json!(value);
        rows.push(bad);
    }
    let mut adult = row;
    adult["tags"] = json!("18+");
    rows.push(adult);
    let bytes = serde_json::to_vec(&rows).unwrap();
    let games = parse(&bytes, false).unwrap();
    assert_eq!(games.len(), 2);
    assert_eq!(games[0].title, "A&B ★");
    assert_eq!(games[0].size, [1200, 600]);
    assert!(games[0].matches("SpRinT", false));
    assert!(games[0].matches("arcade", false));
    assert!(!games[1].matches("", false));
    assert!(games[1].matches("", true));
    assert!(parse(&bytes, true).unwrap().iter().all(|g| g.adult));
    assert!(parse(b"not JSON", false).is_err());
}

#[test]
#[ignore = "opens two real WebView2 windows in sequence and needs internet access"]
fn live_player() {
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
        sync::mpsc,
        time::{Duration, Instant},
    };
    let games = parse(include_bytes!("../src/web_games/featured.json"), false).unwrap();
    for url in [games[0].url.as_str(), COOLMATH] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_zanes-utilities"))
            .arg("--web-player")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let output = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if line.starts_with("navigation ") || line.starts_with("WebView2 error") {
                    let _ = tx.send(line);
                }
            }
        });
        let profile = std::env::temp_dir().join(format!("zu-web-test-{:016x}", getrandom::u64().unwrap()));
        let filters = profile.join("FMHY");
        std::fs::create_dir_all(&filters).unwrap();
        let mut set = adblock::FilterSet::new(false);
        set.add_filter_list("||example.org/test-banner.js$script\ncoolmathgames.com##.test-sponsor".into(), Default::default());
        std::fs::write(filters.join(zanes_utilities::fmhy::CACHE), adblock::Engine::new_with_filter_set(set).serialize()).unwrap();
        let launch =
            json!({"profile":profile,"filters":filters,"url":url,"title":"Web games test","how":"","block_ads":true,"size":[900,600]});
        writeln!(child.stdin.as_mut().unwrap(), "{launch}").unwrap();
        let result = rx.recv_timeout(Duration::from_secs(45));
        drop(child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(8);
        while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let clean = child.try_wait().unwrap().is_some_and(|s| s.success());
        let _ = child.kill();
        let _ = child.wait();
        assert!(profile.join("EBWebView").is_dir(), "Player ignored its isolated profile");
        for _ in 0..30 {
            if std::fs::remove_dir_all(&profile).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(result.as_ref().is_ok_and(|line| line.starts_with("navigation true 2")), "{url} {result:?}");
        assert!(clean, "Player did not close after parent disconnected");
    }
}
