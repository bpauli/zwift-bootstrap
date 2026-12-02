//! The Zwift session of the user: what `launch` gives the game, the session file, `login`
//! and `logout`. The login server is in `keycloak`, the login window in `login_window`.
//!
//! The session file `$XDG_STATE_HOME/zwift-bootstrap/session.json` holds one refresh token
//! (`{"refresh_token":"..."}`, mode 0600). It is the only secret on disk: the login window
//! keeps no cookie, and the access token is new at each start.

use std::fmt;
use std::fs;
use std::io;
use std::path::PathBuf;

use crate::keycloak::{self, Grant, Realm, RefreshToken, Reply, Tokens};
use crate::login_window::{self, Answer, Outcome};
use crate::{Error, Event, disk};

pub const DEFAULT_AUTH_URL: &str = "https://secure.zwift.com/auth/realms/zwift/";

pub struct LoginConfig {
    /// `$XDG_STATE_HOME/zwift-bootstrap/session.json`.
    pub session_file: PathBuf,
    /// The URL of the Keycloak realm.
    pub auth_url: String,
    /// The login window helper `zwift-bootstrap-login`.
    pub login_window: PathBuf,
}

/// One user's Zwift session. `new` touches no file and no network.
pub struct Login {
    realm: Realm,
    session_file: PathBuf,
    login_window: PathBuf,
}

/// The body of a Keycloak token response of client Game_Launcher, unchanged, for
/// `--token=`. Never empty, and no NUL, CR or LF, so it is safe in an environment variable
/// and on the Windows command line. Debug shows no value.
pub(crate) struct GameToken(String);

/// What happened to the login. `launch` reports it once as `Event::Login`.
#[derive(Debug, Clone)]
pub enum LoginChoice {
    /// The kept session gave a new token.
    Refreshed,
    /// The user logged in with the login window. The session is kept now.
    LoggedIn,
    /// No token. The game shows its own login screen.
    GameLoginScreen(Fallback),
}

#[derive(Debug, Clone)]
pub enum Fallback {
    WindowClosed,
    /// The login window found no display.
    NoDisplay,
    /// The login window did not start or did not answer, for example because WebKitGTK
    /// is missing.
    WindowUnavailable(String),
    /// No network, a timeout, a server error, or an answer that is not a token response.
    /// The session file stays.
    Unreachable(String),
    /// The login server refused the code, or the redirect had an error in place of a code.
    Refused(String),
}

pub enum LogoutOutcome {
    LoggedOut,
    NotLoggedIn,
}

enum Via {
    Refreshed,
    LoginWindow,
}

/// What the session file holds.
enum Kept {
    Nothing,
    /// The file does not read or is not a session. The next login replaces it.
    Unusable(String),
    Session(RefreshToken),
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SessionFile {
    refresh_token: String,
}

impl Login {
    pub fn new(config: LoginConfig) -> Result<Login, Error> {
        Ok(Login {
            realm: Realm::new(&config.auth_url)?,
            session_file: config.session_file,
            login_window: config.login_window,
        })
    }

    /// Never fails: each problem is `LoginChoice::GameLoginScreen`, sent as `Event::Login`.
    pub(crate) fn token_for_launch(&self, on_event: &mut dyn FnMut(Event)) -> Option<GameToken> {
        match self.start(on_event) {
            Ok((token, via)) => {
                on_event(Event::Login(via.into()));
                Some(token)
            }
            Err(fallback) => {
                on_event(Event::Login(LoginChoice::GameLoginScreen(fallback)));
                None
            }
        }
    }

    /// The same as `launch` does, with no game start.
    pub fn log_in(&self, on_event: &mut dyn FnMut(Event)) -> LoginChoice {
        match self.start(on_event) {
            Ok((_, via)) => via.into(),
            Err(fallback) => LoginChoice::GameLoginScreen(fallback),
        }
    }

    /// Ends the session at the login server, then deletes the file. When the server does not
    /// answer, the file stays, so that a second `logout` can still end the session there.
    pub fn logout(&self) -> Result<LogoutOutcome, Error> {
        match self.read_session() {
            Kept::Nothing => return Ok(LogoutOutcome::NotLoggedIn),
            Kept::Unusable(_) => {}
            Kept::Session(refresh) => match self.realm.logout(&refresh) {
                Reply::Ok(()) | Reply::Refused(_) => {}
                Reply::Unreachable(cause) => return Err(Error::LoginServer(cause)),
            },
        }
        self.remove_session().map_err(|source| Error::Io { path: self.session_file.clone(), source })?;
        Ok(LogoutOutcome::LoggedOut)
    }

    fn start(&self, on_event: &mut dyn FnMut(Event)) -> Result<(GameToken, Via), Fallback> {
        let (tokens, via) = self.acquire(on_event)?;
        let file = SessionFile { refresh_token: tokens.refresh.as_str().to_owned() };
        let json = serde_json::to_string(&file).expect("a struct of one string serializes");
        if let Err(e) = disk::write_secret(&self.session_file, json.as_bytes()) {
            on_event(Event::Warning(format!("cannot keep the Zwift session in {}: {e}", self.session_file.display())));
        }
        Ok((tokens.game, via))
    }

    /// A refused session opens the login window. A server that does not answer does not,
    /// because the login page cannot load either.
    fn acquire(&self, on_event: &mut dyn FnMut(Event)) -> Result<(Tokens, Via), Fallback> {
        match self.read_session() {
            Kept::Nothing => {}
            Kept::Unusable(reason) => on_event(Event::Warning(reason)),
            Kept::Session(refresh) => match self.realm.token(Grant::Refresh(&refresh)) {
                Reply::Ok(tokens) => return Ok((tokens, Via::Refreshed)),
                Reply::Unreachable(cause) => return Err(Fallback::Unreachable(cause)),
                Reply::Refused(_) => {
                    if let Err(e) = self.remove_session() {
                        on_event(Event::Warning(format!("{}: {e}", self.session_file.display())));
                    }
                }
            },
        }
        let code = match login_window::run(&self.login_window, &self.realm.auth_url(), keycloak::REDIRECT_URI) {
            Outcome::Answer(Answer::Redirect(url)) => keycloak::parse_redirect(&url).map_err(Fallback::Refused)?,
            Outcome::Answer(Answer::Closed) => return Err(Fallback::WindowClosed),
            Outcome::Answer(Answer::NoDisplay) => return Err(Fallback::NoDisplay),
            Outcome::Answer(Answer::Unreachable(cause)) => return Err(Fallback::Unreachable(cause)),
            Outcome::Unavailable(cause) => return Err(Fallback::WindowUnavailable(cause)),
        };
        match self.realm.token(Grant::Code(&code)) {
            Reply::Ok(tokens) => Ok((tokens, Via::LoginWindow)),
            Reply::Refused(cause) => Err(Fallback::Refused(cause)),
            Reply::Unreachable(cause) => Err(Fallback::Unreachable(cause)),
        }
    }

    fn read_session(&self) -> Kept {
        let path = self.session_file.display();
        let text = match fs::read_to_string(&self.session_file) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Kept::Nothing,
            Err(e) => return Kept::Unusable(format!("cannot read the Zwift session in {path}: {e}")),
        };
        let refresh = serde_json::from_str::<SessionFile>(&text).ok().and_then(|f| RefreshToken::new(f.refresh_token));
        match refresh {
            Some(refresh) => Kept::Session(refresh),
            None => Kept::Unusable(format!("{path} is not a Zwift session file; log in again")),
        }
    }

    fn remove_session(&self) -> io::Result<()> {
        match fs::remove_file(&self.session_file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

impl From<Via> for LoginChoice {
    fn from(via: Via) -> LoginChoice {
        match via {
            Via::Refreshed => LoginChoice::Refreshed,
            Via::LoginWindow => LoginChoice::LoggedIn,
        }
    }
}

impl GameToken {
    pub(crate) fn new(json: String) -> Option<GameToken> {
        let safe = !json.is_empty() && !json.contains(['\0', '\r', '\n']);
        safe.then_some(GameToken(json))
    }

    pub(crate) fn as_json(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for GameToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GameToken(..)")
    }
}

impl fmt::Display for LoginChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoginChoice::Refreshed => f.write_str("session refreshed"),
            LoginChoice::LoggedIn => f.write_str("logged in with the login window"),
            LoginChoice::GameLoginScreen(fallback) => write!(f, "game login screen ({fallback})"),
        }
    }
}

impl fmt::Display for Fallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fallback::WindowClosed => f.write_str("the login window was closed"),
            Fallback::NoDisplay => f.write_str("no display for the login window"),
            Fallback::WindowUnavailable(cause) => {
                write!(f, "the login window did not start: {cause}; it needs WebKitGTK 4.1")
            }
            Fallback::Unreachable(cause) => write!(f, "cannot reach the Zwift login server: {cause}"),
            Fallback::Refused(cause) => write!(f, "the Zwift login server refused the login: {cause}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_token_is_never_empty_and_never_shows_in_debug() {
        assert!(GameToken::new(String::new()).is_none());
        let token = GameToken::new(r#"{"access_token":"value"}"#.into()).unwrap();
        assert!(!format!("{token:?}").contains("value"));
    }
}
