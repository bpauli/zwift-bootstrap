//! The Zwift login server (Keycloak, OpenID Connect) as the official launcher uses it:
//! public client `Game_Launcher`, redirect URI `http://zwift/`, no secret, no PKCE.
//! ureq and the JSON of the server stay here.

use std::fmt;
use std::io::Read;
use std::time::Duration;

use crate::Error;
use crate::login::GameToken;

const CLIENT_ID: &str = "Game_Launcher";
/// The only redirect URI that Keycloak accepts for Game_Launcher. Never loaded.
pub(crate) const REDIRECT_URI: &str = "http://zwift/";
const BODY_MAX: u64 = 64 * 1024;

pub(crate) struct Realm {
    agent: ureq::Agent,
    /// `http(s)://...`, always ends with `/`.
    base: String,
}

pub(crate) struct RefreshToken(String);

pub(crate) struct AuthCode(String);

pub(crate) struct Tokens {
    pub game: GameToken,
    pub refresh: RefreshToken,
}

pub(crate) enum Grant<'a> {
    Refresh(&'a RefreshToken),
    Code(&'a AuthCode),
}

/// One request, one attempt.
pub(crate) enum Reply<T> {
    Ok(T),
    /// HTTP 400 or 401: the server refused the token or the code.
    Refused(String),
    /// No connection, a timeout, another status, or a body that is not a token response.
    Unreachable(String),
}

#[derive(serde::Deserialize)]
struct Wire {
    access_token: String,
    refresh_token: String,
}

#[derive(serde::Deserialize)]
struct Refusal {
    error: String,
    error_description: Option<String>,
}

impl Refusal {
    fn text(self) -> String {
        match self.error_description {
            Some(description) if !description.is_empty() => format!("{}, {description}", self.error),
            _ => self.error,
        }
    }
}

impl RefreshToken {
    pub(crate) fn new(value: String) -> Option<RefreshToken> {
        (!value.is_empty()).then_some(RefreshToken(value))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RefreshToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RefreshToken(..)")
    }
}

impl fmt::Debug for AuthCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthCode(..)")
    }
}

impl Realm {
    pub(crate) fn new(base: &str) -> Result<Realm, Error> {
        let has_host = |rest: &str| !rest.is_empty() && !rest.starts_with('/');
        let valid = base.strip_prefix("https://").or_else(|| base.strip_prefix("http://"));
        if !valid.is_some_and(has_host) {
            return Err(Error::AuthUrl(base.to_owned()));
        }
        let mut base = base.to_owned();
        if !base.ends_with('/') {
            base.push('/');
        }
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .user_agent(concat!("zwift-bootstrap/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Ok(Realm { agent, base })
    }

    /// The login page. It ends with a redirect to `REDIRECT_URI` with a `code`.
    pub(crate) fn auth_url(&self) -> String {
        format!(
            "{}protocol/openid-connect/auth?client_id={CLIENT_ID}&redirect_uri=http%3A%2F%2Fzwift%2F&login=true&response_type=code",
            self.base
        )
    }

    /// Keeps the response body unchanged as the `GameToken`, because the game reads more
    /// fields than `Wire` has.
    pub(crate) fn token(&self, grant: Grant<'_>) -> Reply<Tokens> {
        let form = match grant {
            Grant::Refresh(refresh) => {
                vec![("grant_type", "refresh_token"), ("client_id", CLIENT_ID), ("refresh_token", refresh.as_str())]
            }
            Grant::Code(code) => vec![
                ("grant_type", "authorization_code"),
                ("client_id", CLIENT_ID),
                ("code", code.0.as_str()),
                ("redirect_uri", REDIRECT_URI),
            ],
        };
        match self.post("token", form) {
            Reply::Ok((200, body)) => match tokens(body) {
                Some(tokens) => Reply::Ok(tokens),
                None => Reply::Unreachable("the answer is not a token response".into()),
            },
            Reply::Ok((status, body)) => refused_or_unreachable(status, &body),
            Reply::Refused(e) => Reply::Refused(e),
            Reply::Unreachable(e) => Reply::Unreachable(e),
        }
    }

    /// Ends the session of `refresh` at the server.
    pub(crate) fn logout(&self, refresh: &RefreshToken) -> Reply<()> {
        match self.post("logout", [("client_id", CLIENT_ID), ("refresh_token", refresh.as_str())]) {
            Reply::Ok((200 | 204, _)) => Reply::Ok(()),
            Reply::Ok((status, body)) => refused_or_unreachable(status, &body),
            Reply::Refused(e) => Reply::Refused(e),
            Reply::Unreachable(e) => Reply::Unreachable(e),
        }
    }

    /// `Ok((status, body))` for each status. The error text never holds the form.
    fn post<'a>(&self, endpoint: &str, form: impl IntoIterator<Item = (&'a str, &'a str)>) -> Reply<(u16, String)> {
        let url = format!("{}protocol/openid-connect/{endpoint}", self.base);
        let response = match self.agent.post(&url).send_form(form) {
            Ok(response) => response,
            Err(e) => return Reply::Unreachable(e.to_string()),
        };
        let status = response.status().as_u16();
        let mut body = String::new();
        match response.into_body().into_reader().take(BODY_MAX).read_to_string(&mut body) {
            Ok(_) => Reply::Ok((status, body)),
            Err(e) => Reply::Unreachable(format!("HTTP {status}, reading the body: {e}")),
        }
    }
}

fn tokens(body: String) -> Option<Tokens> {
    let wire: Wire = serde_json::from_str(&body).ok()?;
    let refresh = RefreshToken::new(wire.refresh_token)?;
    if wire.access_token.is_empty() {
        return None;
    }
    Some(Tokens { game: GameToken::new(body)?, refresh })
}

fn refused_or_unreachable<T>(status: u16, body: &str) -> Reply<T> {
    match status {
        400 | 401 => Reply::Refused(
            serde_json::from_str::<Refusal>(body).map_or_else(|_| format!("HTTP {status}"), Refusal::text),
        ),
        _ => Reply::Unreachable(format!("HTTP {status}")),
    }
}

/// `http://zwift/?session_state=..&iss=..&code=..` gives the code. `error=..` gives
/// `Err(error, error_description)`. The error text never holds the URL, which can hold a code.
pub(crate) fn parse_redirect(url: &str) -> Result<AuthCode, String> {
    let Some(rest) = url.strip_prefix(REDIRECT_URI) else {
        return Err(format!("the login window did not go to {REDIRECT_URI}"));
    };
    let query = rest.split_once('#').map_or(rest, |(query, _)| query);
    let query = query.strip_prefix('?').unwrap_or(query);
    let decode = |value: &str| {
        percent_encoding::percent_decode_str(&value.replace('+', " ")).decode_utf8_lossy().into_owned()
    };
    let field = |name: &str| {
        query.split('&').find_map(|pair| pair.split_once('=').filter(|(key, _)| *key == name).map(|(_, v)| decode(v)))
    };
    if let Some(error) = field("error") {
        let description = field("error_description").filter(|d| !d.is_empty());
        return Err(description.map_or_else(|| error.clone(), |d| format!("{error}, {d}")));
    }
    match field("code").filter(|code| !code.is_empty()) {
        Some(code) => Ok(AuthCode(code)),
        None => Err(format!("the redirect to {REDIRECT_URI} has no code")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(url: &str) -> Result<String, String> {
        parse_redirect(url).map(|code| code.0)
    }

    #[test]
    fn the_code_of_a_redirect_is_percent_decoded() {
        let url = "http://zwift/?session_state=s-1&iss=https%3A%2F%2Fsecure.zwift.com&code=a.b%2Bc-d";
        assert_eq!(code(url), Ok("a.b+c-d".into()));
    }

    #[test]
    fn an_error_redirect_gives_the_error_and_no_code() {
        let url = "http://zwift/?error=access_denied&error_description=User+denied&code=x";
        assert_eq!(code(url), Err("access_denied, User denied".into()));
        assert_eq!(code("http://zwift/?error=login_required"), Err("login_required".into()));
    }

    #[test]
    fn another_url_or_no_code_is_an_error_without_the_url() {
        let urls = ["http://other/?code=secret-code", "http://zwift/?state=x", "http://zwift/?code=", "http://zwiftx/?code=secret-code"];
        for url in urls {
            let error = code(url).unwrap_err();
            assert!(!error.contains("secret-code"), "{url}: {error}");
        }
    }

    #[test]
    fn a_token_response_needs_both_tokens_and_no_line_break() {
        let good = r#"{"access_token": "a", "refresh_token": "r", "expires_in": 21600}"#;
        let parsed = tokens(good.into()).unwrap();
        assert_eq!((parsed.game.as_json(), parsed.refresh.as_str()), (good, "r"));
        for bad in [
            r#"{"access_token": "a"}"#,
            r#"{"access_token": "a", "refresh_token": ""}"#,
            r#"{"access_token": "", "refresh_token": "r"}"#,
            "{\"access_token\": \"a\",\n\"refresh_token\": \"r\"}",
            "{\"access_token\": \"a\", \"refresh_token\": \"r\"}\r",
            "not json",
        ] {
            assert!(tokens(bad.into()).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_token_value_never_shows_in_debug() {
        let text = format!("{:?} {:?}", RefreshToken("refresh-value".into()), AuthCode("code-value".into()));
        assert!(!text.contains("value"), "{text}");
    }

    #[test]
    fn the_auth_url_asks_game_launcher_for_a_code() {
        let realm = Realm::new("https://secure.zwift.com/auth/realms/zwift").unwrap();
        assert_eq!(
            realm.auth_url(),
            "https://secure.zwift.com/auth/realms/zwift/protocol/openid-connect/auth?client_id=Game_Launcher&redirect_uri=http%3A%2F%2Fzwift%2F&login=true&response_type=code"
        );
        for bad in ["ftp://x/", "secure.zwift.com/", "https://", ""] {
            assert!(Realm::new(bad).is_err(), "{bad:?}");
        }
    }
}
