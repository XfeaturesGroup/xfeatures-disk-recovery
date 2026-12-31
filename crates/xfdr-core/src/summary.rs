//! Totals over many entries.

use std::collections::HashMap;

use rayon::prelude::*;
use serde::Serialize;

use crate::category::Category;
use crate::entry::{Entry, Quality, State};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub count: u64,
    pub bytes: u64,
}

impl Tally {
    fn add(&mut self, e: &Entry) {
        self.count += 1;
        self.bytes += e.size;
    }
    fn join(&mut self, o: Tally) {
        self.count += o.count;
        self.bytes += o.bytes;
    }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub total: Tally,
    /// Of them with something left to recover.
    pub recoverable: Tally,
    pub categories: HashMap<Category, Tally>,
    pub qualities: HashMap<Quality, Tally>,
    pub states: HashMap<State, Tally>,
    pub exts: HashMap<String, Tally>,
    /// Recoverable entries of each volume of the scan.
    pub volumes: HashMap<u16, Tally>,
}

impl Summary {
    pub fn of<'a>(entries: impl ParallelIterator<Item = &'a Entry>) -> Self {
        entries
            .fold(Self::default, |mut s, e| {
                s.add(e);
                s
            })
            .reduce(Self::default, Self::join)
    }

    fn add(&mut self, e: &Entry) {
        self.total.add(e);
        if e.quality > Quality::Lost {
            self.recoverable.add(e);
            self.volumes.entry(e.volume).or_default().add(e);
        }
        self.categories.entry(e.category).or_default().add(e);
        self.qualities.entry(e.quality).or_default().add(e);
        self.states.entry(e.state).or_default().add(e);
        let x = e.ext();
        if !x.is_empty() {
            match self.exts.get_mut(x) {
                Some(t) => t.add(e),
                None => self.exts.entry(x.to_lowercase()).or_default().add(e),
            }
        }
    }

    fn join(mut self, o: Self) -> Self {
        self.total.join(o.total);
        self.recoverable.join(o.recoverable);
        o.categories.into_iter().for_each(|(k, v)| self.categories.entry(k).or_default().join(v));
        o.qualities.into_iter().for_each(|(k, v)| self.qualities.entry(k).or_default().join(v));
        o.states.into_iter().for_each(|(k, v)| self.states.entry(k).or_default().join(v));
        o.volumes.into_iter().for_each(|(k, v)| self.volumes.entry(k).or_default().join(v));
        o.exts.into_iter().for_each(|(k, v)| self.exts.entry(k).or_default().join(v));
        self
    }

    /// The most frequent extensions.
    pub fn top_exts(&self, n: usize) -> Vec<(String, Tally)> {
        let mut v: Vec<_> = self.exts.iter().map(|(k, t)| (k.clone(), *t)).collect();
        v.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
        v.truncate(n);
        v
    }
}
