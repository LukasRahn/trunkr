//! Speaking to MCP servers at an address (the MCP library's, `trunkr_core::mcp_library`), UI-free:
//! [`http`] is one message and its answer over Streamable HTTP, [`probe`] the test of an address
//! for its row in the Library, and [`bridge`] an agent's MCP on stdio passed on to an address, which
//! the helper runs. Used by the app and by the helper; neither signs in here: a message carries the
//! headers it is given.
//!
//! The protocol has two ways by now, and both are spoken: up to 2025-11-25 an `initialize` opens a
//! session, which each message names and a stream of the server's own goes with; since 2026-07-28
//! each message says its version itself, and its headers repeat what it asks for.

pub mod bridge;
pub mod http;
pub mod probe;
mod tcp;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
