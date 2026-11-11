//! On-demand trace policy (the Mac 0.13 `TraceDemand` rule): the scheduler trace runs while at least
//! one client asks for it, and stops `linger` after the last request ends — so a window that is
//! closed and reopened within the linger does not pay the start again.

use std::collections::HashSet;
use std::time::{Duration, Instant};

pub struct TraceDemand {
    wanting: HashSet<u64>,
    linger: Duration,
    idle_since: Option<Instant>,
    pub idle_stops: u64,
}

impl TraceDemand {
    pub fn new(linger: Duration) -> Self {
        TraceDemand {
            wanting: HashSet::new(),
            linger,
            idle_since: None,
            idle_stops: 0,
        }
    }

    pub fn set(&mut self, client: u64, on: bool, now: Instant) {
        if on {
            self.wanting.insert(client);
            self.idle_since = None;
        } else if self.wanting.remove(&client) && self.wanting.is_empty() {
            self.idle_since = Some(now);
        }
    }

    pub fn wanted(&self) -> bool {
        !self.wanting.is_empty()
    }

    /// Whether the trace should be running now, given whether it is.
    pub fn should_run(&mut self, running: bool, now: Instant) -> bool {
        if self.wanted() {
            return true;
        }
        if !running {
            return false;
        }
        match self.idle_since {
            Some(t) if now.duration_since(t) >= self.linger => {
                self.idle_since = None;
                self.idle_stops += 1;
                false
            }
            Some(_) => true,
            // Running without any recorded demand (e.g. started then all clients vanished at once).
            None => {
                self.idle_since = Some(now);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_while_wanted_and_lingers_after() {
        let t0 = Instant::now();
        let mut d = TraceDemand::new(Duration::from_secs(15));
        assert!(!d.should_run(false, t0));
        d.set(1, true, t0);
        d.set(2, true, t0);
        assert!(d.should_run(false, t0));
        d.set(1, false, t0 + Duration::from_secs(1));
        assert!(
            d.should_run(true, t0 + Duration::from_secs(2)),
            "client 2 still wants it"
        );
        d.set(2, false, t0 + Duration::from_secs(3));
        assert!(d.should_run(true, t0 + Duration::from_secs(17)));
        assert!(!d.should_run(true, t0 + Duration::from_secs(18)));
        assert_eq!(d.idle_stops, 1);
        assert!(!d.should_run(false, t0 + Duration::from_secs(19)));
    }

    #[test]
    fn re_request_within_linger_cancels_the_stop() {
        let t0 = Instant::now();
        let mut d = TraceDemand::new(Duration::from_secs(15));
        d.set(1, true, t0);
        d.set(1, false, t0);
        d.set(3, true, t0 + Duration::from_secs(10));
        assert!(d.should_run(true, t0 + Duration::from_secs(30)));
        assert_eq!(d.idle_stops, 0);
    }
}
