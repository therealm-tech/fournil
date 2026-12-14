//! Answers of the forges kept a few minutes, so that a page's burst of requests asks once.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};

use jiff::{SignedDuration, Timestamp};

/// A key's value, or `None` after a failed fetch, and until when it holds.
type Slot<V> = Arc<tokio::sync::Mutex<Option<(Option<V>, Timestamp)>>>;

/// Why a cache gives no value.
#[derive(Debug)]
pub enum Miss<E> {
    Failed(E),
    /// A fetch failed less than the failure lifetime ago, and is not tried again before
    /// `until`.
    Recently {
        until: Timestamp,
    },
}

/// A value per key until `ttl` after it was fetched. Concurrent requests for a key wait on
/// one fetch; a failed fetch is not tried again for `failure_ttl`, so that a forge down is not
/// asked by every request.
pub struct Cache<K, V> {
    ttl: SignedDuration,
    failure_ttl: SignedDuration,
    slots: Mutex<HashMap<K, Slot<V>>>,
}

impl<K: Eq + Hash, V: Clone> Cache<K, V> {
    pub fn new(ttl: SignedDuration, failure_ttl: SignedDuration) -> Self {
        Self {
            ttl,
            failure_ttl,
            slots: Mutex::default(),
        }
    }

    /// The value of `key` fetched less than `ttl` before `now`, or what `fetch` answers, with
    /// when the value served expires.
    pub async fn get_or_try<E, F: Future<Output = Result<V, E>>>(
        &self,
        key: K,
        now: Timestamp,
        fetch: impl FnOnce() -> F,
    ) -> Result<(V, Timestamp), Miss<E>> {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            // A slot being fetched is locked, and stays.
            slots.retain(|_, slot| {
                slot.try_lock()
                    .map_or(true, |s| s.as_ref().is_some_and(|(_, until)| *until > now))
            });
            Arc::clone(slots.entry(key).or_default())
        };
        let mut slot = slot.lock().await;
        if let Some((value, until)) = slot.as_ref()
            && *until > now
        {
            return value
                .clone()
                .map(|v| (v, *until))
                .ok_or(Miss::Recently { until: *until });
        }
        match fetch().await {
            Ok(value) => {
                let until = now + self.ttl;
                *slot = Some((Some(value.clone()), until));
                Ok((value, until))
            }
            Err(error) => {
                *slot = Some((None, now + self.failure_ttl));
                Err(Miss::Failed(error))
            }
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    const TTL: SignedDuration = SignedDuration::from_mins(5);
    const FAILURE_TTL: SignedDuration = SignedDuration::from_secs(30);

    fn at(minutes: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000).unwrap() + SignedDuration::from_mins(minutes)
    }

    async fn fetch_counting(
        cache: &Cache<&'static str, u32>,
        calls: &AtomicU32,
        now: Timestamp,
    ) -> u32 {
        cache
            .get_or_try("k", now, || async {
                Ok::<_, ()>(calls.fetch_add(1, Ordering::SeqCst) + 1)
            })
            .await
            .unwrap()
            .0
    }

    #[tokio::test]
    async fn answers_from_the_cache_within_its_lifetime() {
        let cache = Cache::new(TTL, FAILURE_TTL);
        let calls = AtomicU32::new(0);
        fetch_counting(&cache, &calls, at(0)).await;

        let value = fetch_counting(&cache, &calls, at(4)).await;

        assert_eq!(value, 1);
    }

    #[tokio::test]
    async fn tells_when_the_value_served_expires() {
        let cache = Cache::new(TTL, FAILURE_TTL);
        let calls = AtomicU32::new(0);
        fetch_counting(&cache, &calls, at(0)).await;

        let served = cache
            .get_or_try("k", at(4), || async { Ok::<_, ()>(0) })
            .await
            .ok();

        assert_eq!(served, Some((1, at(5))));
    }

    #[tokio::test]
    async fn fetches_again_once_the_value_expired() {
        let cache = Cache::new(TTL, FAILURE_TTL);
        let calls = AtomicU32::new(0);
        fetch_counting(&cache, &calls, at(0)).await;

        let value = fetch_counting(&cache, &calls, at(5)).await;

        assert_eq!(value, 2);
    }

    fn at_secs(seconds: i64) -> Timestamp {
        at(0) + SignedDuration::from_secs(seconds)
    }

    #[tokio::test]
    async fn asks_no_more_for_a_while_after_a_failure() {
        let cache: Cache<&str, u32> = Cache::new(TTL, FAILURE_TTL);
        let calls = AtomicU32::new(0);
        let _ = cache
            .get_or_try("k", at(0), || async { Err::<u32, _>(()) })
            .await;

        let served = cache
            .get_or_try("k", at_secs(29), || async {
                Ok::<_, ()>(calls.fetch_add(1, Ordering::SeqCst) + 1)
            })
            .await;

        assert!(matches!(served, Err(Miss::Recently { until }) if until == at_secs(30)));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn asks_again_once_a_failure_is_old_enough() {
        let cache: Cache<&str, u32> = Cache::new(TTL, FAILURE_TTL);
        let calls = AtomicU32::new(0);
        let _ = cache
            .get_or_try("k", at(0), || async { Err::<u32, _>(()) })
            .await;

        let value = fetch_counting(&cache, &calls, at_secs(30)).await;

        assert_eq!(value, 1);
    }

    #[tokio::test]
    async fn forgets_the_expired_values_of_other_keys() {
        let cache = Cache::new(TTL, FAILURE_TTL);
        let calls = AtomicU32::new(0);
        let _ = cache
            .get_or_try("old", at(0), || async { Ok::<_, ()>(0) })
            .await;

        fetch_counting(&cache, &calls, at(10)).await;

        assert_eq!(cache.len(), 1);
    }
}
