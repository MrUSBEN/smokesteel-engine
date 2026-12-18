//! Live tables: the property tables (`MATERIALS`, `FLUIDS`, `TOOLS`, …) can be tuned while the game runs. Each table
//! is a `LiveTable` (reads look like a plain array) plus a list of `Knob`s naming its numeric columns. The debug panel
//! edits rows through the knobs; changes are saved as plain text lines (`table | row | knob | value`) in a tuning file
//! and applied on the next start, so feel tuning never needs a rebuild.
//!
//! Edits happen only between simulation steps on the main thread (the debug panel), never while the worker pool is
//! reading the tables inside a step.

use std::cell::UnsafeCell;
use std::ops::Deref;

pub struct LiveTable<T: Copy, const N: usize> {
    cur: UnsafeCell<[T; N]>,
    def: [T; N],
}

// SAFETY: written only through `edit`, which the debug layer calls between steps on the main thread; all other access
// is reads.
unsafe impl<T: Copy, const N: usize> Sync for LiveTable<T, N> {}

impl<T: Copy, const N: usize> LiveTable<T, N> {
    pub const fn new(a: [T; N]) -> Self {
        LiveTable { cur: UnsafeCell::new(a), def: a }
    }
    /// The row as compiled in.
    pub fn default_row(&self, i: usize) -> &T {
        &self.def[i]
    }
    /// Change row `i`. Call only between simulation steps.
    pub fn edit(&self, i: usize, f: impl FnOnce(&mut T)) {
        // SAFETY: see the `Sync` impl.
        unsafe { f(&mut (*self.cur.get())[i]) }
    }
    pub fn reset(&self, i: usize) {
        let d = self.def[i];
        self.edit(i, |r| *r = d);
    }
}

impl<T: Copy, const N: usize> Deref for LiveTable<T, N> {
    type Target = [T; N];
    fn deref(&self) -> &[T; N] {
        // SAFETY: see the `Sync` impl.
        unsafe { &*self.cur.get() }
    }
}

/// One editable numeric column of a table row.
pub struct Knob<T> {
    pub name: &'static str,
    pub get: fn(&T) -> f32,
    pub set: fn(&mut T, f32),
}

/// A table as the debug panel sees it: rows by name, knobs by name.
pub struct TableView {
    pub name: &'static str,
    pub rows: fn() -> usize,
    pub row_name: fn(usize) -> &'static str,
    pub knobs: fn() -> Vec<&'static str>,
    pub get: fn(usize, usize) -> f32,
    pub get_default: fn(usize, usize) -> f32,
    pub set: fn(usize, usize, f32),
}

macro_rules! table_view {
    ($name:expr, $table:expr, $knobs:expr, $row_name:expr) => {
        $crate::live::TableView {
            name: $name,
            rows: || $table.len(),
            row_name: |i| $row_name(&$table[i]),
            knobs: || $knobs.iter().map(|k| k.name).collect(),
            get: |i, k| ($knobs[k].get)(&$table[i]),
            get_default: |i, k| ($knobs[k].get)($table.default_row(i)),
            set: |i, k, v| $table.edit(i, |r| ($knobs[k].set)(r, v)),
        }
    };
}

/// Every live table.
pub fn tables() -> &'static [TableView] {
    static T: [TableView; 7] = [
        table_view!("materials", crate::material::MATERIALS, crate::material::KNOBS, |m: &crate::material::Material| m.name),
        table_view!("fluids", crate::fluids::FLUIDS, crate::fluids::KNOBS, |f: &crate::fluids::FluidDef| f.name),
        table_view!("tools", crate::tools::TOOLS, crate::tools::KNOBS, |t: &crate::tools::Tool| t.name),
        table_view!("reactions", crate::react::REACTIONS, crate::react::KNOBS, |r: &crate::react::Reaction| r.name),
        table_view!("gases", crate::gas::GASES, crate::gas::KNOBS, |g: &crate::gas::GasDef| g.name),
        table_view!("softs", crate::soft::SOFTS, crate::soft::KNOBS, |s: &crate::soft::SoftDef| s.name),
        table_view!("buildings", crate::buildings::BUILDINGS, crate::buildings::KNOBS, |b: &crate::buildings::BuildingType| b.name),
    ];
    &T
}

/// Every value that differs from the compiled default, as tuning-file lines.
pub fn dump_changes() -> String {
    let mut s = String::new();
    for t in tables() {
        let ks = (t.knobs)();
        for i in 0..(t.rows)() {
            for (k, kn) in ks.iter().enumerate() {
                let (v, d) = ((t.get)(i, k), (t.get_default)(i, k));
                if v.to_bits() != d.to_bits() {
                    s += &format!("{} | {} | {} | {}\n", t.name, (t.row_name)(i), kn, v);
                }
            }
        }
    }
    s
}

/// Apply tuning-file text; returns how many lines applied and the lines that did not.
pub fn apply(text: &str) -> (usize, Vec<String>) {
    let (mut n, mut bad) = (0, Vec::new());
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let p: Vec<&str> = line.split('|').map(|s| s.trim()).collect();
        let ok = (|| {
            if p.len() != 4 {
                return None;
            }
            let t = tables().iter().find(|t| t.name == p[0])?;
            let i = (0..(t.rows)()).find(|&i| (t.row_name)(i) == p[1])?;
            let k = (t.knobs)().iter().position(|&k| k == p[2])?;
            let v: f32 = p[3].parse().ok()?;
            (t.set)(i, k, v);
            Some(())
        })();
        if ok.is_some() {
            n += 1;
        } else {
            bad.push(line.to_string());
        }
    }
    (n, bad)
}

/// A table's whole content as a project file: one `[row]` block per row, one `knob = value` line per column.
pub fn write_table(t: &TableView) -> String {
    let mut s = format!(
        "# {} — Smokesteel project table. Edit a number and save: the running game reloads it.\n\
         # Rows and columns are named by the engine; a missing line keeps the built-in value.\n",
        t.name
    );
    let ks = (t.knobs)();
    for i in 0..(t.rows)() {
        s += &format!("\n[{}]\n", (t.row_name)(i));
        for (k, kn) in ks.iter().enumerate() {
            s += &format!("{} = {}\n", kn, (t.get)(i, k));
        }
    }
    s
}

/// Reset a table to its built-in values, then apply a project file written like `write_table`. Returns values
/// applied and lines not understood.
pub fn load_table(t: &TableView, text: &str) -> (usize, Vec<String>) {
    let ks = (t.knobs)();
    for i in 0..(t.rows)() {
        for k in 0..ks.len() {
            (t.set)(i, k, (t.get_default)(i, k));
        }
    }
    let (mut n, mut bad) = (0, Vec::new());
    let mut row: Option<usize> = None;
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if let Some(name) = l.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            row = (0..(t.rows)()).find(|&i| (t.row_name)(i) == name.trim());
            if row.is_none() {
                bad.push(line.to_string());
            }
            continue;
        }
        let ok = (|| {
            let (k, v) = l.split_once('=')?;
            let k = ks.iter().position(|&kn| kn == k.trim())?;
            let v: f32 = v.trim().parse().ok()?;
            (t.set)(row?, k, v);
            Some(())
        })();
        match ok {
            Some(()) => n += 1,
            None => bad.push(line.to_string()),
        }
    }
    (n, bad)
}
