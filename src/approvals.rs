//! Which MCP clients may connect: the user is asked at every connection.
//!
//! Nothing is remembered. A client only gives its name, which any program of
//! the same user can copy, so a saved approval would let that program in too.

use crate::protocol::{ConfirmChoice, ConfirmParams};

/// Choice ids of the approval question.
pub const ALLOW: &str = "once";
pub const DENY: &str = "no";

/// Maximum characters shown per client field (`name` or `version`) in `ui/confirm`.
pub const MAX_CLIENT_FIELD_CHARS: usize = 64;
/// Fallback label when a client sends an empty or control-only name.
const FALLBACK_CLIENT_NAME: &str = "unknown-client";

/// Whether a `ui/confirm` choice lets the client in; a cancelled or unknown
/// answer denies.
#[must_use]
pub fn is_allowed(choice: Option<&str>) -> bool {
    choice == Some(ALLOW)
}

/// Strips control, line-separator, and bidirectional override characters and
/// truncates to [`MAX_CLIENT_FIELD_CHARS`] characters before display.
#[must_use]
fn sanitize_display(raw: &str) -> String {
    let out: String = raw
        .chars()
        .filter(|&ch| !is_unsafe_display_char(ch))
        .skip_while(|ch| ch.is_whitespace())
        .take(MAX_CLIENT_FIELD_CHARS)
        .collect();
    out.trim_end().to_owned()
}

fn is_unsafe_display_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}' | '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// The question shown in Ruvi for a connecting client.
#[must_use]
pub fn question(client: &str, version: &str) -> ConfirmParams {
    let choice = |id: &str, label: &str, shortcut| ConfirmChoice {
        id: id.to_owned(),
        label: label.to_owned(),
        shortcut,
    };
    let mut label = sanitize_display(client);
    if label.is_empty() {
        FALLBACK_CLIENT_NAME.clone_into(&mut label);
    }
    let version = sanitize_display(version);
    if !version.is_empty() {
        label = format!("{label} {version}");
    }
    ConfirmParams {
        title: "New MCP client".to_owned(),
        message: format!(
            "{label} wants to connect to Ruvi. It could read your open buffers, \
             selection and diagnostics, open files, and propose edits for you to review."
        ),
        choices: vec![
            choice(DENY, "Deny", 'd'),
            choice(ALLOW, "Allow this time", 'a'),
        ],
        cancel_id: DENY.to_owned(),
    }
}

#[cfg(test)]
#[path = "approvals_tests.rs"]
mod tests;
