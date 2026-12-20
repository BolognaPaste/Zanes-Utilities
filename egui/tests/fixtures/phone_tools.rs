use std::{env, thread, time::Duration};
fn main() {
    let a = env::args().skip(1).collect::<Vec<_>>();
    if a[0] == "--version" {
        println!("scrcpy 3.2");
        return;
    }
    if a[0] == "devices" {
        assert_eq!(a[1], "-l");
        println!("List of devices attached\nsample_1 device usb:1-2 model:My_Phone\nsample_2 unauthorized");
        return;
    }
    assert_eq!(&a[..2], ["-s", "sample_1"]);
    match a[2].as_str() {
        "shell" if a[3].starts_with("getprop") => println!("Maker\nMy Phone\n15"),
        "shell" if a[3] == "input" => assert_eq!(&a[4..], ["keyevent", "3"]),
        "shell" => assert_eq!(&a[3..], ["cmd", "statusbar", "expand-notifications"]),
        "install" => {
            assert_eq!(a[3], "-r");
            assert!(a[4].ends_with("test app.apk"));
            println!("Success")
        }
        "--window-title=Maker My Phone" => {
            assert!(env::var("ADB").unwrap().ends_with("adb.exe"));
            assert!(a.contains(&"--max-fps=60".to_string()));
            eprintln!("mock screen open");
            thread::sleep(Duration::from_millis(600))
        }
        _ => panic!("unexpected args {:?}", a),
    }
}
