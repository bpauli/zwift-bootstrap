//! Video routes for `launch`: the Direct3D renderer that Wine gives the video decoder of the
//! game, and Video Screenshots in the settings file of the game (`prefs.xml`).
//!
//! No other module knows the path of `prefs.xml` or its syntax.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use roxmltree::Document;

use crate::{Wine, disk};

/// Wine reads its Direct3D options from this variable. It has priority over the registry keys
/// `AppDefaults\<exe>\Direct3D` and `Direct3D`.
pub const D3D_CONFIG_ENV: &str = "WINE_D3D_CONFIG";

/// The first Wine whose default renderer fails the video check of the game. From this version
/// dxgi refuses a video device on an adapter with no decode profiles, and the OpenGL adapter
/// has none (Wine commit 34d085e3e00c). An older Wine passes the check with the default
/// renderer.
const FIRST_WINE_THAT_NEEDS_VULKAN_FOR_VIDEO: (u32, u32) = (11, 20);

/// Below `drive_c/users/<name>`. The game takes the Documents dir of Windows, and in a Wine
/// prefix `Documents` is usually a link to `~/Documents`.
const PREFS_IN_PROFILE: &str = "Documents/Zwift/prefs.xml";

const CAPTURE_ELEMENT: &str = "VIDEO_CAPTURE_ENABLED";
const CAPTURE_OFF: &str = "<VIDEO_CAPTURE_ENABLED>0</VIDEO_CAPTURE_ENABLED>";

/// What `launch` did for video routes. One per launch, in `Event::Video`.
///
/// Each variant is one path through `decide`. The `video:` line (`Display`) and the
/// `WINE_D3D_CONFIG` that Wine gets (`set_renderer`) both come from the variant, so they
/// cannot disagree. `Vulkan` needs a `CaptureOff`: with the Vulkan renderer and Video
/// Screenshots on, the game can stop at the start of a ride (issue #1).
#[derive(Clone, Debug, PartialEq)]
pub enum VideoChoice {
    /// Wine gets `d3d_config`, which has `renderer=vulkan`.
    Vulkan {
        d3d_config: OsString,
        capture: CaptureOff,
    },
    /// The `WINE_D3D_CONFIG` of the caller names a renderer. Wine gets it unchanged.
    CallerRenderer {
        d3d_config: OsString,
        capture: Result<CaptureOff, CaptureKept>,
    },
    /// This Wine passes the video check with its default renderer. Wine gets the
    /// `WINE_D3D_CONFIG` of the caller as it is. `version` is the first word of
    /// `$WINE --version`.
    DefaultRenderer {
        version: String,
        capture: Result<CaptureOff, CaptureKept>,
    },
    /// Video Screenshots can be on, so the Vulkan renderer is not safe. Wine gets the
    /// `WINE_D3D_CONFIG` of the caller as it is, and video routes show the technical error of
    /// the game.
    CaptureKept(CaptureKept),
}

/// Proof that each `prefs.xml` in the Wine prefix has an explicit 0 for Video Screenshots at
/// this launch. The field is private: only `switch_off_capture` makes one.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureOff {
    /// The files that this launch wrote. Empty when each file had the 0 already.
    switched_off_in: Vec<PathBuf>,
}

/// Why `launch` cannot make sure that Video Screenshots is off.
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureKept {
    /// The game did not write `prefs.xml` yet: the first start in this prefix. `pattern` is
    /// where `launch` looked. `launch` does not make the file.
    NoPrefs { pattern: PathBuf },
    /// Not a complete Zwift settings file. `launch` does not write it.
    NotPrefs { file: PathBuf, reason: String },
    /// A read or write error.
    Io { file: PathBuf, cause: String },
}

impl fmt::Display for VideoChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let capture = |capture: &Result<CaptureOff, CaptureKept>| match capture {
            Ok(off) => off.to_string(),
            Err(kept) => format!("Video Screenshots not switched off ({kept})"),
        };
        match self {
            VideoChoice::Vulkan { capture, .. } => {
                write!(f, "Vulkan renderer for the video decoder, {capture}")
            }
            VideoChoice::CallerRenderer {
                d3d_config,
                capture: c,
            } => {
                write!(
                    f,
                    "renderer from {D3D_CONFIG_ENV} ({}), {}",
                    d3d_config.to_string_lossy(),
                    capture(c)
                )
            }
            VideoChoice::DefaultRenderer {
                version,
                capture: c,
            } => {
                write!(
                    f,
                    "default renderer ({version} passes the video check without Vulkan), {}",
                    capture(c)
                )
            }
            VideoChoice::CaptureKept(kept @ CaptureKept::NoPrefs { .. }) => {
                write!(f, "off at this start ({kept})")
            }
            VideoChoice::CaptureKept(kept) => {
                write!(f, "off (cannot switch off Video Screenshots: {kept})")
            }
        }
    }
}

impl fmt::Display for CaptureOff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.switched_off_in.is_empty() {
            return f.write_str("Video Screenshots off");
        }
        let files: Vec<_> = self
            .switched_off_in
            .iter()
            .map(|file| file.display().to_string())
            .collect();
        write!(f, "Video Screenshots switched off in {}", files.join(", "))
    }
}

impl fmt::Display for CaptureKept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureKept::NoPrefs { pattern } => write!(
                f,
                "no {} yet; the game makes it at its first start",
                pattern.display()
            ),
            CaptureKept::NotPrefs { file, reason } => write!(
                f,
                "{} is not a Zwift settings file: {reason}",
                file.display()
            ),
            CaptureKept::Io { file, cause } => write!(f, "{}: {cause}", file.display()),
        }
    }
}

impl VideoChoice {
    /// The only writer of `WINE_D3D_CONFIG`. Only `Vulkan` sets it. For each other variant Wine
    /// gets the variable of the caller as it is, set or not set.
    pub(crate) fn set_renderer(&self, command: &mut Command) {
        if let VideoChoice::Vulkan { d3d_config, .. } = self {
            command.env(D3D_CONFIG_ENV, d3d_config);
        }
    }
}

/// All that `launch` does for video routes before it starts Wine. Never fails: each problem is
/// a `VideoChoice`, and the game starts in all cases.
///
/// Edits each `prefs.xml` of the prefix that does not have Video Screenshots off. Runs
/// `$WINE --version` when the caller named no renderer.
pub(crate) fn apply(wine: &Wine) -> VideoChoice {
    let capture = switch_off_capture(&wine.prefix);
    decide(wine.d3d_config.as_deref(), capture, || {
        wine_version(&wine.command)
    })
}

/// Reads each `<prefix>/drive_c/users/*/Documents/Zwift/prefs.xml`, except `Public`, and
/// writes the files that `with_capture_off` changes. The only maker of `CaptureOff`: it exists
/// only when each file that exists has Video Screenshots off. Else the first problem is the
/// result.
fn switch_off_capture(prefix: &Path) -> Result<CaptureOff, CaptureKept> {
    let users = prefix.join("drive_c/users");
    let no_prefs = || CaptureKept::NoPrefs {
        pattern: users.join("*").join(PREFS_IN_PROFILE),
    };
    let mut files: Vec<PathBuf> = match fs::read_dir(&users) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(no_prefs()),
        Err(e) => {
            return Err(CaptureKept::Io {
                file: users,
                cause: e.to_string(),
            });
        }
        Ok(entries) => entries
            .flatten()
            .filter(|entry| entry.file_name() != "Public")
            .map(|entry| entry.path().join(PREFS_IN_PROFILE))
            .collect(),
    };
    files.sort();
    let mut capture = CaptureOff {
        switched_off_in: Vec::new(),
    };
    let mut kept = None;
    let mut found = false;
    for file in files {
        let prefs = match fs::read(&file) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            prefs => prefs,
        };
        found = true;
        match switch_off_in(&file, prefs) {
            Ok(true) => capture.switched_off_in.push(file),
            Ok(false) => {}
            Err(problem) => kept = kept.or(Some(problem)),
        }
    }
    match kept {
        Some(kept) => Err(kept),
        None if found => Ok(capture),
        None => Err(no_prefs()),
    }
}

/// `Ok(true)` when this call wrote the file.
fn switch_off_in(file: &Path, prefs: io::Result<Vec<u8>>) -> Result<bool, CaptureKept> {
    let io = |e: io::Error| CaptureKept::Io {
        file: file.to_owned(),
        cause: e.to_string(),
    };
    match with_capture_off(&prefs.map_err(io)?) {
        Ok(None) => Ok(false),
        Ok(Some(new)) => disk::rewrite(file, &new).map(|()| true).map_err(io),
        Err(reason) => Err(CaptureKept::NotPrefs {
            file: file.to_owned(),
            reason,
        }),
    }
}

/// The Wine loader answers `--version` before it opens the prefix or starts wineserver, so
/// the call is fast and changes nothing.
fn wine_version(command: &OsStr) -> WineVersion {
    let output = Command::new(command)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => {
            WineVersion::parse(&String::from_utf8_lossy(&output.stdout))
        }
        _ => WineVersion::Unknown,
    }
}

/// The policy, pure. A renderer of the caller wins. Then the Wine version tells if the Vulkan
/// renderer is necessary, and only then the capture proof tells if it is safe.
fn decide(
    caller_d3d_config: Option<&OsStr>,
    capture: Result<CaptureOff, CaptureKept>,
    wine_version: impl FnOnce() -> WineVersion,
) -> VideoChoice {
    if let Some(config) = caller_d3d_config.filter(|config| names_renderer(config)) {
        return VideoChoice::CallerRenderer {
            d3d_config: config.to_owned(),
            capture,
        };
    }
    match wine_version() {
        WineVersion::Release { major, minor, text }
            if (major, minor) < FIRST_WINE_THAT_NEEDS_VULKAN_FOR_VIDEO =>
        {
            VideoChoice::DefaultRenderer {
                version: text,
                capture,
            }
        }
        // A Wine that does not say its version is not taken as old: with Video Screenshots
        // off, no harm from the Vulkan renderer is known.
        _ => match capture {
            Ok(capture) => VideoChoice::Vulkan {
                d3d_config: with_vulkan(caller_d3d_config),
                capture,
            },
            Err(kept) => VideoChoice::CaptureKept(kept),
        },
    }
}

/// True when Wine finds a `renderer` key in the value: an entry, between `,` or `;`, that
/// starts with `renderer=`. Same rule as `config_list_get_value` in Wine
/// `dlls/wined3d/wined3d_main.c`: exact case, no trim.
fn names_renderer(d3d_config: &OsStr) -> bool {
    d3d_config
        .as_bytes()
        .split(|b| matches!(b, b',' | b';'))
        .any(|entry| entry.starts_with(b"renderer="))
}

/// The value for Wine when the caller named no renderer. The other keys of the caller stay:
/// `csmt=0` gives `csmt=0,renderer=vulkan`.
fn with_vulkan(caller: Option<&OsStr>) -> OsString {
    let mut config = OsString::new();
    if let Some(caller) = caller.filter(|caller| !caller.is_empty()) {
        config.push(caller);
        config.push(",");
    }
    config.push("renderer=vulkan");
    config
}

#[derive(Clone, Debug, PartialEq)]
enum WineVersion {
    /// `text` is the first word of `$WINE --version`, for example `wine-11.0`.
    Release {
        major: u32,
        minor: u32,
        text: String,
    },
    /// `$WINE --version` did not answer, or the answer does not start with `wine-N.N`.
    Unknown,
}

impl WineVersion {
    /// `wine-11.20 (Staging)` is 11.20. `wine-10.0-rc3` is 10.0.
    fn parse(stdout: &str) -> WineVersion {
        let release = || {
            let text = stdout.split_whitespace().next()?;
            let (major, rest) = text.strip_prefix("wine-")?.split_once('.')?;
            let minor = &rest[..rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len())];
            Some(WineVersion::Release {
                major: major.parse().ok()?,
                minor: minor.parse().ok()?,
                text: text.to_owned(),
            })
        };
        release().unwrap_or(WineVersion::Unknown)
    }
}

/// The edit of `prefs.xml`, pure.
///
/// - `Ok(None)`: `ZWIFT/CONFIG/VIDEO_CAPTURE_ENABLED` is 0 already. Nothing to write.
/// - `Ok(Some(new))`: `new` is `prefs` with one change. The element has the value 0, or, when
///   the element was missing, it is a new last child of `CONFIG`. The game reads a missing
///   element as on, so the 0 must be explicit. All other bytes stay: the line ends, the indent,
///   the name and the email of the user.
/// - `Err(reason)`: not a complete Zwift settings file. The caller must not write it.
///
/// roxmltree finds the place, then the bytes are spliced, not written again from a tree. The
/// result is parsed again before it is returned, so a bad splice is never written.
fn with_capture_off(prefs: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let text = std::str::from_utf8(prefs).map_err(|_| "not UTF-8".to_owned())?;
    let Some((range, replacement)) = capture_edit(text)? else {
        return Ok(None);
    };
    let mut edited = text.to_owned();
    edited.replace_range(range, &replacement);
    match capture_edit(&edited)? {
        None => Ok(Some(edited.into_bytes())),
        Some(_) => Err("the edit does not switch off Video Screenshots".into()),
    }
}

/// `None` when Video Screenshots is off. Else the byte range of `prefs` to replace, and the
/// replacement.
fn capture_edit(prefs: &str) -> Result<Option<(Range<usize>, String)>, String> {
    let doc = Document::parse(prefs).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    if !root.has_tag_name("ZWIFT") {
        return Err("the root is not ZWIFT".into());
    }
    let config = root
        .children()
        .find(|n| n.has_tag_name("CONFIG"))
        .ok_or("no CONFIG element")?;
    if let Some(element) = config.children().find(|n| n.has_tag_name(CAPTURE_ELEMENT)) {
        let off = element.text().map(str::trim) == Some("0");
        return Ok((!off).then(|| (element.range(), CAPTURE_OFF.to_owned())));
    }
    let last = config
        .children()
        .rfind(|n| n.is_element())
        .ok_or("CONFIG has no settings")?;
    let start = last.range().start;
    let indent = &prefs[prefs[..start].rfind('\n').map_or(0, |i| i + 1)..start];
    let new_line = match (indent.trim().is_empty(), prefs.contains("\r\n")) {
        (false, _) => String::new(),
        (true, true) => format!("\r\n{indent}"),
        (true, false) => format!("\n{indent}"),
    };
    let end = last.range().end;
    Ok(Some((end..end, format!("{new_line}{CAPTURE_OFF}"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn off(switched_off_in: &[&str]) -> CaptureOff {
        CaptureOff {
            switched_off_in: switched_off_in.iter().map(PathBuf::from).collect(),
        }
    }

    fn no_prefs() -> CaptureKept {
        CaptureKept::NoPrefs {
            pattern: PathBuf::from("/prefix/drive_c/users/*/Documents/Zwift/prefs.xml"),
        }
    }

    fn wine(major: u32, minor: u32) -> impl FnOnce() -> WineVersion {
        move || WineVersion::Release {
            major,
            minor,
            text: format!("wine-{major}.{minor}"),
        }
    }

    fn wine_11_20() -> WineVersion {
        wine(11, 20)()
    }

    fn never_asked() -> WineVersion {
        panic!("$WINE --version runs, but the caller named a renderer")
    }

    #[test]
    fn a_renderer_of_the_caller_wins_and_the_other_keys_stay() {
        let vulkan = |d3d_config: &str| VideoChoice::Vulkan {
            d3d_config: d3d_config.into(),
            capture: off(&[]),
        };
        let caller = |d3d_config: &str| VideoChoice::CallerRenderer {
            d3d_config: d3d_config.into(),
            capture: Ok(off(&[])),
        };
        let table = [
            (None, vulkan("renderer=vulkan")),
            (Some(""), vulkan("renderer=vulkan")),
            (Some("csmt=0"), vulkan("csmt=0,renderer=vulkan")),
            (Some("xrenderer=gl"), vulkan("xrenderer=gl,renderer=vulkan")),
            (Some("renderer"), vulkan("renderer,renderer=vulkan")),
            (Some("renderer=gl"), caller("renderer=gl")),
            (Some("csmt=0;renderer=gl"), caller("csmt=0;renderer=gl")),
            (
                Some("csmt=0,renderer=vulkan"),
                caller("csmt=0,renderer=vulkan"),
            ),
        ];
        for (d3d_config, expected) in table {
            let version: fn() -> WineVersion =
                if matches!(expected, VideoChoice::CallerRenderer { .. }) {
                    never_asked
                } else {
                    wine_11_20
                };
            assert_eq!(
                decide(d3d_config.map(OsStr::new), Ok(off(&[])), version),
                expected,
                "{d3d_config:?}"
            );
        }
    }

    #[test]
    fn vulkan_needs_capture_off_and_a_caller_renderer_needs_no_wine_version() {
        assert_eq!(
            decide(None, Err(no_prefs()), wine(11, 20)),
            VideoChoice::CaptureKept(no_prefs())
        );
        assert_eq!(
            decide(None, Err(no_prefs()), || WineVersion::Unknown),
            VideoChoice::CaptureKept(no_prefs())
        );
        assert_eq!(
            decide(
                Some(OsStr::new("renderer=gl")),
                Err(no_prefs()),
                never_asked
            ),
            VideoChoice::CallerRenderer {
                d3d_config: "renderer=gl".into(),
                capture: Err(no_prefs())
            }
        );
    }

    #[test]
    fn only_a_known_wine_before_11_20_keeps_the_default_renderer() {
        let vulkan = VideoChoice::Vulkan {
            d3d_config: "renderer=vulkan".into(),
            capture: off(&[]),
        };
        let default = |version: &str, capture| VideoChoice::DefaultRenderer {
            version: version.into(),
            capture,
        };
        assert_eq!(
            decide(None, Ok(off(&[])), wine(11, 19)),
            default("wine-11.19", Ok(off(&[])))
        );
        assert_eq!(
            decide(None, Ok(off(&[])), wine(10, 0)),
            default("wine-10.0", Ok(off(&[])))
        );
        assert_eq!(decide(None, Ok(off(&[])), wine(11, 20)), vulkan);
        assert_eq!(decide(None, Ok(off(&[])), wine(12, 0)), vulkan);
        assert_eq!(decide(None, Ok(off(&[])), || WineVersion::Unknown), vulkan);
        assert_eq!(
            decide(None, Err(no_prefs()), wine(11, 0)),
            default("wine-11.0", Err(no_prefs())),
            "before 11.20 the renderer does not depend on Video Screenshots"
        );
    }

    #[test]
    fn wine_version_reads_the_two_numbers_after_wine() {
        let release = |major, minor, text: &str| WineVersion::Release {
            major,
            minor,
            text: text.into(),
        };
        assert_eq!(
            WineVersion::parse("wine-11.20 (Staging)\n"),
            release(11, 20, "wine-11.20")
        );
        assert_eq!(
            WineVersion::parse("wine-10.0 (Ubuntu 10.0~repack-12ubuntu1)\n"),
            release(10, 0, "wine-10.0")
        );
        assert_eq!(
            WineVersion::parse("wine-10.0-rc3\n"),
            release(10, 0, "wine-10.0-rc3")
        );
        assert_eq!(
            WineVersion::parse("wine-9.21\n"),
            release(9, 21, "wine-9.21")
        );
        for unknown in [
            "",
            "wine-11\n",
            "wine-.5\n",
            "wine-11.x\n",
            "Proton 9.0\n",
            "11.20\n",
        ] {
            assert_eq!(
                WineVersion::parse(unknown),
                WineVersion::Unknown,
                "{unknown:?}"
            );
        }
    }

    #[test]
    fn each_choice_prints_its_line_and_gives_wine_the_same_renderer() {
        let file = PathBuf::from("/home/me/a/Zwift/prefs.xml");
        let not_prefs = CaptureKept::NotPrefs {
            file: file.clone(),
            reason: "the root is not ZWIFT".into(),
        };
        let io = CaptureKept::Io {
            file,
            cause: "Permission denied (os error 13)".into(),
        };
        let table = [
            (
                VideoChoice::Vulkan {
                    d3d_config: "renderer=vulkan".into(),
                    capture: off(&[]),
                },
                "Vulkan renderer for the video decoder, Video Screenshots off",
                Some("renderer=vulkan"),
            ),
            (
                VideoChoice::Vulkan {
                    d3d_config: "csmt=0,renderer=vulkan".into(),
                    capture: off(&["/home/me/a/Zwift/prefs.xml", "/home/me/b/Zwift/prefs.xml"]),
                },
                "Vulkan renderer for the video decoder, Video Screenshots switched off in \
                 /home/me/a/Zwift/prefs.xml, /home/me/b/Zwift/prefs.xml",
                Some("csmt=0,renderer=vulkan"),
            ),
            (
                VideoChoice::CallerRenderer {
                    d3d_config: "renderer=gl".into(),
                    capture: Ok(off(&[])),
                },
                "renderer from WINE_D3D_CONFIG (renderer=gl), Video Screenshots off",
                None,
            ),
            (
                VideoChoice::CallerRenderer {
                    d3d_config: "renderer=gl".into(),
                    capture: Err(no_prefs()),
                },
                "renderer from WINE_D3D_CONFIG (renderer=gl), Video Screenshots not switched off \
                 (no /prefix/drive_c/users/*/Documents/Zwift/prefs.xml yet; the game makes it at its first start)",
                None,
            ),
            (
                VideoChoice::DefaultRenderer {
                    version: "wine-11.0".into(),
                    capture: Ok(off(&["/home/me/a/Zwift/prefs.xml"])),
                },
                "default renderer (wine-11.0 passes the video check without Vulkan), \
                 Video Screenshots switched off in /home/me/a/Zwift/prefs.xml",
                None,
            ),
            (
                VideoChoice::DefaultRenderer {
                    version: "wine-11.0".into(),
                    capture: Err(io.clone()),
                },
                "default renderer (wine-11.0 passes the video check without Vulkan), \
                 Video Screenshots not switched off (/home/me/a/Zwift/prefs.xml: Permission denied (os error 13))",
                None,
            ),
            (
                VideoChoice::CaptureKept(no_prefs()),
                "off at this start (no /prefix/drive_c/users/*/Documents/Zwift/prefs.xml yet; \
                 the game makes it at its first start)",
                None,
            ),
            (
                VideoChoice::CaptureKept(not_prefs),
                "off (cannot switch off Video Screenshots: /home/me/a/Zwift/prefs.xml is not a Zwift settings file: \
                 the root is not ZWIFT)",
                None,
            ),
            (
                VideoChoice::CaptureKept(io),
                "off (cannot switch off Video Screenshots: /home/me/a/Zwift/prefs.xml: Permission denied (os error 13))",
                None,
            ),
        ];
        for (choice, line, renderer) in table {
            let mut command = Command::new("wine");
            choice.set_renderer(&mut command);
            let set: Vec<_> = command.get_envs().collect();
            let expected: Vec<_> = renderer
                .map(|value| (OsStr::new(D3D_CONFIG_ENV), Some(OsStr::new(value))))
                .into_iter()
                .collect();
            assert_eq!((choice.to_string(), set), (line.to_owned(), expected));
        }
    }

    /// The shape of a real `prefs.xml` (CRLF, 4-space indent, no XML declaration), with the
    /// personal values replaced.
    fn prefs(capture: Option<&str>) -> Vec<u8> {
        let element = capture.map_or_else(String::new, |value| {
            format!("        <VIDEO_CAPTURE_ENABLED>{value}</VIDEO_CAPTURE_ENABLED>\r\n")
        });
        format!(
            "<ZWIFT>\r\n    <CONFIG>\r\n        <EMAIL>rider@example.com</EMAIL>\r\n        \
             <VIDEO_CAPTURE_ENABLED_DEFAULT>1</VIDEO_CAPTURE_ENABLED_DEFAULT>\r\n{element}        \
             <GPU_ID>4098</GPU_ID>\r\n    </CONFIG>\r\n    <WORKOUTS/>\r\n</ZWIFT>\r\n"
        )
        .into_bytes()
    }

    #[test]
    fn capture_off_changes_only_the_value_of_the_element() {
        assert_eq!(
            with_capture_off(&prefs(Some("1"))),
            Ok(Some(prefs(Some("0"))))
        );
    }

    #[test]
    fn a_file_with_capture_off_needs_no_change() {
        assert_eq!(with_capture_off(&prefs(Some("0"))), Ok(None));
    }

    #[test]
    fn a_missing_element_becomes_an_explicit_0_after_the_last_setting() {
        let expected = "<ZWIFT>\r\n    <CONFIG>\r\n        <EMAIL>rider@example.com</EMAIL>\r\n        \
             <VIDEO_CAPTURE_ENABLED_DEFAULT>1</VIDEO_CAPTURE_ENABLED_DEFAULT>\r\n        \
             <GPU_ID>4098</GPU_ID>\r\n        <VIDEO_CAPTURE_ENABLED>0</VIDEO_CAPTURE_ENABLED>\r\n    \
             </CONFIG>\r\n    <WORKOUTS/>\r\n</ZWIFT>\r\n";
        assert_eq!(
            with_capture_off(&prefs(None)),
            Ok(Some(expected.as_bytes().to_vec()))
        );

        let lf = b"<ZWIFT>\n  <CONFIG>\n    <GPU_ID>1</GPU_ID>\n  </CONFIG>\n</ZWIFT>\n";
        let lf_expected = b"<ZWIFT>\n  <CONFIG>\n    <GPU_ID>1</GPU_ID>\n    \
            <VIDEO_CAPTURE_ENABLED>0</VIDEO_CAPTURE_ENABLED>\n  </CONFIG>\n</ZWIFT>\n";
        assert_eq!(
            with_capture_off(lf),
            Ok(Some(lf_expected.to_vec())),
            "the line end and indent of the file"
        );
    }

    #[test]
    fn the_default_element_is_not_the_setting() {
        let only_default =
            b"<ZWIFT><CONFIG><VIDEO_CAPTURE_ENABLED_DEFAULT>0</VIDEO_CAPTURE_ENABLED_DEFAULT></CONFIG></ZWIFT>";
        let expected =
            b"<ZWIFT><CONFIG><VIDEO_CAPTURE_ENABLED_DEFAULT>0</VIDEO_CAPTURE_ENABLED_DEFAULT>\
            <VIDEO_CAPTURE_ENABLED>0</VIDEO_CAPTURE_ENABLED></CONFIG></ZWIFT>";
        assert_eq!(with_capture_off(only_default), Ok(Some(expected.to_vec())));
    }

    #[test]
    fn a_file_that_is_not_a_complete_settings_file_is_never_rewritten() {
        let full = prefs(Some("1"));
        assert!(
            with_capture_off(&full[..full.len() / 2]).is_err(),
            "a cut-off file"
        );
        assert_eq!(
            with_capture_off(b"<ZWIFTX><CONFIG><A>1</A></CONFIG></ZWIFTX>"),
            Err("the root is not ZWIFT".into())
        );
        assert_eq!(
            with_capture_off(b"<ZWIFT><OTHER><A>1</A></OTHER></ZWIFT>"),
            Err("no CONFIG element".into())
        );
        assert_eq!(
            with_capture_off(b"<ZWIFT><CONFIG/></ZWIFT>"),
            Err("CONFIG has no settings".into())
        );
        assert_eq!(
            with_capture_off(b"<ZWIFT><CONFIG><A>\xff</A></CONFIG></ZWIFT>"),
            Err("not UTF-8".into())
        );
    }
}
