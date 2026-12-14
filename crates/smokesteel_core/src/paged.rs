//! A sparse grid of any cell value over packed global ids (`world::idx` packing), in 8³ pages made on first write.
//! Reads of cells without a page give the default. Used by the coarse grids (gas) so they exist wherever something
//! happens instead of inside one fixed box.

use std::ops::{Index, IndexMut};

use crate::world::{xyz, B};

const PE: usize = 8;
const P3: usize = PE * PE * PE;
const EMPTY: u64 = u64::MAX;
const LOW: usize = PE - 1;

#[inline]
fn key(i: usize) -> u64 {
    (i & !(LOW | (LOW << B) | (LOW << (2 * B)))) as u64
}
#[inline]
fn off(i: usize) -> usize {
    (i & LOW) | (((i >> B) & LOW) << 3) | (((i >> (2 * B)) & LOW) << 6)
}

#[derive(Clone)]
pub struct Paged<T: Copy> {
    def: T,
    keys: Vec<u64>,
    slots: Vec<u32>,
    used: usize,
    pages: Vec<Box<[T; P3]>>,
    page_keys: Vec<u64>,
}

impl<T: Copy + PartialEq> Paged<T> {
    pub fn new(def: T) -> Self {
        Paged { def, keys: vec![EMPTY; 64], slots: vec![0; 64], used: 0, pages: Vec::new(), page_keys: Vec::new() }
    }
    #[inline]
    fn find(&self, k: u64) -> Option<usize> {
        let mask = self.keys.len() - 1;
        let mut h = (k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize & mask;
        loop {
            let e = self.keys[h];
            if e == k {
                return Some(self.slots[h] as usize);
            }
            if e == EMPTY {
                return None;
            }
            h = (h + 1) & mask;
        }
    }
    fn rebuild(&mut self, n: usize) {
        self.keys = vec![EMPTY; n];
        self.slots = vec![0; n];
        self.used = 0;
        let ks = self.page_keys.clone();
        for (s, k) in ks.into_iter().enumerate() {
            self.insert_key(k, s as u32);
        }
    }
    fn insert_key(&mut self, k: u64, slot: u32) {
        if (self.used + 1) * 2 > self.keys.len() {
            let n = self.keys.len() * 2;
            self.rebuild(n);
        }
        let mask = self.keys.len() - 1;
        let mut h = (k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize & mask;
        while self.keys[h] != EMPTY {
            h = (h + 1) & mask;
        }
        self.keys[h] = k;
        self.slots[h] = slot;
        self.used += 1;
    }
    /// Copy the page holding cell `i` into `out` (`P3` values in page order: x, then z, then y), or the default
    /// where it has no page.
    pub fn copy_page(&self, i: usize, out: &mut [T]) {
        match self.find(key(i)) {
            Some(s) => out.copy_from_slice(&self.pages[s][..]),
            None => out.fill(self.def),
        }
    }
    /// Whether cell `i` has a page.
    #[inline]
    pub fn has(&self, i: usize) -> bool {
        self.find(key(i)).is_some()
    }
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }
    /// Drop every page.
    pub fn clear(&mut self) {
        self.pages.clear();
        self.page_keys.clear();
        self.rebuild(64);
    }
    /// Drop pages that hold only the default.
    pub fn prune(&mut self) {
        let def = self.def;
        let mut s = 0;
        let mut changed = false;
        while s < self.pages.len() {
            if self.pages[s].iter().all(|v| *v == def) {
                self.pages.swap_remove(s);
                self.page_keys.swap_remove(s);
                changed = true;
            } else {
                s += 1;
            }
        }
        if changed {
            let n = (self.pages.len() * 4).next_power_of_two().max(64);
            self.rebuild(n);
        }
    }
    /// Hand every non-default cell in the box `lo..=hi` (inclusive) to `f` and set it back to the default (pages
    /// left empty go at the next `prune`).
    pub fn drain_box(&mut self, lo: (i32, i32, i32), hi: (i32, i32, i32), mut f: impl FnMut((i32, i32, i32), T)) {
        let (def, pe) = (self.def, PE as i32);
        for s in 0..self.pages.len() {
            let (px, py, pz) = xyz(self.page_keys[s] as usize);
            if px + pe - 1 < lo.0 || px > hi.0 || py + pe - 1 < lo.1 || py > hi.1 || pz + pe - 1 < lo.2 || pz > hi.2 {
                continue;
            }
            let p = &mut self.pages[s];
            for y in py.max(lo.1)..=(py + pe - 1).min(hi.1) {
                for z in pz.max(lo.2)..=(pz + pe - 1).min(hi.2) {
                    for x in px.max(lo.0)..=(px + pe - 1).min(hi.0) {
                        let o = off(crate::world::idx(x, y, z));
                        if p[o] != def {
                            f((x, y, z), p[o]);
                            p[o] = def;
                        }
                    }
                }
            }
        }
    }
    /// First-cell coordinates of every page.
    pub fn page_origins(&self) -> impl Iterator<Item = (i32, i32, i32)> + '_ {
        self.page_keys.iter().map(|k| xyz(*k as usize))
    }
}

impl<T: Copy + PartialEq> Index<usize> for Paged<T> {
    type Output = T;
    #[inline]
    fn index(&self, i: usize) -> &T {
        match self.find(key(i)) {
            Some(s) => &self.pages[s][off(i)],
            None => &self.def,
        }
    }
}

impl<T: Copy + PartialEq> IndexMut<usize> for Paged<T> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        let k = key(i);
        let s = match self.find(k) {
            Some(s) => s,
            None => {
                let s = self.pages.len();
                self.pages.push(Box::new([self.def; P3]));
                self.page_keys.push(k);
                self.insert_key(k, s as u32);
                s
            }
        };
        &mut self.pages[s][off(i)]
    }
}
