//! Terminal presentation. The rich interactive layer (ratatui/crossterm) is
//! behind the `tui` feature; without it, output stays plain and `setup` uses
//! its built-in text prompts.

#[cfg(feature = "tui")]
mod rich;
#[cfg(feature = "tui")]
pub(crate) use rich::*;

#[cfg(not(feature = "tui"))]
mod plain;
#[cfg(not(feature = "tui"))]
pub(crate) use plain::*;

use std::fmt;
use std::io::{self, Write};

/// Write one line to stderr, ignoring failure. Stderr carries only progress
/// and diagnostics. `eprintln!` panics when its reader is gone (`2>&1 | head`,
/// or a harness that closed the pipe), which stopped a journaled add midway
/// and turned every exit code into 101. A failed stderr write has nowhere left
/// to be reported, so the command carries on and its exit code still speaks.
pub(crate) fn print_stderr(args: fmt::Arguments<'_>) {
    let _ = writeln!(io::stderr().lock(), "{args}");
}
