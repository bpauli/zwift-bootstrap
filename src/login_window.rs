//! The process boundary to `zwift-bootstrap-login`, the web view helper. The helper shows
//! one page and writes one `Answer` line on stdout. It knows nothing about Zwift.
//!
//! Public because the helper binary writes the line with the same `Answer` type that the
//! main binary reads, so the two sides cannot drift.

/// The helper's one stdout line.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// `redirect <url>`: the web view tried to go to a URL with the redirect prefix. The
    /// helper did not load it.
    Redirect(String),
    /// `closed`: the user closed the window.
    Closed,
    /// `no-display`: GTK found no display.
    NoDisplay,
    /// `unreachable <reason>`: a page did not load.
    Unreachable(String),
}

impl Answer {
    pub fn to_line(&self) -> String {
        match self {
            Answer::Redirect(url) => format!("redirect {url}"),
            Answer::Closed => "closed".to_owned(),
            Answer::NoDisplay => "no-display".to_owned(),
            Answer::Unreachable(reason) => format!("unreachable {}", reason.replace(['\r', '\n'], " ")),
        }
    }

    pub fn parse(line: &str) -> Option<Answer> {
        let line = line.strip_suffix('\n').unwrap_or(line);
        match line.split_once(' ') {
            Some(("redirect", url)) if !url.is_empty() => Some(Answer::Redirect(url.to_owned())),
            Some(("unreachable", reason)) => Some(Answer::Unreachable(reason.to_owned())),
            None if line == "closed" => Some(Answer::Closed),
            None if line == "no-display" => Some(Answer::NoDisplay),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_answer_reads_back_from_its_line() {
        let answers = [
            Answer::Redirect("http://zwift/?session_state=s&code=a.b-c".into()),
            Answer::Closed,
            Answer::NoDisplay,
            Answer::Unreachable("Could not resolve host".into()),
        ];
        for answer in answers {
            assert_eq!(Answer::parse(&format!("{}\n", answer.to_line())), Some(answer));
        }
    }

    #[test]
    fn a_reason_with_a_line_break_stays_on_one_line() {
        let line = Answer::Unreachable("one\ntwo".into()).to_line();
        assert_eq!(Answer::parse(&line), Some(Answer::Unreachable("one two".into())));
    }

    #[test]
    fn other_lines_are_no_answer() {
        for line in ["", "redirect", "redirect ", "closed now", "no-display x", "Closed", "ok"] {
            assert_eq!(Answer::parse(line), None, "{line:?}");
        }
    }
}
