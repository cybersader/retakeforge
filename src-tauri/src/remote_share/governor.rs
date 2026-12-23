//! Shared Background Resource Governor.
//!
//! Ensures remote sealing, hashing, and transfers run strictly on bounded
//! background permits and yield immediately to capture, Live Delay, and Save.

use crate::updater::interlock::{InterlockBlocker, InterlockSnapshot};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Maximum concurrent background media sealing/transfer jobs per node.
pub const MAX_BACKGROUND_MEDIA_JOBS: usize = 1;

/// Shared bounded governor for background remote-share work.
/// Never borrows Save service permits or capture/HDMI locks.
#[derive(Clone)]
pub struct BackgroundGovernor {
    media_permits: Arc<Semaphore>,
}

impl Default for BackgroundGovernor {
    fn default() -> Self {
        Self::new()
    }
}

pub struct BackgroundJobPermit {
    _permit: OwnedSemaphorePermit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovernorRejection {
    PausedForPractice(Vec<InterlockBlocker>),
    Busy,
}

impl BackgroundGovernor {
    pub fn new() -> Self {
        Self {
            media_permits: Arc::new(Semaphore::new(MAX_BACKGROUND_MEDIA_JOBS)),
        }
    }

    pub fn try_admit(
        &self,
        interlock: &InterlockSnapshot,
    ) -> Result<BackgroundJobPermit, GovernorRejection> {
        if let Err(blockers) = interlock.check_maintenance_safe() {
            return Err(GovernorRejection::PausedForPractice(blockers));
        }
        let permit = self
            .media_permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| GovernorRejection::Busy)?;
        Ok(BackgroundJobPermit { _permit: permit })
    }

    pub async fn admit_with_wait(
        &self,
        practice: &mut tokio::sync::watch::Receiver<InterlockSnapshot>,
        max_wait: std::time::Duration,
    ) -> Result<BackgroundJobPermit, GovernorRejection> {
        if let Err(blockers) = practice.borrow().check_maintenance_safe() {
            return Err(GovernorRejection::PausedForPractice(blockers));
        }
        let acquire = self.media_permits.clone().acquire_owned();
        let practice_guard = async {
            loop {
                if practice.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
                if let Err(blockers) = practice.borrow().check_maintenance_safe() {
                    return blockers;
                }
            }
        };
        let permit = tokio::select! {
            biased;
            blockers = practice_guard => return Err(GovernorRejection::PausedForPractice(blockers)),
            res = tokio::time::timeout(max_wait, acquire) => match res {
                Ok(Ok(permit)) => permit,
                Ok(Err(_)) | Err(_) => return Err(GovernorRejection::Busy),
            }
        };
        if let Err(blockers) = practice.borrow().check_maintenance_safe() {
            return Err(GovernorRejection::PausedForPractice(blockers));
        }
        Ok(BackgroundJobPermit { _permit: permit })
    }

    pub fn available_permits(&self) -> usize {
        self.media_permits.available_permits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::watch;

    #[tokio::test]
    async fn admit_with_wait_queues_briefly_and_aborts_when_practice_starts() {
        let gov = BackgroundGovernor::new();
        let (tx, mut rx) = watch::channel(InterlockSnapshot::default());
        let first = gov.try_admit(&rx.borrow()).unwrap();
        let gov_clone = gov.clone();
        let mut rx_wait = rx.clone();
        let waiter = tokio::spawn(async move {
            gov_clone
                .admit_with_wait(&mut rx_wait, Duration::from_secs(2))
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        drop(first);
        let second = waiter.await.unwrap().unwrap();
        assert_eq!(gov.available_permits(), 0);

        let gov_practice = gov.clone();
        let waiter2 = tokio::spawn(async move {
            gov_practice
                .admit_with_wait(&mut rx, Duration::from_secs(2))
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        tx.send_modify(|s| s.live_delay_playback_active = true);
        assert!(matches!(
            waiter2.await.unwrap(),
            Err(GovernorRejection::PausedForPractice(_))
        ));
        drop(second);
    }
}
