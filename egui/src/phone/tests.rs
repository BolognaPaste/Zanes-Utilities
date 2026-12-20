use super::*;

#[test]
fn list_requires_header_and_valid_serials() {
    assert!(parse_devices(b"adb error\nabc device").is_err());
    let data = b"daemon starting\nList of devices attached\r\n\
       123_45 device usb:1-4 product:pixel model:Pixel_8 transport_id:1\r\n\
       ABD unauthorized\nother offline\n\
       192.0.2.8:5555 device model:Test\n\
       a&b device\n--bad device\n123_45 offline\n";
    let mut phones = parse_devices(data).unwrap();
    assert_eq!(phones.len(), 4);
    assert!(phones[0].ready());
    assert_eq!(phones[0].name(), "Pixel 8");
    phones[0].metadata(b"Google\r\nPixel 8\r\n14\r\n");
    assert_eq!(phones[0].name(), "Google Pixel 8");
    assert_eq!(phones[0].details(), "Android 14  ·  USB  ·  123_45");
    assert!(!phones[1].ready());
    assert!(phones[1].help().contains("allow"));
    assert!(phones[2].help().contains("Offline"));
    assert!(phones[3].details().contains("Network"));
}

#[test]
fn offline_and_unapproved_devices_never_get_commands() {
    let tools = Tools { scrcpy: "unavailable".into(), adb: "unavailable".into() };
    for d in parse_devices(b"List of devices attached\none unauthorized\ntwo offline\nthree recovery").unwrap() {
        assert!(tools.target(&d).is_err());
        assert_eq!(tools.action(&d, Action::Key(Key::Power), &Cancel::default()), Err(d.help()));
    }
    let device = parse_devices(b"List of devices attached\nphone device").unwrap().pop().unwrap();
    let cmd = tools.target(&device).unwrap();
    assert!(cmd.get_args().eq(["-s", "phone"]));
    let token = Cancel::default();
    token.stop();
    assert_eq!(tools.action(&device, Action::Key(Key::Home), &token), Err("Cancelled.".to_owned()));
    assert!(tools.action(&device, Action::Install("other.txt".into()), &token).unwrap_err().contains("APK"));
}

#[test]
fn matching_adb_wins_and_captures_never_overwrite() {
    let root = env::temp_dir().join(format!("zu-phone-{}", crate::store::random_hex(8).unwrap()));
    let sibling = root.join("scrcpy");
    fs::create_dir_all(&sibling).unwrap();
    let dirs = [root.clone(), sibling.clone()];
    fs::write(root.join("adb.exe"), []).unwrap();
    assert!(Tools::locate(&dirs).is_none());
    fs::write(sibling.join("scrcpy.exe"), []).unwrap();
    assert_eq!(Tools::locate(&dirs).unwrap().adb, root.join("adb.exe"));
    fs::write(sibling.join("adb.exe"), []).unwrap();
    assert_eq!(Tools::locate(&dirs).unwrap().adb, sibling.join("adb.exe"));
    let path = root.join("capture.png");
    assert!(save_png(b"invalid", &path).is_err());
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(1, 1).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();
    assert!(save_png(&png[..png.len() - 1], &path).is_err());
    assert!(!path.exists());
    save_png(&png, &path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), png);
    assert!(save_png(&png, &path).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn process_runner_handles_output_limits_status_and_timeouts() {
    // The Rust test executable acts as a harmless stand-in. No adb server or connected phone is involved.
    let bin = env::current_exe().unwrap();
    let token = Cancel::default();
    let out = run(command(&bin).args(["--list", "phone::tests::list_requires_header"]), 10, 65536, &token).unwrap();
    assert!(String::from_utf8_lossy(&out).contains("list_requires_header"));
    assert!(run(command(&bin).arg("--list"), 10, 8, &token).is_err());
    assert!(run(command(&bin).arg("--invalid-test-argument"), 10, 65536, &token).is_err());
    assert!(run(command(&bin).arg("--list"), 0, 65536, &token).unwrap_err().contains("timed out"));
}
