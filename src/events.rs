//! Thread-local input queue.
//!
//! Window procedures never mutate application state. They only enqueue plain
//! events. The main loop drains the queue after `DispatchMessageW`, which also
//! makes modal Win32 loops (context menus) safe: messages arriving during the
//! menu's own message pump are handled on the next iteration.

use std::cell::RefCell;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserEvent {
    Timer(u32),
    Paint,
    MouseMove { x: i32, y: i32 },
    MouseLeave,
    LeftButtonDown { x: i32, y: i32 },
    LeftButtonUp { x: i32, y: i32 },
    RightButtonUp,
    CaptureChanged,
    FocusLost,
    KeyDown(u32),
    CloseRequested,
    DisplayChanged,
    SettingsChanged,
    DpiChanged(u32),
    TrayLeftClick,
    TrayRightClick,
    ShowExisting,
    TaskbarCreated,
}

thread_local! {
    static QUEUE: RefCell<VecDeque<UserEvent>> = const { RefCell::new(VecDeque::new()) };
}

pub fn push(event: UserEvent) {
    QUEUE.with(|queue| queue.borrow_mut().push_back(event));
}

pub fn drain() -> Vec<UserEvent> {
    QUEUE.with(|queue| queue.borrow_mut().drain(..).collect())
}

pub fn discard(predicate: impl Fn(&UserEvent) -> bool) {
    QUEUE.with(|queue| queue.borrow_mut().retain(|event| !predicate(event)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drains_fifo_and_discards_selected_events() {
        let _ = drain();
        push(UserEvent::Paint);
        push(UserEvent::MouseLeave);
        push(UserEvent::TrayLeftClick);
        assert_eq!(
            drain(),
            vec![
                UserEvent::Paint,
                UserEvent::MouseLeave,
                UserEvent::TrayLeftClick
            ]
        );
        push(UserEvent::FocusLost);
        push(UserEvent::Paint);
        discard(|event| matches!(event, UserEvent::FocusLost));
        assert_eq!(drain(), vec![UserEvent::Paint]);
    }
}
