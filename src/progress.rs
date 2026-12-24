//! One line on stderr for each step, so that a long run does not look stuck. The verdict stays alone on stdout.

use std::io::Write;

use crate::summary::one_line;

/// A closed stderr is no reason to stop a run.
pub fn say(text: &str) {
    let _ = writeln!(std::io::stderr().lock(), "{}", one_line(text));
}
