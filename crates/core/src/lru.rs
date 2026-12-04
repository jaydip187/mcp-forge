//! A tiny least-recently-used map for small caches (connection pools).
//!
//! Capacities are small (tens of entries), so eviction scans for the oldest
//! entry instead of keeping a linked list.

use std::collections::HashMap;
use std::hash::Hash;

/// A map that holds at most `cap` entries, evicting the least recently used.
#[derive(Debug)]
pub struct Lru<K, V> {
    cap: usize,
    tick: u64,
    map: HashMap<K, (u64, V)>,
}

impl<K: Eq + Hash + Clone, V> Lru<K, V> {
    /// A cache holding at most `cap` entries (at least 1).
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            tick: 0,
            map: HashMap::new(),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    /// The value for `k`, marking it as recently used.
    pub fn get(&mut self, k: &K) -> Option<&V> {
        let t = self.next_tick();
        let e = self.map.get_mut(k)?;
        e.0 = t;
        Some(&e.1)
    }

    /// Inserts or replaces `k`. Returns the entry evicted to make room, if
    /// any (replacing an existing key evicts nothing; the old value is dropped).
    pub fn insert(&mut self, k: K, v: V) -> Option<(K, V)> {
        let t = self.next_tick();
        let evicted = if !self.map.contains_key(&k) && self.map.len() >= self.cap {
            let oldest = self
                .map
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| k.clone())?;
            self.map.remove(&oldest).map(|(_, v)| (oldest, v))
        } else {
            None
        };
        self.map.insert(k, (t, v));
        evicted
    }

    pub fn remove(&mut self, k: &K) -> Option<V> {
        self.map.remove(k).map(|(_, v)| v)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[cfg(test)]
#[path = "../tests/unit/lru.rs"]
mod tests;
