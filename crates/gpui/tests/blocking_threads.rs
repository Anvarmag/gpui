#![cfg(all(feature = "test-support", not(target_family = "wasm")))]

use gpui::ThreadedDispatcher;
use std::{
    cell::OnceCell,
    sync::{
        Arc,
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    time::Duration,
};

#[test]
fn threads_of_finished_blocking_tasks_exit() {
    thread_local! {
        static DROPPED_AT_THREAD_EXIT: OnceCell<Sender<()>> = const { OnceCell::new() };
    }

    let dispatcher = Arc::new(ThreadedDispatcher::new());
    let session = dispatcher.foreground_session();
    let background = session.executor().background_executor().clone();
    let (sender, exited) = channel();
    background
        .spawn_blocking(move || {
            DROPPED_AT_THREAD_EXIT.with(|cell| cell.set(sender).unwrap());
        })
        .detach();
    dispatcher.run_until_idle(&session);

    assert_eq!(
        exited.recv_timeout(Duration::from_secs(20)),
        Err(RecvTimeoutError::Disconnected),
        "an idle blocking thread did not exit"
    );
}
