//! Timer support (`setTimeout` / `setInterval` / `requestAnimationFrame`)

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::task::Waker;

use boa_engine::JsValue;
use boa_engine::object::JsObject;
use web_time::{Duration, Instant};

pub(crate) struct Timer {
    pub id: u64,
    pub deadline: Instant,
    /// `Some` for `setInterval` timers, which reschedule themselves.
    pub interval: Option<Duration>,
    pub callback: JsObject,
    pub args: TimerArgs,
}

#[derive(Clone)]
pub(crate) enum TimerArgs {
    Values(Vec<JsValue>),
    FrameTimestamp,
}

struct ScheduledTimer {
    seq: u64,
    timer: Timer,
}

#[derive(Default)]
pub(crate) struct TimerQueue {
    next_id: u64,
    next_seq: u64,
    entries: HashMap<u64, ScheduledTimer>,
    /// Min-heap ordered by `(deadline, seq, id)`. Invariant: the top entry is
    /// always live (matches `entries[id].seq`), or the heap is empty.
    heap: BinaryHeap<Reverse<(Instant, u64, u64)>>,
}

impl TimerQueue {
    pub(crate) fn add(
        &mut self,
        now: Instant,
        delay: Duration,
        interval: Option<Duration>,
        callback: JsObject,
        args: TimerArgs,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let deadline = now + delay;
        self.insert_entry(Timer {
            id,
            deadline,
            interval,
            callback,
            args,
        });
        id
    }

    pub(crate) fn remove(&mut self, id: u64) {
        if self.entries.remove(&id).is_none() {
            return;
        }
        self.discard_stale_top();
        let compact_threshold = self.entries.len().saturating_mul(2).max(64);
        if self.heap.len() > compact_threshold {
            self.heap.retain(|Reverse((_, seq, entry_id))| {
                self.entries
                    .get(entry_id)
                    .is_some_and(|entry| entry.seq == *seq)
            });
        }
    }

    /// The deadline of the timer which is due soonest (if any)
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.heap.peek().map(|Reverse((deadline, _, _))| *deadline)
    }

    /// Remove and return all timers that are due at `now`, soonest first.
    /// Interval timers are rescheduled.
    pub(crate) fn take_due(&mut self, now: Instant) -> Vec<Timer> {
        let mut due: Vec<Timer> = Vec::new();
        while let Some(&Reverse((deadline, seq, id))) = self.heap.peek() {
            let is_live = self.entries.get(&id).is_some_and(|entry| entry.seq == seq);
            if !is_live {
                self.heap.pop();
                continue;
            }
            if deadline > now {
                break;
            }
            self.heap.pop();
            if let Some(scheduled) = self.entries.remove(&id) {
                due.push(scheduled.timer);
            }
        }

        for timer in &due {
            if let Some(interval) = timer.interval {
                self.insert_entry(Timer {
                    id: timer.id,
                    deadline: now + interval.max(Duration::from_millis(1)),
                    interval: timer.interval,
                    callback: timer.callback.clone(),
                    args: timer.args.clone(),
                });
            }
        }

        self.discard_stale_top();
        due
    }

    fn insert_entry(&mut self, timer: Timer) {
        self.next_seq += 1;
        let seq = self.next_seq;
        let deadline = timer.deadline;
        let id = timer.id;
        self.entries.insert(id, ScheduledTimer { seq, timer });
        self.heap.push(Reverse((deadline, seq, id)));
    }

    fn discard_stale_top(&mut self) {
        while let Some(&Reverse((_, seq, id))) = self.heap.peek() {
            if self.entries.get(&id).is_some_and(|entry| entry.seq == seq) {
                break;
            }
            self.heap.pop();
        }
    }
}

fn wake(waker: &Mutex<Option<Waker>>) {
    if let Some(waker) = waker
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        waker.wake_by_ref();
    }
}

/// Background thread which wakes the event loop when JS timers are due.
pub(crate) fn timer_thread_main(deadlines: &Receiver<Instant>, waker: &Mutex<Option<Waker>>) {
    let mut deadline: Option<Instant> = None;

    loop {
        match deadline {
            None => match deadlines.recv() {
                Ok(new_deadline) => deadline = Some(new_deadline),
                Err(_) => return,
            },
            Some(current) => {
                let now = Instant::now();
                if current <= now {
                    wake(waker);
                    deadline = None;
                    continue;
                }
                match deadlines.recv_timeout(current - now) {
                    Ok(new_deadline) => deadline = Some(new_deadline.min(current)),
                    Err(RecvTimeoutError::Timeout) => {
                        wake(waker);
                        deadline = None;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use boa_engine::Context;
    use boa_engine::object::JsObject;
    use web_time::{Duration, Instant};

    use super::{TimerArgs, TimerQueue};

    fn dummy_callback(context: &Context) -> JsObject {
        JsObject::with_object_proto(context.intrinsics())
    }

    #[test]
    fn orders_by_deadline_then_fifo_and_handles_cancellation() {
        let context = Context::default();
        let mut queue = TimerQueue::default();
        let start = Instant::now();

        let late = queue.add(
            start,
            Duration::from_millis(50),
            None,
            dummy_callback(&context),
            TimerArgs::Values(Vec::new()),
        );
        let first_early = queue.add(
            start,
            Duration::from_millis(10),
            None,
            dummy_callback(&context),
            TimerArgs::Values(Vec::new()),
        );
        let cancelled = queue.add(
            start,
            Duration::from_millis(5),
            None,
            dummy_callback(&context),
            TimerArgs::Values(Vec::new()),
        );
        let second_early = queue.add(
            start,
            Duration::from_millis(10),
            None,
            dummy_callback(&context),
            TimerArgs::Values(Vec::new()),
        );

        assert_eq!(
            queue.next_deadline(),
            Some(start + Duration::from_millis(5))
        );
        queue.remove(cancelled);
        assert_eq!(
            queue.next_deadline(),
            Some(start + Duration::from_millis(10))
        );

        let due = queue.take_due(start + Duration::from_millis(10));
        let due_ids: Vec<u64> = due.into_iter().map(|timer| timer.id).collect();
        assert_eq!(due_ids, vec![first_early, second_early]);
        assert_eq!(
            queue.next_deadline(),
            Some(start + Duration::from_millis(50))
        );

        let remaining = queue.take_due(start + Duration::from_millis(100));
        let remaining_ids: Vec<u64> = remaining.into_iter().map(|timer| timer.id).collect();
        assert_eq!(remaining_ids, vec![late]);
        assert_eq!(queue.next_deadline(), None);
    }

    #[test]
    fn reschedules_intervals_and_stops_when_cancelled() {
        let context = Context::default();
        let mut queue = TimerQueue::default();
        let start = Instant::now();

        let interval_id = queue.add(
            start,
            Duration::from_millis(20),
            Some(Duration::from_millis(20)),
            dummy_callback(&context),
            TimerArgs::Values(Vec::new()),
        );

        let first = queue.take_due(start + Duration::from_millis(20));
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, interval_id);
        assert_eq!(
            queue.next_deadline(),
            Some(start + Duration::from_millis(40))
        );

        queue.remove(interval_id);
        assert_eq!(queue.next_deadline(), None);
        assert!(
            queue
                .take_due(start + Duration::from_millis(100))
                .is_empty()
        );
    }
}
