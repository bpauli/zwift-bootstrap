//! Keep the Zwift game files in a directory equal to what the Zwift CDN publishes.
//!
//! ```no_run
//! use zwift_bootstrap::{Bootstrapper, Config, SyncMode};
//! let bs = Bootstrapper::new(Config {
//!     install_dir: "/home/me/.local/share/zwift".into(),
//!     staging_dir: "/home/me/.cache/zwift/downloads".into(),
//!     base_url: zwift_bootstrap::DEFAULT_BASE_URL.into(),
//!     jobs: 8.try_into().unwrap(),
//! })?;
//! let outcome = bs.sync(SyncMode::Install, &mut |event| eprintln!("{event:?}"))?;
//! # Ok::<(), zwift_bootstrap::Error>(())
//! ```
//!
//! Module map. Each module owns one body of knowledge:
//! - `model`    what valid protocol data is (paths, versions, checksums, manifests)
//! - `wire`     XML syntax -> `model` (the untrusted-input boundary)
//! - `plan`     pure decisions: is there an update, what differs
//! - `disk`     the on-disk layout and crash-safe file primitives
//! - `net`      the CDN: one verified, retrying fetch
//! - `parallel` the worker pool and the single progress owner
//! - `sync`     `check` and `sync`: the pipeline and its commit order
//! - `ble`      the Bluetooth LE bridge that the BleWin10Lib shim talks to
//! - `graphics` the graphics profile that `launch` writes, and its setting
//! - `gpu_test` the OpenGL workload that `graphics` picks the profile from
//! - `keycloak` the Zwift login server: the token and logout requests, the redirect
//! - `login`    the session of the user: what `launch` gives the game, `login`, `logout`
//! - `login_window` the process boundary to the web view helper `zwift-bootstrap-login`
//! - `video`    video routes: the Direct3D renderer of Wine and Video Screenshots in `prefs.xml`
//! - this file  the public surface, `verify`, `launch`

pub mod ble;
mod disk;
mod gpu_test;
mod graphics;
mod keycloak;
mod login;
pub mod login_window;
mod model;
mod net;
mod parallel;
mod plan;
mod sync;
mod video;
mod wire;

use std::convert::Infallible;
use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use disk::{Inspection, LocalState, Pending};

pub use graphics::{GpuTest, GraphicsChoice, GraphicsSetting, Profile};
pub use login::{DEFAULT_AUTH_URL, Fallback, Login, LoginChoice, LoginConfig, LogoutOutcome};
pub use model::{Checksum, Crc32, PathRejection, RelPath, Version};
pub use video::{CaptureKept, CaptureOff, D3D_CONFIG_ENV, VideoChoice};

pub const DEFAULT_BASE_URL: &str = "https://cdn.zwift.com/gameassets/Zwift_Updates_Root/";
pub const LAUNCHER_VERSION: &str = "1.2.0";

/// Files that `launch` writes into the install dir, built from shim/ by build.rs.
/// libusb0.dll connects ANT_DLL.dll to an ANT USB stick. The BleWin10Lib DLLs are game
/// files that Wine cannot load; the game loads one of the two names (a server feature
/// flag picks it), and the shim sends its Bluetooth LE requests to `ble::serve`.
const SHIMS: &[(&str, &[u8])] = &[
    ("libusb0.dll", include_bytes!(concat!(env!("OUT_DIR"), "/libusb0.dll"))),
    ("BleWin10Lib.dll", include_bytes!(concat!(env!("OUT_DIR"), "/blewin10lib.dll"))),
    ("BleWin10Lib_fallback.dll", include_bytes!(concat!(env!("OUT_DIR"), "/blewin10lib.dll"))),
];

/// The parent process of the game, built from shim/zwiftlauncher.c. Without a parent named
/// `ZwiftLauncher.exe` the game shows "Could not run Update process" at start.
const LAUNCHER_STUB: (&str, &[u8]) =
    ("ZwiftLauncher.exe", include_bytes!(concat!(env!("OUT_DIR"), "/zwiftlauncher.exe")));

/// The environment variable that tells the BleWin10Lib shim where `ble::serve` listens.
pub const BLE_SOCKET_ENV: &str = "ZWIFT_BLE_SOCKET";

/// The launcher stub appends the value of this variable unchanged as `--token=` and removes
/// the variable before it starts the game.
pub const TOKEN_ENV: &str = "ZWIFT_BOOTSTRAP_TOKEN";

/// The Wine that `launch` starts the game with. The shell reads it from the environment.
pub struct Wine {
    /// `$WINE`.
    pub command: OsString,
    /// `$WINEPREFIX`. `launch` gives it to the game and edits the settings file of the game in
    /// it. `launch` never makes a file or a dir in it.
    pub prefix: PathBuf,
    /// The `WINE_D3D_CONFIG` of the caller. `None` when it is not set or empty. The game gets
    /// the same environment.
    pub d3d_config: Option<OsString>,
}

pub struct Config {
    pub install_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub base_url: String,
    pub jobs: NonZeroUsize,
}

pub struct Bootstrapper {
    layout: disk::Layout,
    remote: net::Remote,
    jobs: NonZeroUsize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncMode {
    /// No valid local state is the `0.0.0` seed: download everything.
    Install,
    /// No valid local state is `Error::NotInstalled`.
    Update,
}

/// Result of `check`. The variants carry exactly what each case has.
#[derive(Debug)]
pub enum Status {
    Current { version: Version },
    UpdateAvailable {
        /// `None`: no valid install in the directory.
        local: Option<Version>,
        server: Version,
        mandatory: bool,
        plan: PlanSummary,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlanSummary {
    pub fetch_files: usize,
    pub fetch_bytes: u64,
    pub delete_files: usize,
}

#[derive(Debug)]
pub enum SyncOutcome {
    Current { version: Version },
    Updated { from: Option<Version>, to: Version, report: SyncReport },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SyncReport {
    pub downloaded_files: usize,
    pub downloaded_bytes: u64,
    /// Found already correct in staging or in the install (resume after a crash).
    pub reused_files: usize,
    pub deleted_files: usize,
}

#[derive(Debug)]
pub struct VerifyReport {
    pub version: Version,
    pub checked: usize,
    pub problems: Vec<Problem>,
}

#[derive(Debug)]
pub struct Problem {
    pub path: RelPath,
    pub kind: ProblemKind,
}

#[derive(Debug)]
pub enum ProblemKind {
    Missing,
    WrongLength { expected: u64, actual: u64 },
    WrongCrc { expected: Crc32, actual: Crc32 },
}

/// Progress for a renderer. Delivered on the caller's thread only.
#[derive(Debug, Clone)]
pub enum Event {
    Phase(Phase),
    /// Snapshot, at most every 100 ms. The renderer keeps no state.
    Progress(Tally),
    Retry { path: RelPath, attempt: u32, cause: String },
    /// Non-fatal (an extraneous file that would not delete).
    Warning(String),
    /// From `launch`, once, before the game starts.
    Graphics(GraphicsChoice),
    /// From `launch`, once, before the game starts.
    Login(LoginChoice),
    /// From `launch`, once, before the game starts.
    Video(VideoChoice),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    CheckingVersion,
    FetchingManifest,
    Staging,
    Committing,
    Verifying,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Tally {
    pub files_done: usize,
    pub files_total: usize,
    /// Downloaded plus reused bytes, so the bar reaches 100%.
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Network bytes only, for a rate.
    pub bytes_downloaded: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("another zwift-bootstrap run holds {0}")]
    Busy(PathBuf),
    #[error("{dir} has no valid Zwift install ({reason}); run `install` first")]
    NotInstalled { dir: PathBuf, reason: String },
    #[error("invalid base URL {0:?}")]
    BaseUrl(String),
    #[error("invalid auth URL {0:?}")]
    AuthUrl(String),
    #[error("cannot reach the Zwift login server ({0}); the session is kept, run `logout` again")]
    LoginServer(String),
    #[error("server sent an invalid {what}: {reason}")]
    BadServerData { what: &'static str, reason: String },
    #[error("manifest checksum mismatch: expected {expected}, got {actual}")]
    ManifestChecksum { expected: Crc32, actual: Crc32 },
    #[error("{url}: {cause}")]
    Download { url: String, cause: String },
    #[error("{} files failed to download; the install is unchanged, rerun to resume", .0.len())]
    Files(Vec<(RelPath, String)>),
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
}

impl Bootstrapper {
    pub fn new(config: Config) -> Result<Bootstrapper, Error> {
        Ok(Bootstrapper {
            layout: disk::Layout { install: config.install_dir, staging: config.staging_dir },
            remote: net::Remote::new(&config.base_url)?,
            jobs: config.jobs,
        })
    }

    // `check` and `sync` live in sync.rs (same type, separate impl block).

    /// Read every file the local manifest lists. Never writes. Never touches the network.
    pub fn verify(&self, on_event: &mut dyn FnMut(Event)) -> Result<VerifyReport, Error> {
        let (ver_cur, manifest, pending) = match self.layout.load_local() {
            LocalState::Installed { ver_cur, manifest, pending } => (ver_cur, manifest, pending),
            LocalState::Empty { reason, .. } => return Err(self.not_installed(reason)),
        };
        if !matches!(pending, Pending::None) {
            on_event(Event::Warning("an update was interrupted; run `update` to finish it".into()));
        }
        on_event(Event::Phase(Phase::Verifying));
        let items: Vec<_> = manifest.files().iter().collect();
        let tally = Tally {
            files_total: items.len(),
            bytes_total: items.iter().map(|(_, e)| e.length).sum(),
            ..Tally::default()
        };
        let results = parallel::for_each(&items, self.jobs, tally, on_event, |(path, entry), sink| {
            let inspection = disk::inspect(&self.layout.installed(path), entry);
            sink.file_done(false, entry.length);
            inspection
        });
        let mut problems = Vec::new();
        for ((path, entry), inspection) in items.iter().zip(results) {
            let file = self.layout.installed(path);
            let inspection = inspection.map_err(sync::io_error(&file))?;
            let kind = match inspection {
                Inspection::Match | Inspection::LengthOnly => continue,
                _ if is_shim(path, &file) => continue,
                _ if graphics::is_swapped_profile(&manifest, path, &file) => continue,
                Inspection::Missing => ProblemKind::Missing,
                Inspection::WrongLength(actual) => ProblemKind::WrongLength { expected: entry.length, actual },
                Inspection::WrongCrc { expected, actual } => ProblemKind::WrongCrc { expected, actual },
            };
            problems.push(Problem { path: (*path).clone(), kind });
        }
        Ok(VerifyReport { version: ver_cur.version, checked: items.len(), problems })
    }

    /// Replace this process with
    /// `$WINE .zwift-bootstrap/ZwiftLauncher.exe ZwiftApp.exe --launcher_version=1.2.0 EXTRA...`,
    /// working dir = install dir. The stub starts the game as its child. Prefers
    /// `ZwiftAppDev.exe` when present. `ble_socket`: where `ble::serve` listens, passed to
    /// the game in `BLE_SOCKET_ENV`.
    ///
    /// An invalid install opens no login window. Reports `Event::Login`, `Event::Graphics`
    /// and `Event::Video`. For video routes it switches off Video Screenshots in the settings
    /// file of the game and gives Wine the Vulkan renderer when Wine needs it (`video`).
    /// With a token from `login` the stub gets it in `TOKEN_ENV`. With no token, `TOKEN_ENV`
    /// is removed, so the stub adds no `--token=` and the game shows its own login screen.
    /// Never an empty value: the game then tries a token login with no credentials and shows
    /// a login error at start.
    pub fn launch(
        &self,
        wine: &Wine,
        ble_socket: Option<&Path>,
        login: &Login,
        extra: &[OsString],
        on_event: &mut dyn FnMut(Event),
    ) -> Result<Infallible, Error> {
        let manifest = match self.layout.load_local() {
            LocalState::Empty { reason, .. } => return Err(self.not_installed(reason)),
            LocalState::Installed { ver_cur, .. } if ver_cur.version == Version::ZERO => {
                return Err(self.not_installed("version 0.0.0 has no game files".into()));
            }
            LocalState::Installed { pending: Pending::Toward(_) | Pending::Unknown, .. } => {
                return Err(self.not_installed("an update was interrupted".into()));
            }
            LocalState::Installed { manifest, .. } => manifest,
        };
        let token = login.token_for_launch(on_event);
        self.install_shims()?;
        let stub = self.install_launcher_stub()?;
        let choice = graphics::apply(&self.layout, &manifest, gpu_test::run)?;
        on_event(Event::Graphics(choice));
        let video = video::apply(wine);
        let exe = if self.layout.install.join("ZwiftAppDev.exe").is_file() {
            "ZwiftAppDev.exe"
        } else {
            "ZwiftApp.exe"
        };
        let mut command = Command::new(&wine.command);
        video.set_renderer(&mut command);
        on_event(Event::Video(video));
        match token {
            Some(token) => command.env(TOKEN_ENV, token.as_json()),
            None => command.env_remove(TOKEN_ENV),
        };
        if let Some(socket) = ble_socket {
            command.env(BLE_SOCKET_ENV, socket);
        }
        let error = command
            .arg(stub)
            .arg(exe)
            .arg(format!("--launcher_version={LAUNCHER_VERSION}"))
            .args(extra)
            .env("WINEPREFIX", &wine.prefix)
            .current_dir(&self.layout.install)
            .exec();
        Err(Error::Io { path: PathBuf::from(&wine.command), source: error })
    }

    /// Windows loads DLLs from the application dir first. A sync deletes only files that a
    /// manifest listed and fetches only files whose manifest entry changed, so a shim stays
    /// until a game update brings a new original, and the next launch writes it again.
    fn install_shims(&self) -> Result<(), Error> {
        for (name, bytes) in SHIMS {
            let path = self.layout.install.join(name);
            if !std::fs::read(&path).is_ok_and(|current| current == *bytes) {
                self.layout.write_install_file(name, bytes).map_err(sync::io_error(&path))?;
            }
        }
        Ok(())
    }

    /// In `.zwift-bootstrap/`, so no manifest path can collide with it.
    fn install_launcher_stub(&self) -> Result<PathBuf, Error> {
        let (name, bytes) = LAUNCHER_STUB;
        let path = self.layout.private(name);
        if !std::fs::read(&path).is_ok_and(|current| current == bytes) {
            self.layout.write_private_file(name, bytes).map_err(sync::io_error(&path))?;
        }
        Ok(path)
    }

    /// The setting that `launch` applies.
    pub fn graphics_setting(&self) -> Result<GraphicsSetting, Error> {
        graphics::read_setting(&self.layout)
    }

    pub fn set_graphics_setting(&self, setting: GraphicsSetting) -> Result<(), Error> {
        graphics::write_setting(&self.layout, setting)
    }

    fn not_installed(&self, reason: String) -> Error {
        Error::NotInstalled { dir: self.layout.install.clone(), reason }
    }
}

/// A game file that `launch` replaced with a shim is not a problem for `verify`.
fn is_shim(path: &RelPath, file: &Path) -> bool {
    SHIMS.iter().any(|(name, bytes)| path.as_str() == *name && std::fs::read(file).is_ok_and(|b| b == *bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_stub_reads_the_token_from_token_env() {
        let wide: Vec<u8> = TOKEN_ENV.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(LAUNCHER_STUB.1.windows(wide.len()).any(|w| w == wide), "{TOKEN_ENV} in UTF-16LE");
    }
}
