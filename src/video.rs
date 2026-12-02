//! Video routes for `launch`: the Direct3D renderer that Wine gives the video decoder of the
//! game, and Video Screenshots in the settings file of the game (`prefs.xml`).
//!
//! No other module knows the path of `prefs.xml` or its syntax.

use std::ops::Range;

use roxmltree::Document;

const CAPTURE_ELEMENT: &str = "VIDEO_CAPTURE_ENABLED";
const CAPTURE_OFF: &str = "<VIDEO_CAPTURE_ENABLED>0</VIDEO_CAPTURE_ENABLED>";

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
