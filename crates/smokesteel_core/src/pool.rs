//! A tiny persistent worker pool (std only). Spawning threads per parallel loop costs more than the loop itself for
//! the fluid solver, so workers stay alive, spin briefly between jobs and then sleep.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Job = *const (dyn Fn(usize) + Sync);

struct Shared {
    /// (generation << 32) | next chunk to claim
    ctr: AtomicU64,
    total: AtomicUsize,
    done: AtomicUsize,
    job: UnsafeCell<Option<Job>>,
    m: Mutex<()>,
    cv: Condvar,
}
// SAFETY: `job` is written only by the caller of `run` while no worker can read it (between generations), and read
// only by a worker holding a claimed chunk of the live generation.
unsafe impl Sync for Shared {}
unsafe impl Send for Shared {}

pub struct Pool {
    sh: &'static Shared,
    workers: usize,
    busy: Mutex<()>,
}

fn worker(sh: &'static Shared) {
    let mut seen = sh.ctr.load(Ordering::Acquire) >> 32;
    loop {
        // wait for a new generation: spin a little, then sleep
        // three phases: hot spin (~50 µs), then yield-spin up to 8 ms so the next parallel loop (same or next frame)
        // finds the workers awake (an OS wake-up from the condvar costs 0.1-1+ ms on Windows), then sleep
        let t0 = Instant::now();
        let mut spins = 0u32;
        let mut yielding = false;
        let g = loop {
            let g = sh.ctr.load(Ordering::Acquire) >> 32;
            if g != seen {
                break g;
            }
            spins += 1;
            if yielding || spins % 64 == 0 {
                let el = t0.elapsed();
                if el > Duration::from_millis(8) {
                    let guard = sh.m.lock().unwrap();
                    let g = sh.ctr.load(Ordering::Acquire) >> 32;
                    if g != seen {
                        break g;
                    }
                    drop(sh.cv.wait_timeout(guard, Duration::from_millis(50)).unwrap());
                    continue;
                }
                if el > Duration::from_micros(50) {
                    yielding = true;
                    std::thread::yield_now();
                    continue;
                }
            }
            std::hint::spin_loop();
        };
        seen = g;
        claim(sh, g);
    }
}

/// The first panic of a pool task in the run under way (raised again by `Pool::run` on the caller's thread).
static PANIC: Mutex<Option<String>> = Mutex::new(None);

thread_local! {
    /// Set on a background thread by `serial_here`.
    static SERIAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run every parallel loop on this thread serially from now on (a background worker such as the support check must
/// not take the pool from the main thread, whose loops would then run serially).
pub fn serial_here() {
    SERIAL.with(|s| s.set(true));
    behind();
}

/// This thread runs behind the frame's own from now on: with more threads awake than cores, a frame's chunk waited a
/// whole time slice (9-19 ms) for a background mesher.
#[cfg(windows)]
pub fn behind() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThread() -> isize;
        fn SetThreadPriority(thread: isize, priority: i32) -> i32;
    }
    const BELOW_NORMAL: i32 = -1;
    // SAFETY: both calls only concern the calling thread
    unsafe {
        SetThreadPriority(GetCurrentThread(), BELOW_NORMAL);
    }
}
#[cfg(not(windows))]
pub fn behind() {}

/// Run chunks of generation `g` until none are left.
fn claim(sh: &Shared, g: u64) {
    loop {
        let c = sh.ctr.load(Ordering::SeqCst);
        if c >> 32 != g {
            return;
        }
        let k = (c & 0xffff_ffff) as usize;
        let total = sh.total.load(Ordering::SeqCst);
        if total == 0 {
            // a run being published (`Pool::run`): its total comes right after its generation
            std::hint::spin_loop();
            continue;
        }
        if k >= total {
            return;
        }
        if sh.ctr.compare_exchange_weak(c, c + 1, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            continue;
        }
        // SAFETY: a claimed chunk of the live generation keeps the job alive until `done` counts it
        let f = unsafe { (*sh.job.get()).unwrap() };
        // a chunk that panics still counts as done (the caller would otherwise spin for ever: a stress run hung on one
        // core); the panic is kept and raised again on the caller's thread when the run ends
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { (*f)(k) }));
        if let Err(e) = r {
            let msg = e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned()).unwrap_or_else(|| "pool task panicked".into());
            if let Ok(mut p) = PANIC.lock() {
                p.get_or_insert(msg);
            }
        }
        sh.done.fetch_add(1, Ordering::AcqRel);
    }
}

impl Pool {
    pub fn get() -> &'static Pool {
        static P: OnceLock<Pool> = OnceLock::new();
        P.get_or_init(|| {
            let workers = std::thread::available_parallelism().map_or(4, |t| t.get()).saturating_sub(2).clamp(0, 7);
            let sh: &'static Shared = Box::leak(Box::new(Shared {
                ctr: AtomicU64::new(0),
                total: AtomicUsize::new(0),
                done: AtomicUsize::new(0),
                job: UnsafeCell::new(None),
                m: Mutex::new(()),
                cv: Condvar::new(),
            }));
            for _ in 0..workers {
                std::thread::Builder::new().name("smokesteel-pool".into()).spawn(move || worker(sh)).expect("spawn pool worker");
            }
            Pool { sh, workers, busy: Mutex::new(()) }
        })
    }

    /// Call `f(chunk)` for every chunk in `0..chunks` on all workers plus the calling thread; returns when all are done.
    pub fn run(&self, chunks: usize, f: &(dyn Fn(usize) + Sync)) {
        if chunks == 0 {
            return;
        }
        if SERIAL.with(|s| s.get()) {
            (0..chunks).for_each(f);
            return;
        }
        let busy = self.busy.try_lock();
        if self.workers == 0 || chunks == 1 || busy.is_err() {
            (0..chunks).for_each(f);
            return;
        }
        let sh = self.sh;
        // Publish order matters: a worker still in `claim` for the last run holds that run's counter word, and a total
        // raised before the new generation is stored let it win a chunk of the new run with the old word (a chunk run
        // twice at once: two tasks pushing into one Vec, 2026-12-17). So: total to 0 (any late claim stops), the job,
        // the new generation, and only then the total.
        sh.total.store(0, Ordering::SeqCst);
        // SAFETY: the previous generation is finished (done == total), so no worker runs `job` now; the lifetime is
        // erased but the pointer is only used until this call returns.
        unsafe {
            let p: Job = std::mem::transmute::<*const (dyn Fn(usize) + Sync + '_), Job>(f as *const _);
            *sh.job.get() = Some(p);
        }
        sh.done.store(0, Ordering::SeqCst);
        let g = (sh.ctr.load(Ordering::SeqCst) >> 32) + 1;
        sh.ctr.store(g << 32, Ordering::SeqCst);
        sh.total.store(chunks, Ordering::SeqCst);
        {
            let _l = sh.m.lock().unwrap();
            sh.cv.notify_all();
        }
        claim(sh, g);
        while sh.done.load(Ordering::Acquire) < chunks {
            std::hint::spin_loop();
        }
        if let Some(m) = PANIC.lock().ok().and_then(|mut p| p.take()) {
            panic!("pool task: {m}");
        }
    }
}

/// `par_for` for few, heavy items (a millisecond or more each): one item per task, parallel from two items up.
pub fn par_each<T: Send>(out: &mut [T], f: impl Fn(usize, &mut T) + Sync) {
    let n = out.len();
    let base = out.as_mut_ptr() as usize;
    Pool::get().run(n, &|i| {
        // SAFETY: each task gets its own item of `out`, which outlives the run
        f(i, unsafe { &mut *(base as *mut T).add(i) });
    });
}

/// Run `f(i, &mut out[i])` over every item on the pool (serial for small counts).
pub fn par_for<T: Send>(out: &mut [T], f: impl Fn(usize, &mut T) + Sync) {
    let n = out.len();
    if n < 512 {
        for (i, o) in out.iter_mut().enumerate() {
            f(i, o);
        }
        return;
    }
    let per = 128;
    let chunks = n.div_ceil(per);
    let base = out.as_mut_ptr() as usize;
    Pool::get().run(chunks, &|c| {
        let p = base as *mut T;
        for i in c * per..((c + 1) * per).min(n) {
            // SAFETY: chunks are disjoint ranges of `out`, which outlives the run
            f(i, unsafe { &mut *p.add(i) });
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Back-to-back small runs: every item runs exactly once per run (a late worker of one run once took a chunk of
    /// the next, running it twice at once).
    #[test]
    fn every_item_runs_once_in_back_to_back_runs() {
        for r in 0..20_000 {
            let n = 2 + r % 9;
            let hits: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();
            let mut items: Vec<usize> = (0..n).collect();
            super::par_each(&mut items, |i, v| {
                assert_eq!(i, *v);
                hits[i].fetch_add(1, Ordering::SeqCst);
            });
            assert!(hits.iter().all(|h| h.load(Ordering::SeqCst) == 1), "run {r}: {:?}", hits);
        }
    }
}
