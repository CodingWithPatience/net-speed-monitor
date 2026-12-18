//! In-memory history for the 60-second detail-card sparkline.

use crate::net::Rates;
use std::collections::VecDeque;
use std::time::Duration;

pub const HISTORY_WINDOW: Duration = Duration::from_secs(60);
const MAX_POINTS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RatePoint {
    pub at: Duration,
    pub rates: Rates,
}

#[derive(Debug, Default, Clone)]
pub struct RateHistory {
    points: VecDeque<RatePoint>,
}

impl RateHistory {
    pub fn clear(&mut self) {
        self.points.clear();
    }

    pub fn push(&mut self, at: Duration, rates: Rates) {
        if self.points.back().is_some_and(|last| at < last.at) {
            // Monotonic timestamps are expected; start over if a caller ever
            // supplies a clock that jumped backwards.
            self.points.clear();
        }
        self.points.push_back(RatePoint { at, rates });
        while self
            .points
            .front()
            .is_some_and(|front| at.saturating_sub(front.at) > HISTORY_WINDOW)
        {
            self.points.pop_front();
        }
        while self.points.len() > MAX_POINTS {
            self.points.pop_front();
        }
    }

    pub fn points(&self) -> &VecDeque<RatePoint> {
        &self.points
    }

    pub fn end(&self) -> Option<Duration> {
        self.points.back().map(|point| point.at)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.points.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rates(i: u8) -> Rates {
        Rates {
            down: i as f64,
            up: i as f64 / 2.0,
        }
    }

    #[test]
    fn keeps_only_the_trailing_sixty_seconds() {
        let mut history = RateHistory::default();
        history.push(Duration::ZERO, rates(1));
        history.push(Duration::from_secs(10), rates(2));
        history.push(Duration::from_secs(70), rates(3));
        assert_eq!(history.len(), 2);
        assert_eq!(history.points()[0].at, Duration::from_secs(10));
        assert_eq!(history.end(), Some(Duration::from_secs(70)));
        history.clear();
        assert!(history.is_empty());
        assert_eq!(history.end(), None);
    }

    #[test]
    fn a_non_monotonic_timestamp_starts_a_new_history() {
        let mut history = RateHistory::default();
        history.push(Duration::from_secs(5), rates(1));
        history.push(Duration::from_secs(1), rates(2));
        assert_eq!(history.len(), 1);
        assert_eq!(history.points()[0].at, Duration::from_secs(1));
    }
}
