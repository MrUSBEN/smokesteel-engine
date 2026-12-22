//! Shared mesh pools: many small meshes (ground tiles, far LOD clusters) live in a few big vertex + index buffers, so
//! a run of them draws with no buffer switches and, where the GPU allows, as one `multi_draw_indexed_indirect`.
//!
//! A mesh gets a `Slot` (a range of vertices and indices in one pool). Dropping the slot hands its ranges back
//! (through a shared list the pool drains on its next allocation), so map removals free space without extra calls.
//! Freed space is reused by later uploads: queue writes land after earlier submits, so a frame in flight never reads
//! a range rewritten under it.
use std::sync::{Arc, Mutex};

/// Vertices per pool (24-byte vertices: 48 MB) and indices per pool (24 MB).
const POOL_V: u32 = 2 << 20;
const POOL_I: u32 = 6 << 20;

type Freed = Arc<Mutex<Vec<(u16, (u32, u32), (u32, u32))>>>;

/// A mesh's place in a pool; frees itself when dropped.
pub struct Slot {
    pub pool: u16,
    pub base: u32,
    pub first: u32,
    v: (u32, u32),
    i: (u32, u32),
    freed: Freed,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut f) = self.freed.lock() {
            f.push((self.pool, self.v, self.i));
        }
    }
}

impl Slot {
    /// Bytes held (vertices + indices).
    pub fn bytes(&self, vsize: u64) -> u64 {
        self.v.1 as u64 * vsize + self.i.1 as u64 * 4
    }
}

/// First-fit free list over [0, cap) with merging of neighbours.
struct Free(Vec<(u32, u32)>);

impl Free {
    fn take(&mut self, n: u32) -> Option<u32> {
        let k = self.0.iter().position(|r| r.1 >= n)?;
        let r = &mut self.0[k];
        let s = r.0;
        r.0 += n;
        r.1 -= n;
        if r.1 == 0 {
            self.0.remove(k);
        }
        Some(s)
    }
    fn give(&mut self, (s, n): (u32, u32)) {
        if n == 0 {
            return;
        }
        let k = self.0.partition_point(|r| r.0 < s);
        self.0.insert(k, (s, n));
        // merge with the next, then the previous
        if k + 1 < self.0.len() && self.0[k].0 + self.0[k].1 == self.0[k + 1].0 {
            self.0[k].1 += self.0[k + 1].1;
            self.0.remove(k + 1);
        }
        if k > 0 && self.0[k - 1].0 + self.0[k - 1].1 == self.0[k].0 {
            self.0[k - 1].1 += self.0[k].1;
            self.0.remove(k);
        }
    }
    fn used(&self, cap: u32) -> u32 {
        cap - self.0.iter().map(|r| r.1).sum::<u32>()
    }
}

pub struct Pool {
    pub vbuf: wgpu::Buffer,
    pub ibuf: wgpu::Buffer,
    vfree: Free,
    ifree: Free,
    /// Has its full buffers (false: given back by `trim`).
    live: bool,
}

fn buffers(device: &wgpu::Device, label: &'static str, vsize: u64, isize: u64) -> (wgpu::Buffer, wgpu::Buffer) {
    let mk = |usage, size| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    (mk(wgpu::BufferUsages::VERTEX, vsize), mk(wgpu::BufferUsages::INDEX, isize))
}

pub struct Arena {
    pub pools: Vec<Pool>,
    vsize: u64,
    freed: Freed,
    label: &'static str,
}

impl Arena {
    pub fn new(label: &'static str, vsize: u64) -> Self {
        Arena { pools: Vec::new(), vsize, freed: Arc::new(Mutex::new(Vec::new())), label }
    }

    fn drain(&mut self) {
        let f = std::mem::take(&mut *self.freed.lock().unwrap());
        for (p, v, i) in f {
            if let Some(pool) = self.pools.get_mut(p as usize) {
                pool.vfree.give(v);
                pool.ifree.give(i);
            }
        }
    }

    /// Hand the memory of empty pools back, all but one (leaving a dense district frees gigabytes). A pool keeps its
    /// place in the list (slots name it by index) and gets new buffers when it is needed again.
    pub fn trim(&mut self, device: &wgpu::Device) {
        self.drain();
        let mut spare = 1;
        for p in self.pools.iter_mut().filter(|p| p.live) {
            if p.vfree.used(POOL_V) > 0 || p.ifree.used(POOL_I) > 0 {
                continue;
            }
            if spare > 0 {
                spare -= 1;
                continue;
            }
            (p.vbuf, p.ibuf) = buffers(device, self.label, 24, 4);
            p.live = false;
        }
    }

    /// Copy a mesh in; None if it is empty or bigger than a pool.
    pub fn put(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, verts: &[u8], idx: &[u32]) -> Option<Slot> {
        self.place(device, queue, verts, idx, false)
    }

    /// `put` for meshes that come and go with the camera: into the last pools, so they do not end up scattered among
    /// long-lived ones and their pools empty out (`trim`).
    pub fn put_back(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, verts: &[u8], idx: &[u32]) -> Option<Slot> {
        self.place(device, queue, verts, idx, true)
    }

    fn place(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, verts: &[u8], idx: &[u32], back: bool) -> Option<Slot> {
        let (vn, inn) = ((verts.len() as u64 / self.vsize) as u32, idx.len() as u32);
        if inn == 0 || vn > POOL_V || inn > POOL_I {
            return None;
        }
        self.drain();
        let mut at = None;
        let n = self.pools.len();
        for k in (0..n).map(|k| if back { n - 1 - k } else { k }) {
            let p = &mut self.pools[k];
            if !p.live {
                continue;
            }
            if let Some(v) = p.vfree.take(vn) {
                match p.ifree.take(inn) {
                    Some(i) => {
                        at = Some((k, v, i));
                        break;
                    }
                    None => p.vfree.give((v, vn)),
                }
            }
        }
        let (k, v, i) = match at {
            Some(a) => a,
            None => {
                let (vbuf, ibuf) = buffers(device, self.label, POOL_V as u64 * self.vsize, POOL_I as u64 * 4);
                let mut p = Pool { vbuf, ibuf, vfree: Free(vec![(0, POOL_V)]), ifree: Free(vec![(0, POOL_I)]), live: true };
                let (v, i) = (p.vfree.take(vn).unwrap(), p.ifree.take(inn).unwrap());
                match self.pools.iter().position(|p| !p.live) {
                    Some(k) => {
                        self.pools[k] = p;
                        (k, v, i)
                    }
                    None => {
                        self.pools.push(p);
                        (self.pools.len() - 1, v, i)
                    }
                }
            }
        };
        let p = &self.pools[k];
        queue.write_buffer(&p.vbuf, v as u64 * self.vsize, verts);
        queue.write_buffer(&p.ibuf, i as u64 * 4, bytemuck::cast_slice(idx));
        Some(Slot { pool: k as u16, base: v, first: i, v: (v, vn), i: (i, inn), freed: self.freed.clone() })
    }

    /// Pools, and their fill (MB used of MB reserved).
    pub fn report(&self) -> (usize, f64, f64) {
        let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
        let used: u64 = self.pools.iter().map(|p| p.vfree.used(POOL_V) as u64 * self.vsize + p.ifree.used(POOL_I) as u64 * 4).sum();
        let live = self.pools.iter().filter(|p| p.live).count();
        (live, mb(used), mb(live as u64 * (POOL_V as u64 * self.vsize + POOL_I as u64 * 4)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_list_merges() {
        let mut f = Free(vec![(0, 100)]);
        let a = f.take(10).unwrap();
        let b = f.take(20).unwrap();
        let c = f.take(30).unwrap();
        assert_eq!((a, b, c), (0, 10, 30));
        f.give((b, 20));
        f.give((a, 10));
        assert_eq!(f.0, vec![(0, 30), (60, 40)]);
        f.give((c, 30));
        assert_eq!(f.0, vec![(0, 100)]);
        assert_eq!(f.take(101), None);
    }
}
