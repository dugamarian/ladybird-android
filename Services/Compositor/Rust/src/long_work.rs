/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What kept this thread for long at a time, by name, which the compositor layers overlay tells while it is on. The
//! refreshes that go without a frame as the compositor is busy pass during such work. Elsewhere, and while no overlay is
//! on, this costs a check of a flag.

use ak::time::{Duration, MonotonicTime};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::marker::PhantomData;

/// Work that takes at least this long, which is about half a refresh of a fast display, is kept.
const SHORTEST_LONG_WORK: Duration = Duration::from_milliseconds(4);

const MAXIMUM_NAMES_TOLD: usize = 6;

struct StartedWork {
    started_at: MonotonicTime,
    /// What the work inside it took, which counts as that work alone.
    time_of_work_inside: Duration,
}

#[derive(Default)]
struct LongWork {
    count: u64,
    total: Duration,
    longest: Duration,
}

thread_local! {
    static LOG_COUNT: Cell<usize> = const { Cell::new(0) };
    static STARTED_WORK: RefCell<Vec<StartedWork>> = const { RefCell::new(Vec::new()) };
    static LONG_WORK_BY_NAME: RefCell<HashMap<String, LongWork>> = RefCell::default();
}

/// Has the long work of this thread be kept for as long as this lives.
pub struct LongWorkLog {
    _thread: PhantomData<*mut ()>,
}

impl Default for LongWorkLog {
    fn default() -> Self {
        LOG_COUNT.set(LOG_COUNT.get() + 1);
        Self { _thread: PhantomData }
    }
}

impl Drop for LongWorkLog {
    fn drop(&mut self) {
        LOG_COUNT.set(LOG_COUNT.get() - 1);
        if LOG_COUNT.get() == 0 {
            self.reset();
        }
    }
}

impl LongWorkLog {
    pub fn reset(&self) {
        LONG_WORK_BY_NAME.take();
    }

    /// The work that took the most time in all since the last reset, the longest first.
    pub fn text(&self) -> Option<String> {
        LONG_WORK_BY_NAME.with_borrow(|long_work_by_name| {
            let mut long_work: Vec<_> = long_work_by_name.iter().collect();
            long_work.sort_by(|(name, work), (other_name, other_work)| {
                other_work.total.cmp(&work.total).then_with(|| name.cmp(other_name))
            });
            let milliseconds = |duration: Duration| duration.to_nanoseconds() as f64 / 1e6;
            let told: Vec<String> = long_work
                .iter()
                .take(MAXIMUM_NAMES_TOLD)
                .map(|(name, work)| {
                    format!(
                        "{:.0} ms in {} {name} (up to {:.0})",
                        milliseconds(work.total),
                        work.count,
                        milliseconds(work.longest)
                    )
                })
                .collect();
            (!told.is_empty()).then(|| format!("long work since reset: {}", told.join(", ")))
        })
    }
}

/// Work under way on this thread. Work that begins later on the thread ends before it.
#[must_use = "work that began has to end"]
pub struct WorkUnderWay {
    is_timed: bool,
}

pub fn begin() -> WorkUnderWay {
    let is_timed = LOG_COUNT.get() != 0;
    if is_timed {
        STARTED_WORK.with_borrow_mut(|started_work| {
            started_work.push(StartedWork {
                started_at: MonotonicTime::now(),
                time_of_work_inside: Duration::zero(),
            });
        });
    }
    WorkUnderWay { is_timed }
}

impl WorkUnderWay {
    /// Work that is taken up again from what `is_timed()` answered, as in the C++ around the core.
    pub fn from_is_timed(is_timed: bool) -> Self {
        Self { is_timed }
    }

    pub fn is_timed(&self) -> bool {
        self.is_timed
    }

    pub fn end(self, name: impl FnOnce() -> String) {
        if self.is_timed {
            end_timed_work(MonotonicTime::now(), name);
        }
    }
}

fn end_timed_work(now: MonotonicTime, name: impl FnOnce() -> String) {
    let own_time = STARTED_WORK.with_borrow_mut(|started_work| {
        let work = started_work.pop().expect("work ends once, after it began");
        let time = now - work.started_at;
        if let Some(work_around) = started_work.last_mut() {
            work_around.time_of_work_inside += time;
        }
        time - work.time_of_work_inside
    });
    if own_time < SHORTEST_LONG_WORK || LOG_COUNT.get() == 0 {
        return;
    }
    LONG_WORK_BY_NAME.with_borrow_mut(|long_work_by_name| {
        let work = long_work_by_name.entry(name()).or_default();
        work.count += 1;
        work.total += own_time;
        work.longest = work.longest.max(own_time);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Work that ends the given number of milliseconds after it began.
    fn end_after(work: WorkUnderWay, milliseconds: i64, name: &str) {
        assert!(work.is_timed());
        let started_at = STARTED_WORK.with_borrow(|started_work| started_work.last().unwrap().started_at);
        end_timed_work(started_at + Duration::from_milliseconds(milliseconds), || name.into());
    }

    #[test]
    fn long_work_is_told_by_name_while_a_log_is_kept() {
        assert!(!begin().is_timed());
        let log = LongWorkLog::default();
        assert_eq!(log.text(), None);
        end_after(begin(), 3, "short");
        end_after(begin(), 10, "upload");
        end_after(begin(), 30, "upload");
        end_after(begin(), 50, "link");
        let other_log = LongWorkLog::default();
        assert_eq!(
            other_log.text().as_deref(),
            Some("long work since reset: 50 ms in 1 link (up to 50), 40 ms in 2 upload (up to 30)")
        );
        drop(other_log);
        assert!(log.text().is_some());
        log.reset();
        assert_eq!(log.text(), None);

        // Work that began while a log was kept ends without one.
        let work = begin();
        end_after(begin(), 10, "upload");
        drop(log);
        end_after(work, 20, "replay");
        assert_eq!(LongWorkLog::default().text(), None);
    }

    #[test]
    fn work_inside_other_work_counts_once() {
        let log = LongWorkLog::default();
        let around = begin();
        let inside = begin();
        STARTED_WORK.with_borrow_mut(|started_work| {
            let started_at = started_work[0].started_at;
            started_work[1].started_at = started_at;
        });
        end_after(inside, 20, "inside");
        end_after(around, 25, "around");
        assert_eq!(
            log.text().as_deref(),
            Some("long work since reset: 20 ms in 1 inside (up to 20), 5 ms in 1 around (up to 5)")
        );
    }
}
