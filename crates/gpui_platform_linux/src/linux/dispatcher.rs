use std::{sync::Arc, thread, time::Duration};

use gpui::{
    PlatformDispatcher, Priority, PriorityQueueSender, RunnableVariant, ThreadPriority, TimerQueue,
    run_runnable, spawn_background_threads,
};

/// Ends the process if the task panics, as on macOS and Windows, instead of the thread that
/// ran it.
fn run_background_task(runnable: RunnableVariant) {
    let abort_on_unwind = gpui_util::defer(|| std::process::abort());
    run_runnable(runnable);
    abort_on_unwind.abort();
}

pub(crate) struct LinuxDispatcher {
    timers: Arc<TimerQueue>,
    background_sender: PriorityQueueSender<RunnableVariant>,
    _background_threads: Vec<thread::JoinHandle<()>>,
    main_thread_id: thread::ThreadId,
}

impl LinuxDispatcher {
    pub(crate) fn new() -> Self {
        let (background_sender, timers, background_threads) =
            spawn_background_threads("Worker", "Timer", || {}, run_background_task);

        Self {
            timers,
            background_sender,
            _background_threads: background_threads,
            main_thread_id: thread::current().id(),
        }
    }
}

impl Drop for LinuxDispatcher {
    fn drop(&mut self) {
        self.timers.close();
    }
}

impl PlatformDispatcher for LinuxDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread_id
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        self.background_sender
            .send(priority, runnable)
            .unwrap_or_else(|_| panic!("blocking sender returned without value"));
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        self.timers.schedule_after(duration, runnable);
    }

    fn dispatch_after_cancellable(
        &self,
        duration: Duration,
        runnable: RunnableVariant,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        self.timers.schedule_after_cancellable(duration, runnable)
    }

    fn spawn_dedicated_thread(
        &self,
        name: String,
        priority: ThreadPriority,
        body: Box<dyn FnOnce() + Send>,
    ) -> anyhow::Result<()> {
        thread::Builder::new().name(name).spawn(move || {
            match priority {
                ThreadPriority::Normal
                | ThreadPriority::UserInteractive
                | ThreadPriority::Utility => {}
                ThreadPriority::High => set_high_thread_priority(),
            }
            body();
        })?;
        Ok(())
    }
}

// libc does not expose pthread_setschedparam on illumos.
#[cfg(target_os = "illumos")]
fn set_high_thread_priority() {}

#[cfg(not(target_os = "illumos"))]
fn set_high_thread_priority() {
    use std::mem::MaybeUninit;

    // SAFETY: All sched_param members are valid when initialized to zero.
    let mut param = unsafe { MaybeUninit::<libc::sched_param>::zeroed().assume_init() };
    param.sched_priority = 65;
    // SAFETY: The current thread is live and param is initialized for SCHED_FIFO.
    let result =
        unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) };
    if result != 0 {
        log::warn!(
            "failed to set realtime thread priority: {}",
            std::io::Error::from_raw_os_error(result)
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::platform::LinuxCommon;
    use calloop::PostAction;
    use futures::{FutureExt as _, channel::oneshot};
    use gpui::ForegroundSession;
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Instant,
    };

    /// Hands the runnables of spawned tasks to the test.
    struct Capture(mpsc::Sender<RunnableVariant>);

    impl PlatformDispatcher for Capture {
        fn is_main_thread(&self) -> bool {
            true
        }
        fn dispatch(&self, runnable: RunnableVariant, _: Priority) {
            self.0.send(runnable).unwrap();
        }
        fn dispatch_after(&self, _: Duration, _: RunnableVariant) {
            unreachable!()
        }
        fn spawn_dedicated_thread(
            &self,
            _: String,
            _: ThreadPriority,
            _: Box<dyn FnOnce() + Send>,
        ) -> anyhow::Result<()> {
            unreachable!()
        }
    }

    #[test]
    fn timers_wake_in_deadline_order_and_stop_on_drop() {
        let (capture, tasks) = mpsc::channel();
        let executor = gpui::BackgroundExecutor::new(Arc::new(Capture(capture)));
        let (tx, rx) = mpsc::channel();
        let task = |id| {
            let tx = tx.clone();
            executor.spawn(async move { tx.send(id).unwrap() }).detach();
            tasks.recv().unwrap()
        };
        let mut dispatcher = LinuxDispatcher::new();
        dispatcher.dispatch_after(Duration::from_secs(60), task(4));
        dispatcher.dispatch_after(Duration::MAX, task(5));
        dispatcher.dispatch_after(Duration::ZERO, task(0));
        let timeout = Duration::from_secs(5);
        assert_eq!(rx.recv_timeout(timeout).unwrap(), 0);
        thread::sleep(Duration::from_millis(10));

        let due = Instant::now() + Duration::from_millis(50);
        dispatcher.timers.schedule_at(Some(due), task(2));
        dispatcher.timers.schedule_at(Some(due), task(3));
        dispatcher.dispatch_after(Duration::ZERO, task(1));
        for id in 1..=3 {
            assert_eq!(rx.recv_timeout(timeout).unwrap(), id);
        }

        let timer = dispatcher._background_threads.pop().unwrap();
        drop(dispatcher);
        drop(tx);
        assert_eq!(
            rx.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        timer.join().unwrap();
    }

    #[test]
    fn a_panic_in_a_background_task_ends_the_process() {
        use std::os::unix::process::ExitStatusExt as _;

        const PLACE: &str = "GPUI_TEST_PANICKING_THREAD";
        const NAME: &str =
            "linux::dispatcher::tests::a_panic_in_a_background_task_ends_the_process";

        if let Ok(place) = std::env::var(PLACE) {
            run_panicking_task(&place);
            return;
        }
        for place in ["worker", "timer"] {
            #[allow(clippy::disallowed_methods, reason = "a test that waits for its child")]
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env(PLACE, place)
                .status()
                .unwrap();
            assert_eq!(status.signal(), Some(libc::SIGABRT), "{place}: {status}");
        }
    }

    fn run_panicking_task(place: &str) {
        let dispatcher = LinuxDispatcher::new();
        let (capture, tasks) = mpsc::channel();
        gpui::BackgroundExecutor::new(Arc::new(Capture(capture)))
            .spawn(async { panic!("expected") })
            .detach();
        let runnable = tasks.recv().unwrap();
        match place {
            "worker" => dispatcher.dispatch(runnable, Priority::Medium),
            "timer" => dispatcher.dispatch_after(Duration::ZERO, runnable),
            place => unreachable!("{place}"),
        }
        // The panic ends the process during this wait. Without that, the child exits normally.
        let (_open, never) = mpsc::channel::<()>();
        never.recv_timeout(Duration::from_secs(10)).unwrap_err();
    }
    struct CountingSource<S> {
        inner: S,
        process_calls: Arc<AtomicUsize>,
    }

    impl<S: calloop::EventSource> calloop::EventSource for CountingSource<S> {
        type Event = S::Event;
        type Metadata = S::Metadata;
        type Ret = S::Ret;
        type Error = S::Error;

        fn process_events<F>(
            &mut self,
            readiness: calloop::Readiness,
            token: calloop::Token,
            callback: F,
        ) -> Result<PostAction, Self::Error>
        where
            F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
        {
            self.process_calls.fetch_add(1, Ordering::Relaxed);
            self.inner.process_events(readiness, token, callback)
        }

        fn register(
            &mut self,
            poll: &mut calloop::Poll,
            token_factory: &mut calloop::TokenFactory,
        ) -> calloop::Result<()> {
            self.inner.register(poll, token_factory)
        }

        fn reregister(
            &mut self,
            poll: &mut calloop::Poll,
            token_factory: &mut calloop::TokenFactory,
        ) -> calloop::Result<()> {
            self.inner.reregister(poll, token_factory)
        }

        fn unregister(&mut self, poll: &mut calloop::Poll) -> calloop::Result<()> {
            self.inner.unregister(poll)
        }
    }

    #[test]
    fn calloop_delivers_foreground_work_and_releases_it_on_teardown() {
        let mut event_loop = calloop::EventLoop::try_new().unwrap();
        let handle = event_loop.handle();
        let (common, ping, power) = LinuxCommon::new(event_loop.get_signal());
        let common = Rc::new(RefCell::new(common));
        let tokens = LinuxCommon::register_sources(&common, &handle, ping, power).unwrap();
        let executor = common.borrow().foreground_executor.clone();

        let mut ran = executor.spawn(async { 42 });
        assert!(!ran.is_ready());
        event_loop.dispatch(Some(Duration::ZERO), &mut ()).unwrap();
        assert_eq!((&mut ran).now_or_never(), Some(42));

        let (sent, received) = oneshot::channel::<()>();
        let queued = executor.spawn(async move { drop(sent) });
        for token in tokens {
            handle.remove(token);
        }
        drop(common);
        assert_eq!(queued.fallible().now_or_never(), Some(None));
        assert!(received.now_or_never().unwrap().is_err());
    }

    #[test]
    fn calloop_drains_a_burst_in_order_without_a_spurious_rewake() {
        let mut event_loop = calloop::EventLoop::try_new().unwrap();
        let (ping, source) = calloop::ping::make_ping().unwrap();
        let session = Rc::new(ForegroundSession::with_wake(
            Arc::new(LinuxDispatcher::new()),
            move || ping.ping(),
        ));
        let process_calls = Arc::new(AtomicUsize::new(0));
        let source = CountingSource {
            inner: source,
            process_calls: process_calls.clone(),
        };
        event_loop
            .handle()
            .insert_source(source, {
                let session = session.clone();
                move |(), &mut (), &mut ()| {
                    for _ in 0..session.pending_turns() {
                        assert!(session.turn());
                    }
                    session.rearm_or_wake();
                }
            })
            .unwrap();

        let executor = session.executor();
        let polled = Rc::new(RefCell::new(Vec::new()));
        for (first, last, expected_calls) in [(0, 64, 1), (64, 67, 2)] {
            for index in first..last {
                let polled = polled.clone();
                executor
                    .spawn(async move { polled.borrow_mut().push(index) })
                    .detach();
            }
            event_loop.dispatch(Some(Duration::ZERO), &mut ()).unwrap();
            assert_eq!(*polled.borrow(), (0..last).collect::<Vec<_>>());
            assert_eq!(process_calls.load(Ordering::Relaxed), expected_calls);
            event_loop.dispatch(Some(Duration::ZERO), &mut ()).unwrap();
            assert_eq!(process_calls.load(Ordering::Relaxed), expected_calls);
        }
    }

    #[test]
    fn calloop_delivers_concurrent_sends_without_lost_wakeups() {
        const THREADS: usize = 4;
        const PER_THREAD: usize = 500;
        const TOTAL: usize = THREADS * PER_THREAD;

        let mut event_loop = calloop::EventLoop::try_new().unwrap();
        let (common, ping, power) = LinuxCommon::new(event_loop.get_signal());
        let common = Rc::new(RefCell::new(common));
        let handle = event_loop.handle();
        let tokens = LinuxCommon::register_sources(&common, &handle, ping, power).unwrap();
        let foreground = common.borrow().foreground_executor.to_send();
        let received = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let workers = (0..THREADS)
            .map(|thread_id| {
                let foreground = foreground.clone();
                let received = received.clone();
                thread::spawn(move || {
                    for sequence in 0..PER_THREAD {
                        let received = received.clone();
                        foreground
                            .spawn(async move {
                                received.lock().push((thread_id, sequence));
                            })
                            .detach();
                    }
                })
            })
            .collect::<Vec<_>>();

        let deadline = Instant::now() + Duration::from_secs(5);
        while received.lock().len() < TOTAL && Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            event_loop
                .dispatch(Some(remaining.min(Duration::from_secs(2))), &mut ())
                .unwrap();
        }
        for worker in workers {
            worker.join().unwrap();
        }

        let received = received.lock();
        assert_eq!(
            received.len(),
            TOTAL,
            "all turns must run before sender drop"
        );
        for thread_id in 0..THREADS {
            assert!(
                received
                    .iter()
                    .filter(|&&(id, _)| id == thread_id)
                    .map(|&(_, sequence)| sequence)
                    .eq(0..PER_THREAD)
            );
        }
        for token in tokens {
            handle.remove(token);
        }
    }
}
