//! OS-neutral completion discipline for overlapped I/O (review phase 1, finding 2).
//!
//! Cancelling an overlapped operation (`CancelIoEx`) does not complete it: the kernel may still
//! write the `OVERLAPPED`, signal its event and read or write the buffer afterwards. So an operation
//! is only *finished* — and its buffer, `OVERLAPPED`, event and handle may only be released or
//! reused — once completion has been observed (`GetOverlappedResult(.., TRUE)`). [`await_completion`]
//! never returns while the operation is still pending, except as [`Completion::Unconfirmed`], in
//! which case the caller must leak everything the operation references.

/// Pipe I/O errors (shared by the Windows server and client).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IoError {
    Closed,
    Timeout,
    Os(String),
}

impl std::fmt::Display for IoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IoError::Closed => write!(f, "pipe closed"),
            IoError::Timeout => write!(f, "pipe write timed out"),
            IoError::Os(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// The completion event is signalled.
    Signalled,
    TimedOut,
    Failed,
}

/// One issued overlapped operation.
pub trait PendingOp {
    /// Waits up to `ms` for the operation's completion event.
    fn wait(&mut self, ms: u32) -> Wait;
    /// Requests cancellation (`CancelIoEx`). Does not complete the operation.
    fn cancel(&mut self);
    /// The operation's result once it has completed (`GetOverlappedResult`, blocking when
    /// `block`). `None` when the operation is still pending afterwards.
    fn result(&mut self, block: bool) -> Option<Result<u32, IoError>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completion {
    /// Completed by itself (bytes transferred, or the operation's own error).
    Done(Result<u32, IoError>),
    /// Timed out, cancelled, and its completion was observed.
    TimedOut,
    /// `abort()` asked to stop; cancelled and its completion was observed.
    Aborted,
    /// Completion could not be confirmed: everything the operation references must be leaked.
    Unconfirmed,
}

/// Waits for `op` in slices of `slice_ms`, for at most `timeout_ms` in total (`None` = no limit),
/// checking `abort` between slices. On timeout, abort or a failed wait the operation is cancelled
/// and **drained**: this returns only after the operation has completed, or `Unconfirmed`.
pub fn await_completion(
    op: &mut impl PendingOp,
    timeout_ms: Option<u32>,
    slice_ms: u32,
    abort: impl Fn() -> bool,
) -> Completion {
    enum Why {
        Timeout,
        Abort,
        WaitFailed,
    }
    let slice_ms = slice_ms.max(1);
    let mut waited: u64 = 0;
    let why = loop {
        let this = match timeout_ms {
            Some(t) => (t as u64).saturating_sub(waited).min(slice_ms as u64) as u32,
            None => slice_ms,
        };
        match op.wait(this) {
            Wait::Signalled => match op.result(false) {
                Some(r) => return Completion::Done(r),
                // Signalled yet still pending cannot happen with a private event: drain it.
                None => break Why::WaitFailed,
            },
            Wait::Failed => break Why::WaitFailed,
            Wait::TimedOut => {
                waited += this as u64;
                if abort() {
                    break Why::Abort;
                }
                if timeout_ms.is_some_and(|t| waited >= t as u64) {
                    break Why::Timeout;
                }
            }
        }
    };
    op.cancel();
    match (op.result(true), why) {
        (None, _) => Completion::Unconfirmed,
        // The operation completed while (or before) we gave up on it: report what it did.
        (Some(r), Why::WaitFailed) => Completion::Done(r),
        (Some(_), Why::Timeout) => Completion::TimedOut,
        (Some(_), Why::Abort) => Completion::Aborted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Models the kernel contract: once issued, the operation stays pending until it completes by
    /// itself (`completes_after_waits`) or is cancelled *and* then drained with a blocking result.
    #[derive(Default)]
    struct FakeOp {
        completes_after_waits: Option<u32>,
        cancel_never_completes: bool,
        waits: u32,
        cancelled: bool,
        completed: bool,
        log: Vec<&'static str>,
    }

    impl PendingOp for FakeOp {
        fn wait(&mut self, _ms: u32) -> Wait {
            self.waits += 1;
            self.log.push("wait");
            if self.completes_after_waits.is_some_and(|n| self.waits >= n) {
                self.completed = true;
                Wait::Signalled
            } else {
                Wait::TimedOut
            }
        }
        fn cancel(&mut self) {
            self.log.push("cancel");
            self.cancelled = true;
        }
        fn result(&mut self, block: bool) -> Option<Result<u32, IoError>> {
            self.log.push(if block { "drain" } else { "result" });
            if block && self.cancelled && !self.cancel_never_completes {
                self.completed = true;
                return Some(Err(IoError::Os("aborted".into())));
            }
            self.completed.then_some(Ok(7))
        }
    }

    /// The finding: a write that times out must not return while the kernel still owns its
    /// buffer/OVERLAPPED. Cancellation alone is not completion.
    #[test]
    fn timed_out_operation_is_drained_before_returning() {
        let mut op = FakeOp::default();
        let r = await_completion(&mut op, Some(5000), 5000, || false);
        assert_eq!(r, Completion::TimedOut);
        assert!(
            op.completed,
            "returned while the operation was still pending"
        );
        assert_eq!(op.log, ["wait", "cancel", "drain"]);
    }

    #[test]
    fn timeout_is_the_total_across_slices() {
        let mut op = FakeOp::default();
        let r = await_completion(&mut op, Some(1000), 200, || false);
        assert_eq!(r, Completion::TimedOut);
        assert_eq!(op.waits, 5);
        assert!(op.completed);
    }

    /// The listener's pending ConnectNamedPipe at shutdown: abort → cancel → drain.
    #[test]
    fn aborted_operation_is_drained_before_returning() {
        let mut op = FakeOp::default();
        let calls = std::cell::Cell::new(0);
        let r = await_completion(&mut op, None, 200, || {
            calls.set(calls.get() + 1);
            calls.get() >= 3
        });
        assert_eq!(r, Completion::Aborted);
        assert!(op.completed);
        assert_eq!(op.waits, 3);
        assert_eq!(*op.log.last().unwrap(), "drain");
    }

    #[test]
    fn completion_by_itself_returns_the_result_without_cancelling() {
        let mut op = FakeOp {
            completes_after_waits: Some(2),
            ..Default::default()
        };
        assert_eq!(
            await_completion(&mut op, Some(5000), 100, || false),
            Completion::Done(Ok(7))
        );
        assert!(!op.cancelled);
    }

    /// When completion cannot be observed the caller is told so (and must leak, not free).
    #[test]
    fn unconfirmed_completion_is_reported() {
        let mut op = FakeOp {
            cancel_never_completes: true,
            ..Default::default()
        };
        assert_eq!(
            await_completion(&mut op, Some(10), 10, || false),
            Completion::Unconfirmed
        );
        assert!(!op.completed);
    }
}
