use std::future::Future;

use gpui::{App, AppContext, Global, Task};
use tokio::runtime::Handle;

/// Global Tokio runtime handle embedded into GPUI for `OmniFetchEngine`.
pub struct GlobalTokio {
    pub handle: Handle,
}

impl Global for GlobalTokio {}

/// Initializes a lightweight multi-threaded Tokio runtime and registers it in GPUI globals.
pub fn init_tokio(cx: &mut App) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("failed to initialize Tokio runtime");

    cx.set_global(GlobalTokio {
        handle: runtime.handle().clone(),
    });
    std::mem::forget(runtime);
}

/// Spawns a Tokio future from a GPUI `App` context and bridges its result back as a GPUI `Task`.
pub struct Tokio;

impl Tokio {
    pub fn spawn<Fut, R>(cx: &App, future: Fut) -> Task<Result<R, tokio::task::JoinError>>
    where
        Fut: Future<Output = R> + Send + 'static,
        R: Send + 'static,
    {
        let handle = cx.global::<GlobalTokio>().handle.clone();
        let join_handle = handle.spawn(future);
        cx.background_spawn(join_handle)
    }
}
