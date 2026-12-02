//! Top-level UI-agnostic `OmniFetchEngine` orchestrator, localhost RPC, scheduler, and Native Messaging.

pub mod engine;
pub mod native_messaging;
pub mod rpc;
pub mod scheduler;

pub use engine::{EngineConfig, OmniFetchEngine};
pub use native_messaging::{
    NativeMessageRequest, NativeMessageResponse, read_native_message, write_native_message,
};
pub use rpc::{build_rpc_router, start_rpc_server};
pub use scheduler::{PowerAction, ScheduleWindow, current_utc_minute_of_day, execute_power_action};
