use super::*;
use windows::Win32::UI::WindowsAndMessaging::HWND_MESSAGE;

#[test]
fn failed_foreground_post_allows_another_wake() {
    let queue = ForegroundQueue::new(HWND_MESSAGE, 0);
    assert!(queue.dispatcher.post_wake().is_err());

    let completed = std::rc::Rc::new(std::cell::Cell::new(0));
    for expected in [1, 2] {
        let completed_task = completed.clone();
        queue
            .executor()
            .spawn(async move {
                completed_task.set(expected);
            })
            .detach();
        assert!(queue.dispatcher.wake_lost.load(SeqCst));
        queue.recover_lost_wake(Duration::from_secs(1), || true);
        assert_eq!(completed.get(), expected);
        assert!(!queue.dispatcher.wake_lost.load(SeqCst));
    }
}
