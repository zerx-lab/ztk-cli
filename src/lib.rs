//! Shapes coding-agent tool output: classify, rank lines with the edge17 service, keep what the call needs.
//!
//! `shape` is a port of the Spotlight shaping code of oh-my-pi 19.8.14 (MIT, see LICENSE-omp). It knows nothing about
//! hosts, the network or storage. `engine` runs it for one tool call of a recorded session.

pub mod archive;
pub mod cli;
pub mod cloud;
pub mod config;
pub mod engine;
pub mod hosts;
mod platform;
pub mod proto;
pub mod redact;
pub mod scorer;
pub mod shape;
pub mod store;
pub mod text;
pub mod tui;
pub mod types;
