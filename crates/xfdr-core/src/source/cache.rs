//! A small sharded block cache for metadata reads (approximate LRU).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const SHARDS: usize = 16;

struct Shard {
    map: HashMap<u64, (Arc<[u8]>, u64)>,
    tick: u64,
}

pub struct BlockCache {
    shards: Vec<Mutex<Shard>>,
    per_shard: usize,
}

impl BlockCache {
    pub fn new(_block: usize, blocks: usize) -> Self {
        Self { shards: (0..SHARDS).map(|_| Mutex::new(Shard { map: HashMap::new(), tick: 0 })).collect(), per_shard: (blocks / SHARDS).max(2) }
    }

    pub fn get(&self, key: u64) -> Option<Arc<[u8]>> {
        let mut s = self.shards[key as usize % SHARDS].lock().ok()?;
        s.tick += 1;
        let t = s.tick;
        let e = s.map.get_mut(&key)?;
        e.1 = t;
        Some(e.0.clone())
    }

    pub fn clear(&self) {
        for s in self.shards.iter().filter_map(|s| s.lock().ok()) {
            let mut s = s;
            s.map.clear();
        }
    }

    pub fn put(&self, key: u64, val: Arc<[u8]>) {
        let Ok(mut s) = self.shards[key as usize % SHARDS].lock() else { return };
        s.tick += 1;
        let t = s.tick;
        if s.map.len() >= self.per_shard && !s.map.contains_key(&key) {
            // A shard holds a few dozen blocks: a linear search is cheaper
            // than keeping a list in order.
            if let Some(&old) = s.map.iter().min_by_key(|(_, v)| v.1).map(|(k, _)| k) {
                s.map.remove(&old);
            }
        }
        s.map.insert(key, (val, t));
    }
}
