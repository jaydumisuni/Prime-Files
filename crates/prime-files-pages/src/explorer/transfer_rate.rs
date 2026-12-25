//! Estimates the registered logical transfer set, including pending bytes in paste batches.
use std::time::Duration;

#[derive(Default)]
pub(crate) struct TransferRate {
    baseline: Option<(Duration, usize, u64, u64)>,
    last_progress: Option<Duration>,
    rate: Option<f64>,
}

impl TransferRate {
    pub(crate) fn sample(&mut self, now: Duration, count: usize, copied: u64, total: u64) -> (Option<u64>, Option<u64>) {
        let previous = self.baseline.replace((now,count,copied,total));
        let valid = previous.filter(|(time,n,bytes,size)| now > *time && count == *n && copied >= *bytes && total == *size);
        if let Some((time,_,bytes,_)) = valid {
            if copied > bytes {
                let instantaneous = (copied-bytes) as f64 / (now-time).as_secs_f64();
                self.rate = Some(self.rate.map_or(instantaneous, |old| old*0.65 + instantaneous*0.35));
                self.last_progress = Some(now);
            } else if self.last_progress.is_none_or(|last| now.saturating_sub(last) >= Duration::from_millis(1200)) {
                self.rate = None;
            }
        } else {
            self.rate = None;
            self.last_progress = None;
        }
        let speed = self.rate.filter(|rate| rate.is_finite() && *rate >= 1.0);
        let eta = speed.filter(|_| total > copied).map(|rate| ((total-copied) as f64/rate).ceil().max(1.0) as u64);
        (speed.map(|rate| rate.round() as u64),eta)
    }
    pub(crate) fn reset(&mut self) { *self = Self::default(); }
}

pub(crate) fn eta_clock(seconds: u64) -> String {
    format!("{:02}:{:02}:{:02}", seconds/3600, (seconds/60)%60, seconds%60)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(ms: u64) -> Duration { Duration::from_millis(ms) }
    #[test]
    fn rate_is_smoothed_and_eta_is_remaining_active_bytes() {
        let mut rate=TransferRate::default();
        assert_eq!(rate.sample(at(0),1,0,10000),(None,None));
        assert_eq!(rate.sample(at(1000),1,1000,10000),(Some(1000),Some(9)));
        assert_eq!(rate.sample(at(2000),1,3000,10000),(Some(1350),Some(6)));
        assert_eq!(rate.sample(at(3000),1,10000,10000).1,None);
        assert_eq!(eta_clock(3661),"01:01:01");
    }
    #[test]
    fn stalls_changes_and_unknown_totals_do_not_show_false_eta() {
        let mut rate=TransferRate::default();
        rate.sample(at(0),1,10,100);
        assert_eq!(rate.sample(at(100),1,20,100),(Some(100),Some(1)));
        assert_eq!(rate.sample(at(1400),1,20,100),(None,None));
        assert_eq!(rate.sample(at(1500),2,30,200),(None,None));
        assert_eq!(rate.sample(at(1600),2,20,200),(None,None));
        assert_eq!(rate.sample(at(1700),2,30,0),(None,None));
        assert_eq!(rate.sample(at(1800),2,40,0),(Some(100),None));
        rate.reset();
        assert_eq!(rate.sample(at(1900),2,50,0),(None,None));
    }
}
