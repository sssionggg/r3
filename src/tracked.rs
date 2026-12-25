#![forbid(unsafe_code)]

//! Mutation-tracked collection wrappers (`TrackedVec`, `TrackedMap`, `TrackedSet`).
//!
//! Reads go through `Deref` at zero cost. Every mutable access (`DerefMut`), construction,
//! deserialization, or replacement stamps a fresh monotonic revision token (`rev()`) and clears
//! the cached content hash (`cached_hash`), allowing UI memos and poll loops to verify unchanged
//! collections in O(1) without missing direct mutations in app code or tests.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{BuildHasher, Hash};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

static NEXT_REV: AtomicU64 = AtomicU64::new(1);

#[inline]
fn next_rev() -> u64 {
    NEXT_REV.fetch_add(1, Ordering::Relaxed)
}

pub struct TrackedVec<T> {
    inner: Vec<T>,
    rev: u64,
    prefix_rev: u64,
    dirty_from: usize,
    cached_hash: Cell<Option<(u32, u64)>>,
}

impl<T> TrackedVec<T> {
    pub fn new() -> Self {
        let r = next_rev();
        Self {
            inner: Vec::new(),
            rev: r,
            prefix_rev: r,
            dirty_from: usize::MAX,
            cached_hash: Cell::new(None),
        }
    }

    #[inline]
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Revision for elements strictly before `dirty_from()`. Preserved by `mutate_at(idx)`
    /// for all indices `< idx`, and bumped on any general `DerefMut` access.
    #[inline]
    pub fn prefix_rev(&self) -> u64 {
        self.prefix_rev
    }

    #[inline]
    pub fn dirty_from(&self) -> usize {
        self.dirty_from
    }

    /// Returns the revision token valid for the sub-slice `..end`.
    #[inline]
    pub fn slice_rev(&self, end: usize) -> u64 {
        if end <= self.dirty_from {
            self.prefix_rev
        } else {
            self.rev
        }
    }

    /// Mutates a single element in place while preserving `prefix_rev()` for all earlier indices.
    #[inline]
    pub fn mutate_at(&mut self, idx: usize, f: impl FnOnce(&mut T)) {
        if let Some(slot) = self.inner.get_mut(idx) {
            self.rev = next_rev();
            self.dirty_from = self.dirty_from.min(idx);
            self.cached_hash.set(None);
            f(slot);
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        self.inner.as_slice()
    }

    #[inline]
    pub fn cached_hash(&self, tag: u32, compute: impl FnOnce(&[T]) -> u64) -> u64 {
        if let Some((cached_tag, hash)) = self.cached_hash.get()
            && cached_tag == tag
        {
            return hash;
        }
        let hash = compute(&self.inner);
        self.cached_hash.set(Some((tag, hash)));
        hash
    }
}

impl<T> Default for TrackedVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone> Clone for TrackedVec<T> {
    fn clone(&self) -> Self {
        let r = next_rev();
        Self {
            inner: self.inner.clone(),
            rev: r,
            prefix_rev: r,
            dirty_from: usize::MAX,
            cached_hash: Cell::new(self.cached_hash.get()),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for TrackedVec<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl<T: PartialEq> PartialEq for TrackedVec<T> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<T: PartialEq> PartialEq<Vec<T>> for TrackedVec<T> {
    fn eq(&self, other: &Vec<T>) -> bool {
        self.inner == *other
    }
}

impl<T: Eq> Eq for TrackedVec<T> {}

impl<T> From<Vec<T>> for TrackedVec<T> {
    fn from(inner: Vec<T>) -> Self {
        let r = next_rev();
        Self {
            inner,
            rev: r,
            prefix_rev: r,
            dirty_from: usize::MAX,
            cached_hash: Cell::new(None),
        }
    }
}

impl<T> FromIterator<T> for TrackedVec<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self::from(Vec::from_iter(iter))
    }
}

impl<T> AsRef<[T]> for TrackedVec<T> {
    fn as_ref(&self) -> &[T] {
        self.inner.as_slice()
    }
}

impl<T> Deref for TrackedVec<T> {
    type Target = Vec<T>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T> DerefMut for TrackedVec<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        let r = next_rev();
        self.rev = r;
        self.prefix_rev = r;
        self.dirty_from = 0;
        self.cached_hash.set(None);
        &mut self.inner
    }
}

impl<T> IntoIterator for TrackedVec<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a TrackedVec<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.iter()
    }
}

impl<'a, T> IntoIterator for &'a mut TrackedVec<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.deref_mut().iter_mut()
    }
}

impl<T: Serialize> Serialize for TrackedVec<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.inner.serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for TrackedVec<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<T>::deserialize(deserializer).map(Self::from)
    }
}

pub struct TrackedMap<K, V> {
    inner: HashMap<K, V>,
    rev: u64,
    cached_hash: Cell<Option<(u32, u64)>>,
}

impl<K, V> TrackedMap<K, V> {
    pub fn new() -> Self {
        Self {
            inner: HashMap::new(),
            rev: next_rev(),
            cached_hash: Cell::new(None),
        }
    }

    #[inline]
    pub fn rev(&self) -> u64 {
        self.rev
    }

    #[inline]
    pub fn insert(&mut self, k: K, v: impl Into<V>) -> Option<V>
    where
        K: Eq + Hash,
    {
        self.deref_mut().insert(k, v.into())
    }

    #[inline]
    pub fn cached_hash(&self, tag: u32, compute: impl FnOnce(&HashMap<K, V>) -> u64) -> u64 {
        if let Some((cached_tag, hash)) = self.cached_hash.get()
            && cached_tag == tag
        {
            return hash;
        }
        let hash = compute(&self.inner);
        self.cached_hash.set(Some((tag, hash)));
        hash
    }
}

impl<K, V> Default for TrackedMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Clone, V: Clone> Clone for TrackedMap<K, V> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            rev: next_rev(),
            cached_hash: Cell::new(self.cached_hash.get()),
        }
    }
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for TrackedMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl<K: Eq + Hash, V: PartialEq> PartialEq for TrackedMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<K: Eq + Hash, V: PartialEq> PartialEq<HashMap<K, V>> for TrackedMap<K, V> {
    fn eq(&self, other: &HashMap<K, V>) -> bool {
        self.inner == *other
    }
}

impl<K: Eq + Hash, V: Eq> Eq for TrackedMap<K, V> {}

impl<K, V> From<HashMap<K, V>> for TrackedMap<K, V> {
    fn from(inner: HashMap<K, V>) -> Self {
        Self {
            inner,
            rev: next_rev(),
            cached_hash: Cell::new(None),
        }
    }
}

impl<K: Eq + Hash, V> FromIterator<(K, V)> for TrackedMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        Self::from(HashMap::from_iter(iter))
    }
}

impl<K, V> Deref for TrackedMap<K, V> {
    type Target = HashMap<K, V>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<K, V> DerefMut for TrackedMap<K, V> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.rev = next_rev();
        self.cached_hash.set(None);
        &mut self.inner
    }
}

impl<K, V> IntoIterator for TrackedMap<K, V> {
    type Item = (K, V);
    type IntoIter = std::collections::hash_map::IntoIter<K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.into_iter()
    }
}

impl<'a, K, V> IntoIterator for &'a TrackedMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = std::collections::hash_map::Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.iter()
    }
}

impl<'a, K, V> IntoIterator for &'a mut TrackedMap<K, V> {
    type Item = (&'a K, &'a mut V);
    type IntoIter = std::collections::hash_map::IterMut<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.deref_mut().iter_mut()
    }
}

impl<K: Serialize + Eq + Hash, V: Serialize> Serialize for TrackedMap<K, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.inner.serialize(serializer)
    }
}

impl<'de, K: Deserialize<'de> + Eq + Hash, V: Deserialize<'de>> Deserialize<'de>
    for TrackedMap<K, V>
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        HashMap::<K, V>::deserialize(deserializer).map(Self::from)
    }
}

pub struct TrackedSet<T> {
    inner: HashSet<T>,
    rev: u64,
    cached_hash: Cell<Option<(u32, u64)>>,
}

impl<T> TrackedSet<T> {
    pub fn new() -> Self {
        Self {
            inner: HashSet::new(),
            rev: next_rev(),
            cached_hash: Cell::new(None),
        }
    }

    #[inline]
    pub fn rev(&self) -> u64 {
        self.rev
    }

    #[inline]
    pub fn cached_hash(&self, tag: u32, compute: impl FnOnce(&HashSet<T>) -> u64) -> u64 {
        if let Some((cached_tag, hash)) = self.cached_hash.get()
            && cached_tag == tag
        {
            return hash;
        }
        let hash = compute(&self.inner);
        self.cached_hash.set(Some((tag, hash)));
        hash
    }
}

impl<T> Default for TrackedSet<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone> Clone for TrackedSet<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            rev: next_rev(),
            cached_hash: Cell::new(self.cached_hash.get()),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for TrackedSet<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl<T: Eq + Hash> PartialEq for TrackedSet<T> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<T: Eq + Hash, S: BuildHasher> PartialEq<HashSet<T, S>> for TrackedSet<T> {
    fn eq(&self, other: &HashSet<T, S>) -> bool {
        self.inner.len() == other.len() && self.inner.iter().all(|v| other.contains(v))
    }
}

impl<T: Eq + Hash> Eq for TrackedSet<T> {}

impl<T> From<HashSet<T>> for TrackedSet<T> {
    fn from(inner: HashSet<T>) -> Self {
        Self {
            inner,
            rev: next_rev(),
            cached_hash: Cell::new(None),
        }
    }
}

impl<T: Eq + Hash> FromIterator<T> for TrackedSet<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self::from(HashSet::from_iter(iter))
    }
}

impl<T> Deref for TrackedSet<T> {
    type Target = HashSet<T>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T> DerefMut for TrackedSet<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.rev = next_rev();
        self.cached_hash.set(None);
        &mut self.inner
    }
}

impl<T> IntoIterator for TrackedSet<T> {
    type Item = T;
    type IntoIter = std::collections::hash_set::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a TrackedSet<T> {
    type Item = &'a T;
    type IntoIter = std::collections::hash_set::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.iter()
    }
}

impl<T: Serialize + Eq + Hash> Serialize for TrackedSet<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.inner.serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de> + Eq + Hash> Deserialize<'de> for TrackedSet<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        HashSet::<T>::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_vec_tail_mutation_preserves_prefix_rev() {
        let mut v = TrackedVec::from(vec![10, 20, 30]);
        let initial_rev = v.rev();
        let initial_prefix = v.prefix_rev();
        assert_eq!(v.slice_rev(2), initial_prefix);
        assert_eq!(v.slice_rev(3), initial_prefix);

        v.mutate_at(2, |x| *x = 31);
        assert_ne!(v.rev(), initial_rev);
        assert_eq!(v.prefix_rev(), initial_prefix);
        assert_eq!(v.slice_rev(2), initial_prefix);
        assert_eq!(v.slice_rev(3), v.rev());

        // Mutating an earlier index shrinks the clean prefix.
        v.mutate_at(1, |x| *x = 21);
        assert_eq!(v.slice_rev(1), initial_prefix);
        assert_eq!(v.slice_rev(2), v.rev());

        // General DerefMut invalidates the whole vector.
        v.push(40);
        assert_ne!(v.prefix_rev(), initial_prefix);
        assert_eq!(v.slice_rev(1), v.rev());
    }

    #[test]
    fn tracked_collections_cache_and_invalidate_hashes() {
        let mut calls = 0usize;
        let mut v = TrackedVec::from(vec![1u64, 2, 3]);
        let h1 = v.cached_hash(1, |xs| {
            calls += 1;
            xs.iter().sum()
        });
        let h2 = v.cached_hash(1, |xs| {
            calls += 1;
            xs.iter().sum()
        });
        assert_eq!((h1, h2, calls), (6, 6, 1));
        v.mutate_at(2, |x| *x = 10);
        let h3 = v.cached_hash(1, |xs| {
            calls += 1;
            xs.iter().sum()
        });
        assert_eq!((h3, calls), (13, 2));

        let mut m: TrackedMap<String, u64> = TrackedMap::new();
        let m_rev = m.rev();
        m.insert("a".to_owned(), 1u64);
        assert_ne!(m.rev(), m_rev);
        let mut m_calls = 0usize;
        let mh1 = m.cached_hash(7, |map| {
            m_calls += 1;
            map.len() as u64
        });
        let mh2 = m.cached_hash(7, |map| {
            m_calls += 1;
            map.len() as u64
        });
        assert_eq!((mh1, mh2, m_calls), (1, 1, 1));

        let mut s = TrackedSet::new();
        let s_rev = s.rev();
        s.insert("x".to_owned());
        assert_ne!(s.rev(), s_rev);
        assert_eq!(s.cached_hash(3, |set| set.len() as u64), 1);
    }
}
