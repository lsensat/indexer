use std::cell::{Cell, RefCell};

#[derive(Clone, Copy)]
pub enum WorkerReply {
    Scan = 1,
    Taskbar = 2,
    Picker = 4,
}

#[derive(Default)]
pub struct WorkerReplies(Cell<u8>);

impl WorkerReplies {
    pub fn notify(&self, source: WorkerReply) {
        self.0.set(self.0.get() | source as u8);
    }

    pub fn drain<T>(&self, state: &RefCell<Option<T>>, mut apply: impl FnMut(&mut T, WorkerReply)) {
        if self.0.get() == 0 {
            return;
        }
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        let Some(state) = state.as_mut() else { return };
        loop {
            let ready = self.0.replace(0);
            if ready == 0 {
                break;
            }
            for source in [WorkerReply::Scan, WorkerReply::Taskbar, WorkerReply::Picker] {
                if ready & source as u8 != 0 {
                    apply(state, source);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn replies_delivered_during_a_reentrant_dispatch_keep_their_wake() {
        let (sender, receiver) = mpsc::channel();
        let state = RefCell::new(Some((receiver, Vec::new())));
        let pending = WorkerReplies::default();
        let drain = || {
            pending.drain(&state, |(receiver, received), _| {
                received.extend(receiver.try_iter());
            })
        };

        {
            let borrowed = state.borrow_mut();
            sender.send(1).unwrap();
            pending.notify(WorkerReply::Picker);
            drain();
            sender.send(2).unwrap();
            pending.notify(WorkerReply::Picker);
            drain();
            assert!(borrowed.as_ref().unwrap().1.is_empty());
        }

        // Returning from the enclosing handler is enough to deliver both replies.
        drain();
        assert_eq!(state.borrow().as_ref().unwrap().1, [1, 2]);
        drain();
        assert_eq!(state.borrow().as_ref().unwrap().1, [1, 2]);
    }

    #[test]
    fn draining_a_reply_preserves_notifications_from_nested_dispatch() {
        let pending = WorkerReplies::default();
        let state = RefCell::new(Some(Vec::new()));
        pending.notify(WorkerReply::Scan);
        pending.drain(&state, |received, source| {
            received.push(source as u8);
            if matches!(source, WorkerReply::Scan) {
                pending.notify(WorkerReply::Taskbar);
                // Win32 callbacks can enter while the outer drain still borrows state.
                pending.drain(&state, |_, _| unreachable!());
            }
        });
        assert_eq!(state.borrow().as_deref().unwrap(), [1, 2]);
    }
}
