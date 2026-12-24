//! ACP, the Agent Client Protocol (agentclientprotocol.com, #360), from the client's side and
//! without UI: a coding agent runs as a child process and talks JSON-RPC over its stdio; the
//! client sends prompts and draws what the agent reports (messages, thoughts, tool calls, the
//! plan) and answers its permission requests. Unlike a terminal pane, the agent draws nothing
//! itself: an agent pane is this crate's [`Session`] on screen.
//!
//! [`rpc`] is the wire, [`transcript`] what the agent's updates build, [`session`] the protocol's
//! order (initialize, sign-in, session, turns), [`process`] the agent's process and its pipes,
//! [`agents`] the agents known and where they are installed, [`demo`] a scripted agent for a
//! debug build and the tests.

pub mod agents;
pub mod demo;
pub mod process;
pub mod rpc;
pub mod session;
pub mod transcript;

pub use session::{Phase, Session, Status};
