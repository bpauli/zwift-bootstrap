//! Tests of the `zwift-bootstrap` binary against the fake CDN.
//!
//! A separate test binary from tests/sync.rs on purpose: a fork copies every fd of the
//! test process until exec, including the flock fds of syncs running in other test
//! threads, so spawning the binary next to in-process syncs makes their locks flaky.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::*;

/// The binary with its staging dir under `dirs.staging` (XDG_CACHE_HOME/zwift/downloads).
/// `args[0]` is the subcommand; `--dir` goes right after it.
fn binary(dirs: &Dirs, args: &[&str]) -> Command {
    binary_at(Path::new(env!("CARGO_BIN_EXE_zwift-bootstrap")), dirs, args)
}

fn binary_at(exe: &Path, dirs: &Dirs, args: &[&str]) -> Command {
    let mut command = account_at(exe, dirs, &args[..1]);
    command.arg("--dir").arg(&dirs.install).args(&args[1..]);
    command
}

/// No test reaches a real Wine prefix: `HOME`, `XDG_DATA_HOME` and `WINEPREFIX` are below the
/// temp dir, also for a test that removes one of them.
fn account_at(exe: &Path, dirs: &Dirs, args: &[&str]) -> Command {
    let mut command = Command::new(exe);
    command
        .args(args)
        .env("HOME", dirs.root.path().join("home"))
        .env("XDG_DATA_HOME", dirs.root.path().join("data"))
        .env("WINEPREFIX", prefix(dirs))
        .env_remove("WINE_D3D_CONFIG")
        .env("XDG_CACHE_HOME", dirs.root.path().join("cache"))
        .env("XDG_RUNTIME_DIR", dirs.root.path())
        .env("XDG_STATE_HOME", dirs.root.path().join("state"))
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null());
    command
}

fn binary_dirs() -> Dirs {
    let dirs = dirs();
    let staging = dirs.root.path().join("cache/zwift/downloads");
    Dirs { staging, ..dirs }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn killed_binary_resumes_on_rerun() {
    let slow = vec![7u8; 256 * 1024];
    let files: &[(&str, &[u8])] = &[("a_slow.bin", &slow), ("b.bin", b"bee"), (r"c\c.bin", b"sea")];
    let cdn = FakeCdn::start(Release { version: "1.0.1", files });
    cdn.fault("a_slow.bin", Fault::Slow);
    let dirs = binary_dirs();
    let mut child = binary(&dirs, &["install", "--jobs", "2", "--base-url", &cdn.base_url])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let staged = dirs.staging.join("files");
    let deadline = Instant::now() + Duration::from_secs(20);
    let slow_started = || cdn.requests.lock().unwrap().iter().any(|r| r.ends_with("a_slow.bin"));
    while !(staged.join("b.bin").exists() && staged.join("c/c.bin").exists() && slow_started()) {
        assert!(Instant::now() < deadline, "the first run never staged the fast files");
        thread::sleep(Duration::from_millis(5));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!staged.join("a_slow.bin").exists(), "killed before the slow file finished");
    assert!(!dirs.install.join("Zwift_ver_cur.xml").exists());

    cdn.clear_faults();
    cdn.take_requests();
    let output = binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(stdout(&output).starts_with("installed 1.0.1: 1 downloaded"), "{}", stdout(&output));
    let published = cdn.published();
    let folder = published.manifest_name.trim_end_matches("_manifest.xml");
    assert_eq!(cdn.take_requests(), [format!("{ROOT}Zwift_ver_cur.xml"), format!("{ROOT}{folder}/a_slow.bin")]);
    assert_installed(&dirs, &published);
}

#[test]
fn check_command_prints_versions_and_plan() {
    let cdn = FakeCdn::start(A);
    let dirs = binary_dirs();
    let output = binary(&dirs, &["check", "--base-url", &cdn.base_url]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), "local none, server 1.0.1 (update available)\nfetch 5 files (54 B), delete 0 files\n");

    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    let output = binary(&dirs, &["check", "--base-url", &cdn.base_url]).output().unwrap();
    assert_eq!(stdout(&output), "local 1.0.1, server 1.0.1 (up to date)\n");
}

#[test]
fn verify_command_exits_non_zero_on_problems() {
    let cdn = FakeCdn::start(A);
    let dirs = binary_dirs();
    let ok = binary(&dirs, &["verify"]).output().unwrap();
    assert_eq!(ok.status.code(), Some(2), "no install is an error");

    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    let ok = binary(&dirs, &["verify"]).output().unwrap();
    assert_eq!((ok.status.code(), stdout(&ok)), (Some(0), "5 files checked, 0 problems\n".to_owned()));

    fs::remove_file(dirs.install.join("unchanged.dll")).unwrap();
    let bad = binary(&dirs, &["verify"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert_eq!(stdout(&bad), "unchanged.dll: missing\n5 files checked, 1 problems\n");
}

/// A `$WINE` that answers `--version` like Wine 11.20. Else it prints the program it was asked
/// to run and the first two bytes of that program, then runs the rest of its arguments with
/// `sh`.
fn fake_wine(dirs: &Dirs) -> PathBuf {
    fake_wine_version(dirs, "wine-11.20 (Staging)")
}

fn fake_wine_version(dirs: &Dirs, version: &str) -> PathBuf {
    let path = dirs.root.path().join("wine");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{version}'; exit; fi\n\
         printf '%s %s\\n' \"$1\" \"$(head -c 2 \"$1\")\"\nshift\nexec sh \"$@\"\n"
    );
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn prefix(dirs: &Dirs) -> PathBuf {
    dirs.root.path().join("prefix")
}

/// The first line that `fake_wine` prints when `launch` runs the game through the stub.
fn stub_line(dirs: &Dirs) -> String {
    format!("{} MZ\n", dirs.install.join(".zwift-bootstrap/ZwiftLauncher.exe").display())
}

#[test]
fn launch_runs_the_game_through_a_launcher_stub_in_the_install_dir() {
    let script: &[u8] = b"printf '%s\\n' \"$PWD\" \"$WINEPREFIX\" \"$@\"\n";
    let cdn = FakeCdn::start(Release { version: "1.0.1", files: &[("ZwiftApp.exe", script)] });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    let data_home = dirs.root.path().join("data");
    let output = binary(&dirs, &["launch", "--", "--extra", "two words"])
        .env("WINE", fake_wine(&dirs))
        .env("XDG_DATA_HOME", &data_home)
        .env_remove("WINEPREFIX")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let install = fs::canonicalize(&dirs.install).unwrap();
    assert_eq!(
        stdout(&output),
        format!(
            "{}{}\n{}\n--launcher_version=1.2.0\n--extra\ntwo words\n",
            stub_line(&dirs),
            install.display(),
            data_home.join("zwift-wine").display()
        )
    );
}

#[test]
fn launch_writes_the_shims_and_verify_accepts_the_replaced_game_files() {
    let script: &[u8] = b"head -c 2 libusb0.dll; head -c 2 BleWin10Lib.dll; head -c 2 BleWin10Lib_fallback.dll; \
        printf '\\n%s\\n' \"$ZWIFT_BLE_SOCKET\"\n";
    let files: &[(&str, &[u8])] =
        &[("ZwiftApp.exe", script), ("BleWin10Lib_fallback.dll", b"original"), ("BleWin10Lib.dll", b"original")];
    let cdn = FakeCdn::start(Release { version: "1.0.1", files });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    fs::write(dirs.install.join("libusb0.dll"), b"stale").unwrap();
    let output = binary(&dirs, &["launch"]).env("WINE", fake_wine(&dirs)).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let socket = dirs.root.path().join("zwift-bootstrap-ble.sock");
    assert_eq!(stdout(&output), format!("{}MZMZMZ\n{}\n", stub_line(&dirs), socket.display()));
    let contains = |file: &str, text: &str| {
        let bytes = fs::read(dirs.install.join(file)).unwrap();
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    };
    for export in ["usb_open", "usb_reap_async_nocancel", "usb_bulk_write"] {
        assert!(contains("libusb0.dll", export), "{export}");
    }
    for export in ["BLEStartScanning", "BLEPairToDevice", "BLEWriteToDevice", "BLESetProcessBLEResponse"] {
        assert!(contains("BleWin10Lib_fallback.dll", export), "{export}");
    }
    let ble = |name: &str| fs::read(dirs.install.join(name)).unwrap();
    assert_eq!(ble("BleWin10Lib.dll"), ble("BleWin10Lib_fallback.dll"));

    let output = binary(&dirs, &["verify"]).output().unwrap();
    assert_eq!(stdout(&output), "3 files checked, 0 problems\n", "a shim is not a problem");
    fs::write(dirs.install.join("BleWin10Lib.dll"), b"tampered").unwrap();
    let report = stdout(&binary(&dirs, &["verify"]).output().unwrap());
    assert!(report.starts_with("BleWin10Lib.dll: crc ") && report.ends_with("\n3 files checked, 1 problems\n"), "{report}");
}

#[test]
fn launch_without_the_ble_helper_next_to_the_binary_starts_the_game_without_bluetooth_le() {
    let script: &[u8] = b"printf '%s\\n' \"$ZWIFT_BLE_SOCKET\"\n";
    let cdn = FakeCdn::start(Release { version: "1.0.1", files: &[("ZwiftApp.exe", script)] });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    let alone = Alone::new();
    let output = binary_at(&alone.exe, &dirs, &["launch"]).env("WINE", fake_wine(&dirs)).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), format!("{}\n", stub_line(&dirs)), "the game gets no socket");
    let helper = alone.exe.with_file_name("zwift-bootstrap-ble");
    assert!(stderr(&output).contains(&format!("cannot start {}", helper.display())), "{}", stderr(&output));
}

fn ble_helper(socket: &Path, parent: u32) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_zwift-bootstrap-ble"));
    command.arg(socket).arg(format!("--parent={parent}")).stdin(Stdio::null()).stdout(Stdio::null());
    command
}

#[test]
fn ble_helper_says_why_it_stops_when_its_parent_is_gone() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let socket = dir.path().join("ble.sock");
    let output = ble_helper(&socket, 1).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        stderr(&output).contains("ble-bridge: process 1 is no longer the parent of the helper, so the helper stops"),
        "{}",
        stderr(&output)
    );
    assert!(!socket.exists());
}

#[test]
fn ble_helper_says_where_it_listens_and_prefixes_its_errors() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let socket = dir.path().join("ble.sock");
    let mut helper = ble_helper(&socket, std::process::id()).stderr(Stdio::piped()).spawn().unwrap();
    let lines = std::io::BufRead::lines(std::io::BufReader::new(helper.stderr.take().unwrap()));
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || lines.map_while(Result::ok).for_each(|line| drop(tx.send(line))));
    let listening = format!("ble-bridge: listening on {}", socket.display());
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    while !seen.contains(&listening) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(line) => seen.push(line),
            Err(_) => break,
        }
    }
    let busy = ble_helper(&socket, std::process::id()).output().unwrap();
    helper.kill().unwrap();
    helper.wait().unwrap();
    assert!(seen.contains(&listening), "{seen:?}");
    assert!(seen.iter().all(|line| line.starts_with("ble-bridge: ")), "{seen:?}");
    assert_eq!(busy.status.code(), Some(2), "{busy:?}");
    let busy_stderr = stderr(&busy);
    assert!(busy_stderr.ends_with(&format!("ble-bridge: another bridge serves {}\n", socket.display())), "{busy_stderr}");
}

#[test]
fn launch_keeps_a_wineprefix_from_the_environment() {
    let script: &[u8] = b"printf '%s\\n' \"$WINEPREFIX\"\n";
    let cdn = FakeCdn::start(Release { version: "1.0.1", files: &[("ZwiftApp.exe", script)] });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    let mine = dirs.root.path().join("my-prefix");
    let output = binary(&dirs, &["launch"]).env("WINE", fake_wine(&dirs)).env("WINEPREFIX", &mine).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), format!("{}{}\n", stub_line(&dirs), mine.display()));
}

#[test]
fn install_window_without_a_display_installs_in_text_mode() {
    let cdn = FakeCdn::start(A);
    let plain = binary(&binary_dirs(), &["install", "--base-url", &cdn.base_url]).output().unwrap();
    let dirs = binary_dirs();
    let output = binary(&dirs, &["install", "--window", "--base-url", &cdn.base_url])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), stdout(&plain));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.matches("warning: cannot open the progress window (").count(), 1, "{stderr}");
    assert_installed(&dirs, &cdn.published());
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn graphics_command_sets_and_shows_the_setting() {
    let dirs = binary_dirs();
    let show = || stdout(&binary(&dirs, &["graphics"]).output().unwrap());
    assert_eq!(show(), "auto\n", "no setting is auto");
    assert!(binary(&dirs, &["graphics", "ultra"]).output().unwrap().status.success());
    assert_eq!(show(), "ultra\n");
    let bad = binary(&dirs, &["graphics", "fast"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert_eq!(show(), "ultra\n", "an unknown word changes nothing");
    assert!(binary(&dirs, &["graphics", "auto"]).output().unwrap().status.success());
    assert_eq!(show(), "auto\n");

    let file = dirs.install.join(".zwift-bootstrap/graphics");
    fs::write(&file, "fast\n").unwrap();
    let bad = binary(&dirs, &["graphics"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(stderr(&bad).contains(&file.display().to_string()), "{}", stderr(&bad));
}

const PROFILE_FILES: [&str; 4] =
    ["data/configs/basic.txt", "data/configs/medium.txt", "data/configs/high.txt", "data/configs/ultra.txt"];

fn install_with_profiles(contents: [&'static [u8]; 4]) -> (FakeCdn, Dirs) {
    let files: Vec<(&str, &[u8])> = std::iter::once(("ZwiftApp.exe", &b"true\n"[..]))
        .chain(PROFILE_FILES.iter().copied().zip(contents))
        .collect();
    let cdn = FakeCdn::start(Release { version: "1.0.1", files: &files });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    (cdn, dirs)
}

const ORIGINALS: [&[u8]; 4] = [
    b"res 1024x576(0x)\nset gSSAO=0\n",
    b"res 1280x720(0x)\n",
    b"set gSSAO=1\n",
    b"res 1920x1080(0x)\nsres 2048x2048\n",
];

fn profile_files(dirs: &Dirs) -> Vec<Vec<u8>> {
    PROFILE_FILES.iter().map(|file| fs::read(dirs.install.join(file)).unwrap()).collect()
}

fn launch_graphics_line(dirs: &Dirs) -> String {
    let output = binary(dirs, &["launch"]).env("WINE", fake_wine(dirs)).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stderr = stderr(&output);
    let lines: Vec<&str> = stderr.lines().filter(|line| line.starts_with("graphics: ")).collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    lines[0].to_owned()
}

#[test]
fn launch_writes_the_set_profile_into_all_four_profile_files_and_verify_accepts_them() {
    let (_cdn, dirs) = install_with_profiles(ORIGINALS);
    binary(&dirs, &["graphics", "high"]).output().unwrap();
    assert_eq!(launch_graphics_line(&dirs), "graphics: high (set with zwift-bootstrap graphics)");
    assert_eq!(profile_files(&dirs), [ORIGINALS[2]; 4]);

    let report = binary(&dirs, &["verify"]).output().unwrap();
    assert_eq!(stdout(&report), "5 files checked, 0 problems\n", "a swapped profile file is not a problem");
    fs::write(dirs.install.join(PROFILE_FILES[0]), b"tampered").unwrap();
    let report = stdout(&binary(&dirs, &["verify"]).output().unwrap());
    let tampered = report.starts_with("data/configs/basic.txt: length 8, ");
    assert!(tampered && report.ends_with("\n5 files checked, 1 problems\n"), "{report}");

    binary(&dirs, &["graphics", "ultra"]).output().unwrap();
    assert_eq!(launch_graphics_line(&dirs), "graphics: ultra (set with zwift-bootstrap graphics)");
    assert_eq!(profile_files(&dirs), [ORIGINALS[3]; 4], "the originals outlive the swap");
}

#[test]
fn launch_without_an_original_of_the_profile_leaves_the_choice_to_the_game() {
    let (_cdn, dirs) = install_with_profiles(ORIGINALS);
    fs::write(dirs.install.join(PROFILE_FILES[3]), b"mine").unwrap();
    binary(&dirs, &["graphics", "ultra"]).output().unwrap();
    assert_eq!(launch_graphics_line(&dirs), "graphics: game default (no original copy of data/configs/ultra.txt)");
    assert_eq!(profile_files(&dirs), [ORIGINALS[0], ORIGINALS[1], ORIGINALS[2], b"mine"]);

    binary(&dirs, &["graphics", "high"]).output().unwrap();
    launch_graphics_line(&dirs);
    assert_eq!(profile_files(&dirs), [ORIGINALS[2]; 4]);

    binary(&dirs, &["graphics", "ultra"]).output().unwrap();
    assert_eq!(launch_graphics_line(&dirs), "graphics: game default (no original copy of data/configs/ultra.txt)");
    let restored = [ORIGINALS[0], ORIGINALS[1], ORIGINALS[2], ORIGINALS[2]];
    assert_eq!(profile_files(&dirs), restored, "the game default restores the originals it has");
}

#[test]
fn launch_after_an_update_writes_the_new_original_of_the_profile() {
    let (cdn, dirs) = install_with_profiles(ORIGINALS);
    binary(&dirs, &["graphics", "ultra"]).output().unwrap();
    launch_graphics_line(&dirs);
    let new_ultra: &[u8] = b"res 2560x1440(0x)\n";
    let files: Vec<(&str, &[u8])> = std::iter::once(("ZwiftApp.exe", &b"true\n"[..]))
        .chain(PROFILE_FILES.iter().copied().zip([ORIGINALS[0], ORIGINALS[1], ORIGINALS[2], new_ultra]))
        .collect();
    cdn.publish(Release { version: "1.0.2", files: &files });
    let update = binary(&dirs, &["update", "--base-url", &cdn.base_url]).output().unwrap();
    assert!(update.status.success(), "{update:?}");
    binary(&dirs, &["graphics", "high"]).output().unwrap();
    launch_graphics_line(&dirs);
    binary(&dirs, &["graphics", "ultra"]).output().unwrap();
    launch_graphics_line(&dirs);
    assert_eq!(profile_files(&dirs), [new_ultra; 4], "the copy of ultra.txt is the new original");
}

#[test]
fn launch_with_no_profile_files_leaves_the_choice_to_the_game() {
    let cdn = FakeCdn::start(Release { version: "1.0.1", files: &[("ZwiftApp.exe", b"true\n")] });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    assert_eq!(launch_graphics_line(&dirs), "graphics: game default (no original profile files)");
}

const TOKEN_GAME: &[u8] = b"printf 'token=%s\\n' \"${ZWIFT_BOOTSTRAP_TOKEN-unset}\"\n";

#[test]
fn launch_never_passes_a_token_from_the_callers_environment() {
    let cdn = FakeCdn::start(Release { version: "1.0.1", files: &[("ZwiftApp.exe", TOKEN_GAME)] });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    let output = binary(&dirs, &["launch"])
        .env("WINE", fake_wine(&dirs))
        .env("ZWIFT_BOOTSTRAP_TOKEN", "stale-token-value")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), format!("{}token=unset\n", stub_line(&dirs)));
    assert_no_secret(&output);
}

const RENDERER_GAME: &[u8] = b"printf 'd3d=%s\\n' \"${WINE_D3D_CONFIG-unset}\"\n";

fn installed_renderer_game() -> (FakeCdn, Dirs) {
    let cdn = FakeCdn::start(Release { version: "1.0.1", files: &[("ZwiftApp.exe", RENDERER_GAME)] });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    (cdn, dirs)
}

fn prefs_file_of(dirs: &Dirs, user: &str) -> PathBuf {
    prefix(dirs).join("drive_c/users").join(user).join("Documents/Zwift/prefs.xml")
}

fn prefs_file(dirs: &Dirs) -> PathBuf {
    prefs_file_of(dirs, "rider")
}

/// The shape of a real `prefs.xml`: CRLF, 4-space indent, no XML declaration.
fn prefs(capture: &str) -> Vec<u8> {
    format!(
        "<ZWIFT>\r\n    <CONFIG>\r\n        <EMAIL>rider@example.com</EMAIL>\r\n        \
         <VIDEO_CAPTURE_ENABLED_DEFAULT>1</VIDEO_CAPTURE_ENABLED_DEFAULT>\r\n        \
         <VIDEO_CAPTURE_ENABLED>{capture}</VIDEO_CAPTURE_ENABLED>\r\n    </CONFIG>\r\n</ZWIFT>\r\n"
    )
    .into_bytes()
}

fn launch_output(dirs: &Dirs, wine: &Path) -> Output {
    let output = binary(dirs, &["launch"]).env("WINE", wine).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    output
}

fn video_line(output: &Output) -> String {
    let stderr = stderr(output);
    let lines: Vec<&str> = stderr.lines().filter(|line| line.starts_with("video: ")).collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    lines[0].to_owned()
}

fn inode_and_mtime(path: &Path) -> (u64, std::time::SystemTime) {
    let meta = fs::metadata(path).unwrap();
    (std::os::unix::fs::MetadataExt::ino(&meta), meta.modified().unwrap())
}

#[test]
fn launch_gives_wine_the_vulkan_renderer_and_switches_off_video_capture() {
    let (_cdn, dirs) = installed_renderer_game();
    write(&prefs_file(&dirs), &prefs("1"));
    let output = launch_output(&dirs, &fake_wine(&dirs));
    assert_eq!(stdout(&output), format!("{}d3d=renderer=vulkan\n", stub_line(&dirs)));
    assert_eq!(fs::read(prefs_file(&dirs)).unwrap(), prefs("0"));
    assert_eq!(
        video_line(&output),
        format!(
            "video: Vulkan renderer for the video decoder, Video Screenshots switched off in {}",
            prefs_file(&dirs).display()
        )
    );
}

#[test]
fn a_second_launch_does_not_write_prefs_xml_again() {
    let (_cdn, dirs) = installed_renderer_game();
    write(&prefs_file(&dirs), &prefs("1"));
    launch_output(&dirs, &fake_wine(&dirs));
    let written = inode_and_mtime(&prefs_file(&dirs));
    let output = launch_output(&dirs, &fake_wine(&dirs));
    assert_eq!(inode_and_mtime(&prefs_file(&dirs)), written, "the file is not written again");
    assert_eq!(stdout(&output), format!("{}d3d=renderer=vulkan\n", stub_line(&dirs)));
    assert_eq!(video_line(&output), "video: Vulkan renderer for the video decoder, Video Screenshots off");
}

#[test]
fn launch_keeps_a_renderer_and_the_other_keys_from_the_callers_environment() {
    let (_cdn, dirs) = installed_renderer_game();
    write(&prefs_file(&dirs), &prefs("1"));
    let output = binary(&dirs, &["launch"])
        .env("WINE", fake_wine(&dirs))
        .env("WINE_D3D_CONFIG", "renderer=gl")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), format!("{}d3d=renderer=gl\n", stub_line(&dirs)));
    assert_eq!(fs::read(prefs_file(&dirs)).unwrap(), prefs("0"), "Video Screenshots is off all the same");
    assert_eq!(
        video_line(&output),
        format!(
            "video: renderer from WINE_D3D_CONFIG (renderer=gl), Video Screenshots switched off in {}",
            prefs_file(&dirs).display()
        )
    );

    let output =
        binary(&dirs, &["launch"]).env("WINE", fake_wine(&dirs)).env("WINE_D3D_CONFIG", "csmt=0").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), format!("{}d3d=csmt=0,renderer=vulkan\n", stub_line(&dirs)));
}

#[test]
fn launch_before_the_first_game_start_leaves_the_renderer_alone_and_makes_no_prefs_xml() {
    let (_cdn, dirs) = installed_renderer_game();
    let documents = prefix(&dirs).join("drive_c/users/rider/Documents");
    fs::create_dir_all(&documents).unwrap();
    let output = launch_output(&dirs, &fake_wine(&dirs));
    assert_eq!(stdout(&output), format!("{}d3d=unset\n", stub_line(&dirs)));
    assert_eq!(fs::read_dir(&documents).unwrap().count(), 0, "launch makes no file and no dir");
    assert_eq!(
        video_line(&output),
        format!(
            "video: off at this start (no {}/drive_c/users/*/Documents/Zwift/prefs.xml yet; \
             the game makes it at its first start)",
            prefix(&dirs).display()
        )
    );
}

#[test]
fn launch_with_a_cut_off_prefs_xml_changes_nothing_and_starts_the_game() {
    let (_cdn, dirs) = installed_renderer_game();
    let full = prefs("1");
    let cut_off = &full[..full.len() / 2];
    write(&prefs_file(&dirs), cut_off);
    let output = launch_output(&dirs, &fake_wine(&dirs));
    assert_eq!(stdout(&output), format!("{}d3d=unset\n", stub_line(&dirs)));
    assert_eq!(fs::read(prefs_file(&dirs)).unwrap(), cut_off);
    let line = video_line(&output);
    let expected = format!(
        "video: off (cannot switch off Video Screenshots: {} is not a Zwift settings file: ",
        prefs_file(&dirs).display()
    );
    assert!(line.starts_with(&expected), "{line}");
}

#[test]
fn launch_with_a_wine_before_11_20_keeps_the_default_renderer_and_says_why() {
    let (_cdn, dirs) = installed_renderer_game();
    write(&prefs_file(&dirs), &prefs("1"));
    let output = launch_output(&dirs, &fake_wine_version(&dirs, "wine-11.0 (Staging)"));
    assert_eq!(stdout(&output), format!("{}d3d=unset\n", stub_line(&dirs)));
    assert_eq!(fs::read(prefs_file(&dirs)).unwrap(), prefs("0"));
    assert_eq!(
        video_line(&output),
        format!(
            "video: default renderer (wine-11.0 passes the video check without Vulkan), \
             Video Screenshots switched off in {}",
            prefs_file(&dirs).display()
        )
    );
}

#[test]
fn launch_writes_prefs_xml_through_the_documents_link() {
    let (_cdn, dirs) = installed_renderer_game();
    let home_documents = dirs.root.path().join("home/Documents");
    write(&home_documents.join("Zwift/prefs.xml"), &prefs("1"));
    let link = prefix(&dirs).join("drive_c/users/rider/Documents");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&home_documents, &link).unwrap();
    let output = launch_output(&dirs, &fake_wine(&dirs));
    assert_eq!(stdout(&output), format!("{}d3d=renderer=vulkan\n", stub_line(&dirs)));
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link stays a link");
    assert_eq!(fs::read(home_documents.join("Zwift/prefs.xml")).unwrap(), prefs("0"));
    let names: Vec<_> = fs::read_dir(home_documents.join("Zwift")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["prefs.xml"], "no tmp file stays");
}

#[test]
fn launch_switches_off_video_capture_for_each_user_of_the_prefix_but_public() {
    let (_cdn, dirs) = installed_renderer_game();
    for user in ["rider", "steamuser", "Public"] {
        write(&prefs_file_of(&dirs, user), &prefs("1"));
    }
    let output = launch_output(&dirs, &fake_wine(&dirs));
    assert_eq!(stdout(&output), format!("{}d3d=renderer=vulkan\n", stub_line(&dirs)));
    assert_eq!(fs::read(prefs_file_of(&dirs, "rider")).unwrap(), prefs("0"));
    assert_eq!(fs::read(prefs_file_of(&dirs, "steamuser")).unwrap(), prefs("0"));
    assert_eq!(fs::read(prefs_file_of(&dirs, "Public")).unwrap(), prefs("1"));
    assert_eq!(
        video_line(&output),
        format!(
            "video: Vulkan renderer for the video decoder, Video Screenshots switched off in {}, {}",
            prefs_file_of(&dirs, "rider").display(),
            prefs_file_of(&dirs, "steamuser").display()
        )
    );
}

#[test]
fn launch_without_an_install_prints_no_video_line_and_does_not_write_prefs_xml() {
    let dirs = binary_dirs();
    write(&prefs_file(&dirs), &prefs("1"));
    let before = inode_and_mtime(&prefs_file(&dirs));
    let output = binary(&dirs, &["launch"]).env("WINE", fake_wine(&dirs)).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!stderr(&output).contains("video: "), "{}", stderr(&output));
    assert_eq!(fs::read(prefs_file(&dirs)).unwrap(), prefs("1"));
    assert_eq!(inode_and_mtime(&prefs_file(&dirs)), before);
}

const R1: &str = "refresh-token-1";
const A2: &str = "access-token-2";
const R2: &str = "refresh-token-2";
const C1: &str = "login-code-1";
const SECRETS: [&str; 5] = [R1, A2, R2, C1, "stale-token-value"];

fn assert_no_secret(output: &Output) {
    let ours: Vec<String> = stdout(output).lines().filter(|l| !l.starts_with("token=")).map(str::to_owned).collect();
    let stderr = stderr(output);
    for secret in SECRETS {
        assert!(!stderr.contains(secret), "{secret} on stderr: {stderr}");
        assert!(!ours.iter().any(|line| line.contains(secret)), "{secret} on stdout: {ours:?}");
    }
}

struct Alone {
    _dir: tempfile::TempDir,
    exe: PathBuf,
}

impl Alone {
    fn new() -> Alone {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let exe = dir.path().join("zwift-bootstrap");
        let original = env!("CARGO_BIN_EXE_zwift-bootstrap");
        fs::hard_link(original, &exe).or_else(|_| fs::copy(original, &exe).map(drop)).unwrap();
        Alone { _dir: dir, exe }
    }

    fn with_window(line: &str) -> Alone {
        Alone::with_window_script(&format!("printf '%s\\n' '{line}'\n"))
    }

    /// Like the dynamic loader when WebKitGTK is missing.
    fn with_window_without_webkitgtk() -> Alone {
        Alone::with_window_script("exit 127\n")
    }

    fn with_window_script(answer: &str) -> Alone {
        let alone = Alone::new();
        let script = alone.exe.with_file_name("zwift-bootstrap-login");
        fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.args\"\n{answer}")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        alone
    }

    fn window_args(&self) -> Option<Vec<String>> {
        let text = fs::read_to_string(self.exe.with_file_name("zwift-bootstrap-login.args")).ok()?;
        Some(text.lines().map(str::to_owned).collect())
    }
}

fn session_file(dirs: &Dirs) -> PathBuf {
    dirs.root.path().join("state/zwift-bootstrap/session.json")
}

fn write_session(dirs: &Dirs, refresh_token: &str) {
    write(&session_file(dirs), format!(r#"{{"refresh_token":"{refresh_token}"}}"#).as_bytes());
}

fn read_session(dirs: &Dirs) -> Option<String> {
    fs::read_to_string(session_file(dirs)).ok()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn installed_token_game() -> (FakeCdn, Dirs) {
    let cdn = FakeCdn::start(Release { version: "1.0.1", files: &[("ZwiftApp.exe", TOKEN_GAME)] });
    let dirs = binary_dirs();
    binary(&dirs, &["install", "--base-url", &cdn.base_url]).output().unwrap();
    (cdn, dirs)
}

fn launch_with(alone: &Alone, dirs: &Dirs, auth_url: &str) -> Output {
    let output = binary_at(&alone.exe, dirs, &["launch", "--auth-url", auth_url])
        .env("WINE", fake_wine(dirs))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_no_secret(&output);
    output
}

fn login_line(output: &Output) -> String {
    let stderr = stderr(output);
    let lines: Vec<&str> = stderr.lines().filter(|line| line.starts_with("login: ")).collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    lines[0].to_owned()
}

fn refresh_request(refresh_token: &str) -> KeycloakRequest {
    keycloak_request(
        "token",
        &[("grant_type", "refresh_token"), ("client_id", "Game_Launcher"), ("refresh_token", refresh_token)],
    )
}

fn auth_url(realm: &str) -> String {
    format!(
        "{realm}protocol/openid-connect/auth?client_id=Game_Launcher&redirect_uri=http%3A%2F%2Fzwift%2F&login=true&response_type=code"
    )
}

#[test]
fn launch_refreshes_the_kept_session_and_gives_the_game_the_token_response_verbatim() {
    let (_cdn, dirs) = installed_token_game();
    let keycloak = FakeKeycloak::start();
    keycloak.accept_refresh(R1, spaced_token_body(A2, R2));
    write_session(&dirs, R1);
    let alone = Alone::with_window("closed");
    let output = launch_with(&alone, &dirs, &keycloak.url);
    assert_eq!(stdout(&output), format!("{}token={}\n", stub_line(&dirs), spaced_token_body(A2, R2)));
    assert_eq!(login_line(&output), "login: session refreshed");
    assert_eq!(keycloak.take_requests(), [refresh_request(R1)]);
    assert_eq!(alone.window_args(), None, "no window with a valid session");
    assert_eq!(read_session(&dirs).unwrap(), format!(r#"{{"refresh_token":"{R2}"}}"#));
    assert_eq!(mode(&session_file(&dirs)), 0o600);
    assert_eq!(mode(session_file(&dirs).parent().unwrap()), 0o700);
}

#[test]
fn launch_with_a_refused_session_logs_in_with_the_window() {
    let (_cdn, dirs) = installed_token_game();
    let keycloak = FakeKeycloak::start();
    keycloak.accept_code(C1, spaced_token_body(A2, R2));
    write_session(&dirs, R1);
    let alone = Alone::with_window(&format!("redirect http://zwift/?session_state=s1&iss=x&code={C1}"));
    let output = launch_with(&alone, &dirs, &keycloak.url);
    assert_eq!(stdout(&output), format!("{}token={}\n", stub_line(&dirs), spaced_token_body(A2, R2)));
    assert_eq!(login_line(&output), "login: logged in with the login window");
    let redeem = keycloak_request(
        "token",
        &[
            ("grant_type", "authorization_code"),
            ("client_id", "Game_Launcher"),
            ("code", C1),
            ("redirect_uri", "http://zwift/"),
        ],
    );
    assert_eq!(keycloak.take_requests(), [refresh_request(R1), redeem]);
    assert_eq!(alone.window_args().unwrap(), [auth_url(&keycloak.url), "http://zwift/".to_owned()]);
    assert_eq!(read_session(&dirs).unwrap(), format!(r#"{{"refresh_token":"{R2}"}}"#));
    assert_eq!(mode(&session_file(&dirs)), 0o600);
}

#[test]
fn launch_after_the_window_was_closed_starts_the_game_with_its_login_screen() {
    let (_cdn, dirs) = installed_token_game();
    let keycloak = FakeKeycloak::start();
    write_session(&dirs, R1);
    let alone = Alone::with_window("closed");
    let output = launch_with(&alone, &dirs, &keycloak.url);
    assert_eq!(stdout(&output), format!("{}token=unset\n", stub_line(&dirs)));
    assert_eq!(login_line(&output), "login: game login screen (the login window was closed)");
    assert!(alone.window_args().is_some());
    assert_eq!(keycloak.take_requests(), [refresh_request(R1)]);
    assert_eq!(read_session(&dirs), None, "the refused session is gone");
}

#[test]
fn launch_keeps_the_session_and_opens_no_window_when_the_login_server_does_not_answer() {
    let (_cdn, dirs) = installed_token_game();
    let failing = FakeKeycloak::start();
    failing.fail_token(503);
    for url in [closed_url(), failing.url.clone()] {
        write_session(&dirs, R1);
        let alone = Alone::with_window("closed");
        let output = launch_with(&alone, &dirs, &url);
        assert_eq!(stdout(&output), format!("{}token=unset\n", stub_line(&dirs)), "{url}");
        let line = login_line(&output);
        assert!(line.starts_with("login: game login screen (cannot reach the Zwift login server"), "{line}");
        assert_eq!(alone.window_args(), None, "{url}: the login page cannot load either");
        assert_eq!(read_session(&dirs).unwrap(), format!(r#"{{"refresh_token":"{R1}"}}"#), "{url}");
    }
    assert_eq!(failing.take_requests(), [refresh_request(R1)]);
}

#[test]
fn launch_without_a_working_login_window_starts_the_game_with_its_login_screen() {
    let (_cdn, dirs) = installed_token_game();
    let keycloak = FakeKeycloak::start();
    for alone in [Alone::new(), Alone::with_window_without_webkitgtk()] {
        let output = launch_with(&alone, &dirs, &keycloak.url);
        assert_eq!(stdout(&output), format!("{}token=unset\n", stub_line(&dirs)));
        let line = login_line(&output);
        assert!(line.starts_with("login: game login screen (the login window did not start: "), "{line}");
        assert!(line.contains("WebKitGTK 4.1"), "{line}");
    }
}

#[test]
fn launch_after_an_error_redirect_redeems_no_code() {
    let (_cdn, dirs) = installed_token_game();
    let keycloak = FakeKeycloak::start();
    let alone = Alone::with_window("redirect http://zwift/?error=access_denied&error_description=No%20access");
    let output = launch_with(&alone, &dirs, &keycloak.url);
    assert_eq!(stdout(&output), format!("{}token=unset\n", stub_line(&dirs)));
    assert_eq!(
        login_line(&output),
        "login: game login screen (the Zwift login server refused the login: access_denied, No access)"
    );
    assert_eq!(keycloak.take_requests(), []);
    assert_eq!(read_session(&dirs), None);
}

#[test]
fn launch_without_an_install_opens_no_login_window() {
    let dirs = binary_dirs();
    let keycloak = FakeKeycloak::start();
    let alone = Alone::with_window("closed");
    let output = binary_at(&alone.exe, &dirs, &["launch", "--auth-url", &keycloak.url]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("run `install` first"), "{}", stderr(&output));
    assert_eq!(alone.window_args(), None);
}

#[test]
fn login_command_logs_in_without_a_game_start() {
    let dirs = binary_dirs();
    let keycloak = FakeKeycloak::start();
    keycloak.accept_code(C1, spaced_token_body(A2, R2));
    let alone = Alone::with_window(&format!("redirect http://zwift/?code={C1}"));
    let output = account_at(&alone.exe, &dirs, &["login", "--auth-url", &keycloak.url]).output().unwrap();
    assert_no_secret(&output);
    assert_eq!((output.status.code(), stdout(&output)), (Some(0), "logged in\n".to_owned()));
    assert_eq!(read_session(&dirs).unwrap(), format!(r#"{{"refresh_token":"{R2}"}}"#));

    keycloak.accept_refresh(R2, spaced_token_body(A2, R2));
    let output = account_at(&alone.exe, &dirs, &["login", "--auth-url", &keycloak.url]).output().unwrap();
    assert_no_secret(&output);
    assert_eq!((output.status.code(), stdout(&output)), (Some(0), "logged in (session refreshed)\n".to_owned()));

    let closed = Alone::with_window("closed");
    let output = account_at(&closed.exe, &binary_dirs(), &["login", "--auth-url", &keycloak.url]).output().unwrap();
    assert_no_secret(&output);
    assert_eq!(
        (output.status.code(), stdout(&output)),
        (Some(1), "not logged in (the login window was closed)\n".to_owned())
    );
}

#[test]
fn logout_ends_the_session_at_the_login_server_then_deletes_it() {
    let dirs = binary_dirs();
    let keycloak = FakeKeycloak::start();
    keycloak.accept_refresh(R1, spaced_token_body(A2, R2));
    write_session(&dirs, R1);
    let logout = |url: &str| {
        let output = account_at(Path::new(env!("CARGO_BIN_EXE_zwift-bootstrap")), &dirs, &["logout", "--auth-url", url])
            .output()
            .unwrap();
        assert_no_secret(&output);
        output
    };

    let unreachable = logout(&closed_url());
    assert_eq!(unreachable.status.code(), Some(2));
    assert!(stderr(&unreachable).contains("cannot reach the Zwift login server"), "{}", stderr(&unreachable));
    assert!(read_session(&dirs).is_some(), "a rerun can still end the session");

    let output = logout(&keycloak.url);
    assert_eq!((output.status.code(), stdout(&output)), (Some(0), "logged out\n".to_owned()));
    let end = keycloak_request("logout", &[("client_id", "Game_Launcher"), ("refresh_token", R1)]);
    assert_eq!(keycloak.take_requests(), [end]);
    assert_eq!(read_session(&dirs), None);

    let again = logout(&keycloak.url);
    assert_eq!((again.status.code(), stdout(&again)), (Some(0), "not logged in\n".to_owned()));
    assert_eq!(keycloak.take_requests(), []);
}

#[cfg(feature = "login-window")]
#[test]
#[ignore = "opens the real login window"]
fn login_command_catches_the_redirect_in_the_real_login_window() {
    let dirs = binary_dirs();
    let keycloak = FakeKeycloak::start();
    keycloak.redirect_auth(&format!("http://zwift/?session_state=s1&code={C1}"));
    keycloak.accept_code(C1, spaced_token_body(A2, R2));
    let exe = Path::new(env!("CARGO_BIN_EXE_zwift-bootstrap"));
    let mut command = account_at(exe, &dirs, &["login", "--auth-url", &keycloak.url]);
    for display in ["DISPLAY", "WAYLAND_DISPLAY"] {
        if let Some(value) = std::env::var_os(display) {
            command.env(display, value);
        }
    }
    let output = command.output().unwrap();
    assert_no_secret(&output);
    assert_eq!((output.status.code(), stdout(&output)), (Some(0), "logged in\n".to_owned()), "{}", stderr(&output));
    assert_eq!(keycloak.take_requests()[0].endpoint, "auth");
    assert_eq!(read_session(&dirs).unwrap(), format!(r#"{{"refresh_token":"{R2}"}}"#));
}
