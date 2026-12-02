//! Top-level UI-agnostic `OmniFetchEngine` orchestrator and localhost JSON/WebSocket RPC.

pub mod engine;
pub mod rpc;

pub use engine::{EngineConfig, OmniFetchEngine};
pub use rpc::{build_rpc_router, start_rpc_server};
