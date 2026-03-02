//! Lets a running job be paused, cancelled, slowed down, or stopped on battery.
//! Stopping is always "return early": the journal in the database is what makes it resumable,
//! so a paused job holds no open files and a drive can be ejected.
use crate::error::{Error, Kind, Result};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RUN: u8 = 0;
const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

type BatteryCheck = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
pub struct Control {
    signal: Arc<AtomicU8>,
    /// Bytes per second; 0 means unlimited.
    limit: Arc<AtomicU64>,
    bytes: Arc<AtomicU64>,
    window: Arc<Mutex<(Instant, u64)>>,
    battery: Option<BatteryCheck>,
    battery_at: Arc<Mutex<Instant>>,
}

impl Control {
    pub fn new(limit: u64, battery: Option<BatteryCheck>) -> Self {
        let now = Instant::now();
        Self {
            signal: Arc::new(AtomicU8::new(RUN)),
            limit: Arc::new(AtomicU64::new(limit)),
            bytes: Arc::new(AtomicU64::new(0)),
            window: Arc::new(Mutex::new((now, 0))),
            battery,
            battery_at: Arc::new(Mutex::new(now)),
        }
    }
    /// No limits. For tests and tiny internal reads.
    pub fn free() -> Self {
        Self::new(0, None)
    }
    pub fn pause(&self) {
        self.signal.fetch_max(PAUSE, Ordering::SeqCst);
    }
    pub fn cancel(&self) {
        self.signal.store(CANCEL, Ordering::SeqCst);
    }
    pub fn set_limit(&self, bytes_per_second: u64) {
        self.limit.store(bytes_per_second, Ordering::Relaxed);
    }
    pub fn limit(&self) -> u64 {
        self.limit.load(Ordering::Relaxed)
    }
    /// Total bytes read under this control, for live throughput.
    pub fn bytes_read(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        match self.signal.load(Ordering::SeqCst) {
            PAUSE => return Err(Error::new(Kind::Paused, "Paused.")),
            CANCEL => return Err(Error::new(Kind::Cancelled, "Cancelled.")),
            _ => {}
        }
        if let Some(on_battery) = &self.battery {
            let mut at = self.battery_at.lock().unwrap();
            if at.elapsed() > Duration::from_secs(15) {
                *at = Instant::now();
                if on_battery() {
                    return Err(Error::new(Kind::OnBattery, "Waiting for power. This continues when the computer is plugged in."));
                }
            }
        }
        Ok(())
    }

    /// Accounts for bytes just read, sleeping as needed to stay under the limit.
    pub fn consume(&self, n: u64) -> Result<()> {
        self.check()?;
        self.bytes.fetch_add(n, Ordering::Relaxed);
        let limit = self.limit();
        if limit == 0 {
            return Ok(());
        }
        let wait = {
            let mut w = self.window.lock().unwrap();
            // Start a fresh window regularly so idle time is not saved up as a burst.
            if w.0.elapsed() > Duration::from_secs(2) {
                *w = (Instant::now(), 0);
            }
            w.1 += n;
            Duration::from_secs_f64(w.1 as f64 / limit as f64).saturating_sub(w.0.elapsed())
        };
        let until = Instant::now() + wait;
        while Instant::now() < until {
            std::thread::sleep((until - Instant::now()).min(Duration::from_millis(100)));
            self.check()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn throttles_and_stops() {
        let c = Control::new(1_000_000, None);
        let t = Instant::now();
        for _ in 0..3 {
            c.consume(100_000).unwrap();
        }
        assert!(t.elapsed() >= Duration::from_millis(250), "{:?}", t.elapsed());
        c.pause();
        assert_eq!(c.check().unwrap_err().kind, Kind::Paused);
        c.cancel();
        c.pause();
        assert_eq!(c.check().unwrap_err().kind, Kind::Cancelled, "pause must not undo cancel");
    }
}
