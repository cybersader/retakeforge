//! How long this computer has been asleep, read from the system's own clocks.
//!
//! Each system has a clock that stops while the computer sleeps and one that does not. Their
//! difference grows only during sleep. A paused app, a hidden window, a dark screen or a changed
//! wall clock leaves it alone, and it needs no system events that could arrive late or never.
use crate::rtmp::dvr::{Clock, MonoMs};
use std::time::Instant;

/// A shorter difference is a reading error, not sleep.
pub const MIN_SLEEP_MS: u64 = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostTimes {
    /// Time since the computer started, without sleep.
    pub awake_ms: u64,
    /// All sleep since the computer started.
    pub slept_ms: u64,
}

/// `total` includes sleep. Read `awake` after it, so a pause between the readings never looks like sleep.
fn between(total: Option<u64>, awake: impl FnOnce() -> Option<u64>) -> Option<HostTimes> {
    let (total, awake_ms) = (total?, awake()?);
    Some(HostTimes {
        awake_ms,
        slept_ms: total.saturating_sub(awake_ms),
    })
}

#[cfg(unix)]
fn clock_ms(id: libc::clockid_t) -> Option<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes one timespec that we own.
    if unsafe { libc::clock_gettime(id, &mut time) } != 0 {
        return None;
    }
    let secs = u64::try_from(time.tv_sec).ok()?;
    let millis = u64::try_from(time.tv_nsec).ok()? / 1_000_000;
    secs.checked_mul(1000)?.checked_add(millis)
}

/// `None` when this system cannot tell. Nothing restarts by itself then.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn host_times() -> Option<HostTimes> {
    between(clock_ms(libc::CLOCK_BOOTTIME), || {
        clock_ms(libc::CLOCK_MONOTONIC)
    })
}

#[cfg(target_os = "macos")]
pub fn host_times() -> Option<HostTimes> {
    // On macOS the "monotonic" clock keeps running during sleep and the "uptime" clock stops.
    between(clock_ms(libc::CLOCK_MONOTONIC_RAW), || {
        clock_ms(libc::CLOCK_UPTIME_RAW)
    })
}

#[cfg(target_os = "windows")]
pub fn host_times() -> Option<HostTimes> {
    use windows_sys::Win32::System::WindowsProgramming::{
        QueryInterruptTime, QueryUnbiasedInterruptTime,
    };
    const PER_MS: u64 = 10_000; // Both count units of 100 ns.
    let mut total = 0u64;
    // SAFETY: both calls write one u64 that we own.
    unsafe { QueryInterruptTime(&mut total) };
    between(Some(total / PER_MS), || {
        let mut awake = 0u64;
        // SAFETY: as above.
        (unsafe { QueryUnbiasedInterruptTime(&mut awake) } != 0).then_some(awake / PER_MS)
    })
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "windows"
)))]
pub fn host_times() -> Option<HostTimes> {
    None
}

/// The clock of the shared Replay buffer. It also reports sleep, so the buffer never joins video
/// from before a sleep to video from after it.
pub struct HostClock(Instant);
impl HostClock {
    pub fn start() -> Self {
        Self(Instant::now())
    }
}
impl Clock for HostClock {
    fn now(&self) -> MonoMs {
        Clock::now(&self.0)
    }
    fn slept(&self) -> u64 {
        host_times().map_or(0, |times| times.slept_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_difference_between_the_clocks_counts_as_sleep() {
        let read = |total, awake| between(Some(total), || Some(awake)).unwrap().slept_ms;
        assert_eq!(read(5_000, 5_000), 0);
        // The process was paused for 9 seconds between the two readings.
        assert_eq!(read(5_000, 14_000), 0);
        assert_eq!(read(65_000, 5_000), 60_000);
        assert_eq!(between(None, || Some(1)), None);
        assert_eq!(between(Some(1), || None), None);
    }
}
