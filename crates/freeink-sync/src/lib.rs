//! What every client of FreeInk Cloud needs: messages, encryption, merging and the order in which
//! things happen. It has no network, database or threads: the program brings them.
//!
//! Notes are JSON here, not types, so that nothing is lost which only a newer FreeInk knows.

pub mod api;
pub mod client;
pub mod content;
pub mod crypto;
pub mod files;
pub mod merge;
pub mod share;
pub mod wire;

use wire::{Failure, Problem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The server cannot be reached. Try again later.
    Offline(String),
    /// The server said no.
    Refused(Problem, String, Vec<wire::Hash>),
    /// Something that was received or stored cannot be right.
    Damaged(&'static str),
    /// Only a newer FreeInk can read this.
    TooNew,
    /// The library of the program failed.
    Library(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Offline(why) => write!(f, "The server cannot be reached: {why}"),
            Self::Refused(_, message, _) => f.write_str(message),
            Self::Damaged(what) => write!(f, "Damaged: {what}"),
            Self::TooNew => f.write_str("This was written by a newer FreeInk"),
            Self::Library(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        Self::Refused(failure.error, failure.message, failure.objects)
    }
}
