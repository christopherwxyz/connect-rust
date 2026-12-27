//! Experimental HTTP/2 protocol core, written from RFC 9113.
//!
//! The core does no I/O, reads no clock and spawns no tasks. `DESIGN.md` says
//! how requirements, models, invariants and tests fit together.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod error;
pub mod flow;
