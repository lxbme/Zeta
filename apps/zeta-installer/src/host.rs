//! Setup invokes --prepare and uninstall invokes --uninstall. Login runs with
//! the user's token and never load binaries from the downloads directory.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod machine;
#[cfg(windows)]
fn main() {
    use std::{env, path::PathBuf, process::exit};
    use zeta_installer::windows::*;
    let args: Vec<_> = env::args().skip(1).collect();
    if let [mode, folder, sid] = &args[..]
        && mode == "--prepare"
    {
        let dir = PathBuf::from(folder);
        if machine::prepare(&dir, sid).is_err() {
            exit(10);
        }
        if !processes(&dir.join("zeta-gui.exe")).is_ok_and(|p| p.is_empty())
            || stop_daemon(&dir).is_err()
        {
            exit(11);
        }
        return;
    }
    let dir = env::current_exe().unwrap().parent().unwrap().to_owned();
    if installed_dir().as_deref() != Some(&dir) {
        exit(1);
    }
    match args.first().map(String::as_str) {
        Some("--start") | Some("--control") => {
            if start_daemon(&dir).is_err() {
                exit(2);
            }
            if args[0] == "--control" && launch(&dir, "zeta-gui.exe").is_err() {
                exit(3);
            }
        }
        Some("--uninstall") => {
            if !processes(&dir.join("zeta-gui.exe")).is_ok_and(|p| p.is_empty())
                || stop_daemon(&dir).is_err()
            {
                exit(11);
            }
            let _ = enable_profile(false);
            let _ = set_login(&dir, false);
            let _ = set_shortcut(&dir, false);
            // Never recurse into a user's downloads or touch personal data.
            let assets = dir.join("assets");
            if let Ok(sid) = zeta_types::config::current_user_sid() {
                let _ = std::fs::remove_dir(assets.join(sid));
                let _ = std::fs::remove_dir(assets);
            }
        }
        _ => exit(1),
    }
}

#[cfg(not(windows))]
fn main() {}
