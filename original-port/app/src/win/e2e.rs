//! Build-time verification scenario inside this application's own UI/controller.
//! No user desktop capture and no external UI driver. Release builds omit this module.
use super::dialog;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::Duration,
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};
static STATE: OnceLock<Option<Mutex<State>>> = OnceLock::new();
struct State {
    dir: PathBuf,
    bad: bool,
    done: bool,
    result: Value,
}
fn state() -> Option<&'static Mutex<State>> {
    STATE.get_or_init(||{let a:Vec<String>=std::env::args().collect();let i=a.iter().position(|s|s=="--verify-ui"||s=="--verify-ui-bad")?;let dir=PathBuf::from(a.get(i+1)?);let _=std::fs::create_dir_all(&dir);let _=std::fs::write(dir.join("started.json"),"{\"os\":\"windows\",\"started\":true}");Some(Mutex::new(State{dir,bad:a[i]=="--verify-ui-bad",done:false,result:json!({"os":"windows","kind":"application-internal GUI/transport verification","realMacLogin":false})}))}).as_ref()
}
pub fn active() -> bool {
    state().is_some()
}
pub fn directory() -> Option<PathBuf> {
    state().map(|s| s.lock().unwrap().dir.clone())
}
pub fn note(k: &str, v: Value) {
    if let Some(s) = state() {
        let mut s = s.lock().unwrap();
        s.result[k] = v;
    }
}
pub fn finish(passed: bool) {
    if let Some(s) = state() {
        let mut s = s.lock().unwrap();
        s.done = true;
        s.result["passed"] = json!(passed);
        let _ = std::fs::write(
            s.dir.join("result.json"),
            serde_json::to_vec_pretty(&s.result).unwrap(),
        );
    }
}
pub fn watchdog() {
    if !active() {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        if let Some(s) = state() {
            let s = s.lock().unwrap();
            if !s.done {
                let mut r = s.result.clone();
                r["passed"] = json!(false);
                r["timeout"] = json!(true);
                let _ = std::fs::write(
                    s.dir.join("result.json"),
                    serde_json::to_vec_pretty(&r).unwrap(),
                );
                std::process::exit(2);
            }
        }
    });
}
pub unsafe fn seed_connection(dlg: HWND) {
    if !active() {
        return;
    }
    dialog::set_text(dlg, 101, "127.0.0.1:15999");
    dialog::set_text(dlg, 102, "tester");
    let bad = state().unwrap().lock().unwrap().bad;
    dialog::set_text(
        dlg,
        103,
        if bad {
            "wrong-fixture-value"
        } else {
            "correct horse"
        },
    );
    dialog::set_checked(dlg, 104, false);
    note(
        "connectionDialogCreated",
        json!(
            !GetDlgItem(dlg, 101).is_null()
                && !GetDlgItem(dlg, 102).is_null()
                && !GetDlgItem(dlg, 103).is_null()
        ),
    );
}
pub fn connect_error(message: &str) -> bool {
    if !active() {
        return false;
    }
    let bad = state().unwrap().lock().unwrap().bad;
    note("authenticationRejected", json!(message.contains("인증")));
    finish(bad && message.contains("인증"));
    true
}
pub fn image_path(name: &str) -> PathBuf {
    directory().unwrap().join(name)
}
