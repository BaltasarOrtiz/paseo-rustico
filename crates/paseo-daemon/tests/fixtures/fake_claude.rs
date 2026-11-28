//! A stand-in for the `claude` CLI that the integration tests launch instead of the real one.
//!
//! The real binary talks to the Anthropic API with the user's credentials; this one reads the
//! same stream-json lines on stdin and answers with the same shapes, deterministically.

fn main() {}
