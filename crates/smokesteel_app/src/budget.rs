//! What drawing may cost: the share of the window the 3D scene is drawn at (fixed, or stepped to hold a GPU time),
//! the memory table, and which preset a machine starts with. Drawing only: the simulation never reads any of it.

use smokesteel_core::bigalloc::BigAlloc;
use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

// ---------- internal resolution ----------

/// Shares of the window (each side) the scene can be drawn at, largest first: the menu's choices and `Auto`'s steps.
pub const SHARES: [f32; 5] = [1.0, 0.85, 0.75, 0.67, 0.5];
/// The setting that means "stepped by `Auto`".
pub const AUTO: f32 = 0.0;
/// `Auto` where the GPU cannot be timed.
const BLIND: f32 = 0.67;
/// GPU time a frame may take (ms): 60 fps less what uploads, the window system and a hitch need.
const GPU_MS: f32 = 13.0;
/// Frames looked at together (their median counts, so one heavy frame changes nothing), and frames let pass after a
/// step (GPU times arrive a few frames late).
const LOOK: usize = 31;
const SETTLE: u32 = 20;
/// Over the budget by this factor: two steps down at once.
const FAR_OVER: f32 = 1.6;
/// A step up must come out under this part of the budget, for this many frames on end.
const ROOM: f32 = 0.85;
const UP_FRAMES: u32 = 180;
/// A step up that had to be taken back doubles that wait, to at most this.
const UP_MOST: u32 = 60 * 60;

/// Steps the share to hold `GPU_MS`.
pub struct Auto {
    at: usize,
    seen: Vec<f32>,
    wait: u32,
    calm: u32,
    up_frames: u32,
    went_up: bool,
}

impl Default for Auto {
    fn default() -> Self {
        Auto { at: 0, seen: Vec::new(), wait: SETTLE, calm: 0, up_frames: UP_FRAMES, went_up: false }
    }
}

impl Auto {
    /// One drawn frame that took `ms` on the GPU (None: it cannot be timed). The share to draw at.
    pub fn step(&mut self, ms: Option<f32>) -> f32 {
        let Some(ms) = ms else { return if self.seen.is_empty() && self.at == 0 { BLIND } else { SHARES[self.at] } };
        if self.wait > 0 {
            self.wait -= 1;
            return SHARES[self.at];
        }
        self.seen.push(ms);
        if self.seen.len() < LOOK {
            return SHARES[self.at];
        }
        self.seen.sort_by(f32::total_cmp);
        let ms = self.seen[LOOK / 2];
        self.seen.clear();
        if ms > GPU_MS {
            self.calm = 0;
            if self.at + 1 < SHARES.len() {
                if self.went_up {
                    self.up_frames = (self.up_frames * 2).min(UP_MOST);
                }
                self.to((self.at + if ms > GPU_MS * FAR_OVER { 2 } else { 1 }).min(SHARES.len() - 1), false);
            }
        } else if self.at > 0 && ms * (SHARES[self.at - 1] / SHARES[self.at]).powi(2) < GPU_MS * ROOM {
            // (as if all of it went by the pixels: it is less than that, so the guess is on the safe side)
            self.calm += LOOK as u32;
            if self.calm >= self.up_frames {
                self.to(self.at - 1, true);
            }
        } else {
            self.calm = 0;
        }
        SHARES[self.at]
    }

    fn to(&mut self, at: usize, up: bool) {
        (self.at, self.went_up, self.wait, self.calm) = (at, up, SETTLE, 0);
    }
}

// ---------- memory ----------

/// One limit: its value per preset (`settings::PRESETS` order: Low, Medium, High, Ultra, Weak) and what gives way.
pub struct Row {
    pub name: &'static str,
    pub unit: &'static str,
    pub per: [f32; crate::settings::PRESETS.len()],
    pub gives: &'static str,
}

/// Row numbers in `MEMORY`.
pub const NEAR_MB: usize = 0;
pub const NEAR_CHUNKS: usize = 1;
pub const FAR_MB: usize = 2;
pub const FAR_LEAST_M: usize = 3;
pub const FAR_MOST_M: usize = 4;
pub const FAR_DETAIL: usize = 5;
pub const SLACK_MB: usize = 6;
pub const ROWS: usize = 7;

/// Everything let go is made again when the camera comes back, and what stood there is drawn until it is in.
pub const MEMORY: [Row; ROWS] = [
    Row { name: "near meshes (5 cm)", unit: "MB", per: [900.0, 900.0, 900.0, 900.0, 350.0], gives: "their reach comes in, 40 m to 10 m, then what is kept ahead round it; far meshes take over outside" },
    Row { name: "near chunks in reach", unit: "", per: [1200.0, 1200.0, 1200.0, 1200.0, 600.0], gives: "the same" },
    Row { name: "far meshes (20-80 cm)", unit: "MB", per: [500.0, 500.0, 500.0, 500.0, 300.0], gives: "tall buildings turn into stand-ins nearer, between the next two rows" },
    Row { name: "stand-ins no nearer than", unit: "m", per: [60.0, 60.0, 60.0, 60.0, 120.0], gives: "" },
    Row { name: "stand-ins from", unit: "m", per: [450.0, 450.0, 450.0, 450.0, 200.0], gives: "" },
    Row { name: "far detail distances", unit: "x", per: [1.0, 1.0, 1.0, 1.0, 0.6], gives: "" },
    Row { name: "mesh pools, free room", unit: "MB", per: [220.0, 220.0, 220.0, 220.0, 110.0], gives: "the emptiest pool's meshes move to the others, its buffers are freed" },
];

pub type Limits = [f32; ROWS];

/// The limits of preset `p`.
pub fn limits(p: usize) -> Limits {
    std::array::from_fn(|k| MEMORY[k].per[p.min(crate::settings::PRESETS.len() - 1)])
}

/// The global allocator, counting what its big blocks hold (they are few, so the count costs nothing).
pub struct Counted(pub BigAlloc);
static BIG: AtomicUsize = AtomicUsize::new(0);
const BIG_FROM: usize = 32 << 10;

// SAFETY: hands every call on unchanged
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.size() >= BIG_FROM {
            BIG.fetch_add(l.size(), Relaxed);
        }
        self.0.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if l.size() >= BIG_FROM {
            BIG.fetch_add(l.size(), Relaxed);
        }
        self.0.alloc_zeroed(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if l.size() >= BIG_FROM {
            BIG.fetch_sub(l.size(), Relaxed);
        }
        self.0.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        if size >= BIG_FROM {
            BIG.fetch_add(size, Relaxed);
        }
        if l.size() >= BIG_FROM {
            BIG.fetch_sub(l.size(), Relaxed);
        }
        self.0.realloc(p, l, size)
    }
}

/// The process's memory as Windows counts it (MB). GPU memory is part of the private bytes too.
#[derive(Clone, Copy, Debug, Default)]
pub struct Process {
    /// Big blocks (32 KB up) in use, and all the heap holds (those, small blocks, and up to 256 MB kept for reuse).
    pub big: f32,
    pub heap: f32,
    /// On the graphics card, and in main memory for the GPU (uploads on their way); what the card can give us.
    pub gpu: f32,
    pub gpu_shared: f32,
    pub gpu_budget: f32,
}

const MB: f32 = 1048576.0;

#[cfg(windows)]
pub fn process() -> Process {
    #[repr(C)]
    struct HeapSum {
        cb: u32,
        allocated: usize,
        committed: usize,
        reserved: usize,
        max_reserve: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetProcessHeap() -> isize;
        fn HeapSummary(heap: isize, flags: u32, s: *mut HeapSum) -> i32;
    }
    // (the graphics kernel's own counters: the ones Task Manager shows, for any API and driver)
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Adapter {
        handle: u32,
        luid: [u32; 2],
        sources: u32,
        precise: u32,
    }
    #[repr(C)]
    struct Enum {
        n: u32,
        list: *mut Adapter,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Query {
        process: usize,
        adapter: u32,
        segment: u32,
        budget: u64,
        usage: u64,
        reserved: u64,
        available: u64,
        physical: u32,
    }
    #[repr(C)]
    struct Close {
        handle: u32,
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn D3DKMTEnumAdapters2(e: *mut Enum) -> i32;
        fn D3DKMTQueryVideoMemoryInfo(q: *mut Query) -> i32;
        fn D3DKMTCloseAdapter(c: *const Close) -> i32;
    }
    let mut out = Process { big: BIG.load(Relaxed) as f32 / MB, ..Default::default() };
    let mut h = HeapSum { cb: std::mem::size_of::<HeapSum>() as u32, allocated: 0, committed: 0, reserved: 0, max_reserve: 0 };
    // SAFETY: plain queries into structs laid out as the Windows headers have them
    unsafe {
        if HeapSummary(GetProcessHeap(), 0, &mut h) != 0 {
            out.heap = h.committed as f32 / MB;
        }
        let mut list = [Adapter::default(); 16];
        let mut e = Enum { n: 16, list: list.as_mut_ptr() };
        if D3DKMTEnumAdapters2(&mut e) != 0 {
            return out;
        }
        for a in list.iter().take(e.n as usize) {
            let ask = |segment| {
                let mut q = Query { adapter: a.handle, segment, ..Default::default() };
                if D3DKMTQueryVideoMemoryInfo(&mut q) == 0 { (q.usage as f32 / MB, q.budget as f32 / MB) } else { (0.0, 0.0) }
            };
            // (the adapter this process draws with is the one it holds memory on)
            let (own, shared) = (ask(0), ask(1));
            if own.0 > out.gpu {
                (out.gpu, out.gpu_budget, out.gpu_shared) = (own.0, own.1, shared.0);
            }
            D3DKMTCloseAdapter(&Close { handle: a.handle });
        }
    }
    out
}

#[cfg(not(windows))]
pub fn process() -> Process {
    Process { big: BIG.load(Relaxed) as f32 / MB, ..Default::default() }
}

// ---------- first start ----------

/// A graphics card that can give us less than this (MB) starts on the weak preset: 6 GB cards and smaller.
const WEAK_GPU_MB: f32 = 6500.0;

/// Is this a weak GPU? Integrated or software, or too little memory of its own (0: not known, taken as enough).
pub fn weak_gpu(kind: wgpu::DeviceType, budget_mb: f32) -> bool {
    matches!(kind, wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Cpu) || budget_mb > 0.0 && budget_mb < WEAK_GPU_MB
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GPU that takes `fixed` ms and `pix` ms more at full size.
    fn run(a: &mut Auto, fixed: f32, pix: f32, frames: usize) -> (f32, usize) {
        let (mut share, mut changes) = (a.step(Some(0.0)), 0);
        for k in 0..frames {
            // (every tenth frame twice as heavy)
            let ms = (fixed + pix * share * share) * if k % 10 == 0 { 2.0 } else { 1.0 };
            let s = a.step(Some(ms));
            changes += (s != share) as usize;
            share = s;
        }
        (share, changes)
    }

    #[test]
    fn auto_share_holds_the_budget_without_flicker() {
        // a fast GPU stays at full size
        assert_eq!(run(&mut Auto::default(), 3.0, 8.0, 5000), (1.0, 0));
        // a slow one comes down to what fits and stays there
        let mut a = Auto::default();
        let (s, n) = run(&mut a, 4.0, 20.0, 600);
        assert!(s < 0.7 && 4.0 + 20.0 * s * s <= GPU_MS && n <= 3, "{s} after {n}");
        let (s2, n) = run(&mut a, 4.0, 20.0, 20_000);
        assert!(s2 == s && n == 0, "{s2} after {n}");
        // and back up in an easier scene
        assert_eq!(run(&mut a, 2.0, 5.0, 3000).0, 1.0);
        // hopeless: the smallest, for good
        assert_eq!(run(&mut Auto::default(), 40.0, 40.0, 3000).0, 0.5);
        // not timed
        assert_eq!(Auto::default().step(None), BLIND);
    }

    #[test]
    fn weak_gpus_are_known() {
        use wgpu::DeviceType as T;
        assert!(weak_gpu(T::IntegratedGpu, 15000.0) && weak_gpu(T::DiscreteGpu, 5300.0));
        assert!(!weak_gpu(T::DiscreteGpu, 11243.0) && !weak_gpu(T::DiscreteGpu, 0.0));
    }
}
