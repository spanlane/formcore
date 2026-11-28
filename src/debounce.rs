//! Opt-in `#![no_std]` monotonic debounce timer queue for non-async hosts (`triui`, `winit`, FFI).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::effects::{AsyncValidationToken, FormEffect};
use crate::validation::ValidationTarget;

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingEntry {
    deadline_ms: u64,
    seq: u64,
    target: ValidationTarget,
}

/// Pure `#![no_std]` + `alloc` monotonic debounce queue consuming [`FormEffect`] commands.
///
/// Designed for zero-idle event loops (such as `winit` `ControlFlow::Wait` / `triui` / FFI hosts):
/// query [`Self::next_deadline_ms`] or [`Self::next_delay_ms`] to sleep until the next timer
/// expires, then call [`Self::advance_ms`] or [`Self::advance_to`] to drain due
/// [`AsyncValidationToken`]s in deterministic `(deadline_ms, insertion_seq)` order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DebounceQueue {
    now_ms: u64,
    next_seq: u64,
    pending: BTreeMap<AsyncValidationToken, PendingEntry>,
}

impl DebounceQueue {
    /// Creates an empty [`DebounceQueue`] starting at `now_ms == 0`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current monotonic clock value in milliseconds.
    pub const fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// Returns `true` if no timers are pending.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Returns the number of pending scheduled timers.
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Removes all pending scheduled timers without rewinding `now_ms`.
    pub fn clear(&mut self) {
        self.pending.clear();
    }

    /// Applies one [`FormEffect`] to the queue.
    ///
    /// - [`FormEffect::ScheduleAsyncValidation`] schedules (or overwrites) `token` at
    ///   `now_ms.saturating_add(u64::from(debounce_ms))`. `debounce_ms == 0` is immediately due at
    ///   `now_ms` so [`Self::next_deadline_ms`] returns `Some(now_ms)` and `advance_ms(0)` drains
    ///   it immediately.
    /// - [`FormEffect::CancelAsyncValidation`] removes `token` if pending.
    /// - [`FormEffect::SubmitReady`] is ignored.
    pub fn apply_effect(&mut self, effect: &FormEffect) {
        match effect {
            FormEffect::ScheduleAsyncValidation {
                token,
                target,
                debounce_ms,
            } => {
                let deadline_ms = self.now_ms.saturating_add(u64::from(*debounce_ms));
                let seq = self.next_seq;
                self.next_seq = self.next_seq.saturating_add(1);
                self.pending.insert(
                    *token,
                    PendingEntry {
                        deadline_ms,
                        seq,
                        target: target.clone(),
                    },
                );
            }
            FormEffect::CancelAsyncValidation { token } => {
                self.pending.remove(token);
            }
            FormEffect::SubmitReady { .. } => {}
        }
    }

    /// Applies a slice of [`FormEffect`]s in order.
    pub fn apply_effects(&mut self, effects: &[FormEffect]) {
        for effect in effects {
            self.apply_effect(effect);
        }
    }

    /// Returns the earliest pending deadline in milliseconds, or `None` when the queue is empty.
    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.pending.values().map(|entry| entry.deadline_ms).min()
    }

    /// Returns the remaining delay until the earliest pending deadline, or `None` when empty.
    pub fn next_delay_ms(&self) -> Option<u64> {
        self.next_deadline_ms()
            .map(|deadline| deadline.saturating_sub(self.now_ms))
    }

    /// Advances the internal clock by `dt_ms` and drains all tokens with `deadline_ms <= now_ms`
    /// in deterministic `(deadline_ms, insertion_seq)` order.
    pub fn advance_ms(&mut self, dt_ms: u64) -> Vec<AsyncValidationToken> {
        self.now_ms = self.now_ms.saturating_add(dt_ms);
        self.drain_due()
    }

    /// Monotonically advances the internal clock to `now_ms.max(target_now_ms)` and drains all
    /// tokens with `deadline_ms <= now_ms` in deterministic `(deadline_ms, insertion_seq)` order.
    pub fn advance_to(&mut self, target_now_ms: u64) -> Vec<AsyncValidationToken> {
        self.now_ms = self.now_ms.max(target_now_ms);
        self.drain_due()
    }

    fn drain_due(&mut self) -> Vec<AsyncValidationToken> {
        let now = self.now_ms;
        let mut due: Vec<(u64, u64, AsyncValidationToken)> = self
            .pending
            .iter()
            .filter_map(|(token, entry)| {
                if entry.deadline_ms <= now {
                    Some((entry.deadline_ms, entry.seq, *token))
                } else {
                    None
                }
            })
            .collect();

        due.sort_unstable_by_key(|(deadline_ms, seq, _)| (*deadline_ms, *seq));

        let mut drained = Vec::with_capacity(due.len());
        for (_, _, token) in due {
            self.pending.remove(&token);
            drained.push(token);
        }
        drained
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::FieldIdentity;
    use crate::validation::ValidatorId;

    fn tok(vid: u64, run: u64) -> AsyncValidationToken {
        AsyncValidationToken {
            validator_id: ValidatorId::new(vid),
            run_id: run,
            form_version: 1,
        }
    }

    #[test]
    fn schedule_cancel_overwrite_tiebreak_and_monotonic_advance() {
        let mut q = DebounceQueue::new();
        assert!(q.is_empty());
        assert_eq!(q.now_ms(), 0);
        assert_eq!(q.next_deadline_ms(), None);
        assert_eq!(q.next_delay_ms(), None);

        let t1 = tok(1, 1);
        let t2 = tok(2, 1);
        let t3 = tok(3, 1);
        let target = ValidationTarget::Field(FieldIdentity::field("email"));

        q.apply_effects(&[
            FormEffect::ScheduleAsyncValidation {
                token: t1,
                target: target.clone(),
                debounce_ms: 100,
            },
            FormEffect::ScheduleAsyncValidation {
                token: t2,
                target: target.clone(),
                debounce_ms: 100,
            },
            FormEffect::ScheduleAsyncValidation {
                token: t3,
                target: target.clone(),
                debounce_ms: 50,
            },
            FormEffect::SubmitReady { form_version: 1 },
        ]);

        assert_eq!(q.len(), 3);
        assert_eq!(q.next_deadline_ms(), Some(50));
        assert_eq!(q.next_delay_ms(), Some(50));

        // Overwrite t3 with a later deadline (150ms) and cancel t2.
        q.apply_effect(&FormEffect::ScheduleAsyncValidation {
            token: t3,
            target: target.clone(),
            debounce_ms: 150,
        });
        q.apply_effect(&FormEffect::CancelAsyncValidation { token: t2 });
        assert_eq!(q.len(), 2);
        assert_eq!(q.next_deadline_ms(), Some(100));

        // Advance 60ms -> nothing due yet.
        assert!(q.advance_ms(60).is_empty());
        assert_eq!(q.now_ms(), 60);
        assert_eq!(q.next_delay_ms(), Some(40));

        // Schedule a duplicate deadline at 100ms (40ms from now) to verify deterministic tie-break.
        let t4 = tok(4, 1);
        q.apply_effect(&FormEffect::ScheduleAsyncValidation {
            token: t4,
            target: target.clone(),
            debounce_ms: 40,
        });

        // advance_to with earlier timestamp must NOT rewind now_ms.
        assert!(q.advance_to(10).is_empty());
        assert_eq!(q.now_ms(), 60);

        // Advance to 100ms -> t1 (earlier seq) then t4 (later seq).
        assert_eq!(q.advance_to(100), alloc::vec![t1, t4]);
        assert_eq!(q.len(), 1);
        assert_eq!(q.next_deadline_ms(), Some(150));

        // Immediate-due (debounce_ms == 0) drains on advance_ms(0).
        let t_flush = tok(5, 2);
        q.apply_effect(&FormEffect::ScheduleAsyncValidation {
            token: t_flush,
            target,
            debounce_ms: 0,
        });
        assert_eq!(q.next_deadline_ms(), Some(100));
        assert_eq!(q.next_delay_ms(), Some(0));
        assert_eq!(q.advance_ms(0), alloc::vec![t_flush]);

        // Clear removes remaining pending timers without rewinding now_ms.
        assert_eq!(q.len(), 1);
        q.clear();
        assert!(q.is_empty());
        assert_eq!(q.now_ms(), 100);
        assert_eq!(q.next_deadline_ms(), None);
    }
}
