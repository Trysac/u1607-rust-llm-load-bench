//! The measurements of one request.

use tokio::time::Instant;

use crate::config::Targets;
use crate::error::ErrorKind;

/// How a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The whole answer arrived.
    Completed,
    /// The request failed.
    Failed(ErrorKind),
    /// A limit of the run cut the request.
    Interrupted,
}

/// The measurements of one request, in milliseconds from its planned start.
#[derive(Debug, Clone)]
pub(crate) struct Sample {
    planned: Instant,
    pub(crate) first_token_ms: Option<f64>,
    last_token_ms: f64,
    pub(crate) gaps_ms: Vec<f64>,
    pub(crate) tokens: usize,
    pub(crate) total_ms: f64,
    pub(crate) outcome: Outcome,
}

impl Sample {
    /// Starts the clock of a request at the moment it should be sent.
    pub(crate) fn new(planned: Instant) -> Self {
        Self {
            planned,
            first_token_ms: None,
            last_token_ms: 0.0,
            gaps_ms: Vec::new(),
            tokens: 0,
            total_ms: 0.0,
            outcome: Outcome::Interrupted,
        }
    }

    /// Records a token that arrived at `now`.
    pub(crate) fn token(&mut self, now: Instant) {
        let at = self.elapsed_ms(now);
        if self.first_token_ms.is_none() {
            self.first_token_ms = Some(at);
        } else {
            self.gaps_ms.push(at - self.last_token_ms);
        }
        self.last_token_ms = at;
        self.tokens += 1;
    }

    /// Records the end of the request.
    pub(crate) fn finish(&mut self, now: Instant, outcome: Outcome) {
        self.total_ms = self.elapsed_ms(now);
        self.outcome = outcome;
    }

    /// The time without any token at the end of an unfinished request.
    pub(crate) fn stalled_ms(&self) -> f64 {
        self.total_ms - self.last_token_ms
    }

    /// Whether the request met every target.
    ///
    /// A cut request is `None`, not judged, unless it was already late.
    pub(crate) fn met(&self, targets: &Targets) -> Option<bool> {
        match self.outcome {
            Outcome::Completed => Some(!self.is_late(targets, false)),
            Outcome::Failed(_) => Some(false),
            Outcome::Interrupted => self.is_late(targets, true).then_some(false),
        }
    }

    fn is_late(&self, targets: &Targets, waiting: bool) -> bool {
        let over = |value: f64, target: Option<f64>| target.is_some_and(|target| value > target);
        let first = self.first_token_ms.unwrap_or(self.total_ms);
        let stalled = waiting && self.first_token_ms.is_some();
        over(first, targets.first_token_ms)
            || self.gaps_ms.iter().any(|gap| over(*gap, targets.gap_ms))
            || (stalled && over(self.stalled_ms(), targets.gap_ms))
            || over(self.total_ms, targets.total_ms)
    }

    fn elapsed_ms(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.planned).as_secs_f64() * 1000.0
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{Outcome, Sample};
    use crate::config::Targets;
    use crate::error::ErrorKind;

    /// A request with tokens at these milliseconds that ended at `end`.
    fn sample(tokens: &[u64], end: u64, outcome: Outcome) -> Sample {
        let planned = Instant::now();
        let mut sample = Sample::new(planned);
        for &at in tokens {
            sample.token(planned + Duration::from_millis(at));
        }
        sample.finish(planned + Duration::from_millis(end), outcome);
        sample
    }

    fn targets(first: Option<f64>, gap: Option<f64>, total: Option<f64>) -> Targets {
        Targets {
            first_token_ms: first,
            gap_ms: gap,
            total_ms: total,
        }
    }

    #[test]
    fn a_completed_request_must_meet_every_target() {
        let sample = sample(&[250, 500, 1000], 1000, Outcome::Completed);
        assert_eq!(sample.gaps_ms, [250.0, 500.0]);
        let met = |targets| sample.met(&targets);
        assert_eq!(
            met(targets(Some(250.0), Some(500.0), Some(1000.0))),
            Some(true)
        );
        assert_eq!(met(targets(Some(249.0), None, None)), Some(false));
        assert_eq!(met(targets(None, Some(499.0), None)), Some(false));
        assert_eq!(met(targets(None, None, Some(999.0))), Some(false));
    }

    #[test]
    fn a_failed_request_never_meets_the_targets() {
        let sample = sample(&[1], 2, Outcome::Failed(ErrorKind::Stream));
        assert_eq!(sample.met(&targets(Some(100.0), None, None)), Some(false));
    }

    #[test]
    fn a_cut_request_is_judged_only_when_it_was_already_late() {
        let silent = sample(&[], 500, Outcome::Interrupted);
        assert_eq!(silent.met(&targets(Some(499.0), None, None)), Some(false));
        assert_eq!(silent.met(&targets(Some(500.0), None, None)), None);
        assert_eq!(silent.met(&targets(None, Some(100.0), None)), None);

        let stalled = sample(&[250], 500, Outcome::Interrupted);
        assert_eq!(stalled.met(&targets(None, Some(249.0), None)), Some(false));
        assert_eq!(stalled.met(&targets(Some(250.0), Some(250.0), None)), None);
        assert_eq!(stalled.met(&targets(None, None, Some(499.0))), Some(false));
    }
}
