//! QA runner: `smokesteel --qa quick|full|accept` (normally through `tools/qa.sh`). ENGINE-SPEC `[qa]`.
//!
//! Every check runs this same exe headless in a child process (a crash fails one check, not the run):
//! - **scenarios** `qa/scenarios/*.txt`: headless scripts with `expect` lines; any FAIL, error or crash fails.
//! - **views** `qa/views.txt` (`name: script`): small screenshots compared with the approved references in
//!   `qa/local/refs/` (mean channel difference and share of changed pixels); new or changed views are flagged.
//! - **perf** `qa/perf.txt` (`name: script` with a `bench`): average and worst frame against `qa/local/baselines.txt`.
//! - **soak** (full only) `qa/soak.txt` (`name: script` with `soak`): long seeded random input.
//! - **stress** (full, or `--only stress`) `qa/stress.txt` (`name: script` ending in a `bench` and `mem`): the
//!   any-scenario suite (WORLD-REWORK §5). Fails on a crash, a FAIL line, or a regression against
//!   `qa/local/stress-baselines.txt`; being over the S2e target frame is a note until the phase that fixes it.
//!   `--qa accept --only stress` stores its baselines.
//! `accept` runs views and perf and stores the results as the new references and baselines (machine-specific, so
//! `qa/local/` is git-ignored). One summary line per run is appended to `docs/qa/LOG.md`, details to
//! `qa/local/report.txt`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const VIEW_SIZE: &str = "480x270";
/// A view fails when the mean channel difference (0–255) or the share of pixels changed by more than 40 is above these.
const VIEW_MEAN: f64 = 5.0;
const VIEW_SHARE: f64 = 0.03;
/// Perf fails when slower than baseline × factor + slack (ms).
const AVG_FACTOR: f64 = 1.25;
const AVG_SLACK: f64 = 0.5;
const WORST_FACTOR: f64 = 1.6;
const WORST_SLACK: f64 = 3.0;
/// The target every stress scenario should reach (user, 2026-12-14: weak machines must run all of it): ≥ 60 fps
/// average, no frame over 33.3 ms (here on the RTX 4070 at 1280×720; the weak-machine profile is stricter).
const STRESS_AVG: f64 = 16.7;
const STRESS_WORST: f64 = 33.3;

struct Run {
    lines: Vec<String>,
    fails: usize,
    passes: usize,
}

impl Run {
    fn ok(&mut self, s: String) {
        self.passes += 1;
        self.lines.push(format!("ok    {s}"));
    }
    fn fail(&mut self, s: String) {
        self.fails += 1;
        self.lines.push(format!("FAIL  {s}"));
        eprintln!("FAIL  {s}");
    }
    fn note(&mut self, s: String) {
        self.lines.push(format!("note  {s}"));
    }
}

/// `name: script` lines (blank lines and `#` comments skipped).
fn named(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once(':').map(|(a, b)| (a.trim().to_string(), b.trim().to_string())))
        .collect()
}

/// Run this exe headless; returns (exit ok, stdout).
fn child(png: &Path, size: &str, script: &str) -> (bool, String) {
    let exe = std::env::current_exe().expect("exe path");
    let out = Command::new(exe).args(["--shot", &png.to_string_lossy(), "--size", size, "--script", script, "--nolog"]).output();
    match out {
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            if !o.status.success() && !o.stderr.is_empty() {
                text += "\n";
                text += &String::from_utf8_lossy(&o.stderr);
            }
            (o.status.success(), text)
        }
        Err(e) => (false, format!("could not start: {e}")),
    }
}

/// First line of a child's output that explains a failure.
fn why(text: &str) -> String {
    text.lines()
        .find(|l| l.starts_with("FAIL") || l.starts_with("error") || l.contains("panicked"))
        .unwrap_or("crashed (no output)")
        .chars()
        .take(220)
        .collect()
}

fn metrics(text: &str) -> BTreeMap<String, f64> {
    text.lines()
        .filter_map(|l| l.strip_prefix("METRIC "))
        .filter_map(|l| l.split_once(' ').and_then(|(k, v)| v.trim().parse().ok().map(|v| (k.to_string(), v))))
        .collect()
}

/// Reads the PNGs `headless::write_png` writes (8-bit RGBA, stored deflate blocks). Returns (w, h, rgba).
fn read_png(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let d = std::fs::read(path).ok()?;
    let mut i = 8;
    let (mut w, mut h, mut z) = (0u32, 0u32, Vec::new());
    while i + 8 <= d.len() {
        let n = u32::from_be_bytes(d[i..i + 4].try_into().ok()?) as usize;
        let ty = &d[i + 4..i + 8];
        let body = d.get(i + 8..i + 8 + n)?;
        match ty {
            b"IHDR" => {
                w = u32::from_be_bytes(body[0..4].try_into().ok()?);
                h = u32::from_be_bytes(body[4..8].try_into().ok()?);
            }
            b"IDAT" => z.extend_from_slice(body),
            _ => {}
        }
        i += 12 + n;
    }
    // zlib header, then stored blocks only
    let mut raw = Vec::new();
    let mut p = 2;
    loop {
        let last = *z.get(p)? & 1;
        if z[p] & 6 != 0 {
            return None;
        }
        let n = u16::from_le_bytes(z.get(p + 1..p + 3)?.try_into().ok()?) as usize;
        raw.extend_from_slice(z.get(p + 5..p + 5 + n)?);
        p += 5 + n;
        if last == 1 {
            break;
        }
    }
    let row = w as usize * 4 + 1;
    let mut px = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h as usize {
        px.extend_from_slice(raw.get(y * row + 1..(y + 1) * row)?);
    }
    Some((w, h, px))
}

/// (mean channel difference, share of pixels with a channel off by more than 40), and a difference image.
fn compare(a: &[u8], b: &[u8]) -> (f64, f64, Vec<u8>) {
    let (mut sum, mut changed) = (0u64, 0usize);
    let mut img = Vec::with_capacity(a.len());
    for (pa, pb) in a.chunks(4).zip(b.chunks(4)) {
        let mut m = 0u8;
        for c in 0..3 {
            let dd = pa[c].abs_diff(pb[c]);
            sum += dd as u64;
            m = m.max(dd);
        }
        if m > 40 {
            changed += 1;
        }
        let k = (m as u32 * 4).min(255) as u8;
        img.extend_from_slice(&[k, k / 3, pa[1] / 4, 255]);
    }
    let n = (a.len() / 4).max(1);
    (sum as f64 / (n * 3) as f64, changed as f64 / n as f64, img)
}

fn baselines(path: &Path) -> BTreeMap<String, (f64, f64)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let v: Vec<&str> = l.split_whitespace().collect();
            Some((v.first()?.to_string(), (v.get(1)?.parse().ok()?, v.get(2)?.parse().ok()?)))
        })
        .collect()
}

pub fn main(args: &[String]) {
    let mode = args.iter().skip_while(|a| *a != "--qa").nth(1).cloned().unwrap_or_else(|| "quick".into());
    let only = args.iter().skip_while(|a| *a != "--only").nth(1).cloned();
    let root = PathBuf::from("qa");
    let local = root.join("local");
    let out = local.join("out");
    let refs = local.join("refs");
    for d in [&out, &refs] {
        let _ = std::fs::create_dir_all(d);
    }
    let accept = mode == "accept";
    let full = mode == "full";
    let wanted = |kind: &str| only.as_deref().map_or(true, |o| o == kind);
    let mut run = Run { lines: Vec::new(), fails: 0, passes: 0 };
    let t0 = std::time::Instant::now();

    // ---- scenarios ----
    if !accept && wanted("scenarios") {
        let mut files: Vec<PathBuf> = std::fs::read_dir(root.join("scenarios")).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "txt")).collect()).unwrap_or_default();
        files.sort();
        for f in files {
            let name = f.file_stem().unwrap().to_string_lossy().into_owned();
            let script = std::fs::read_to_string(&f).unwrap_or_default();
            if script.lines().next().is_some_and(|l| l.contains("full-only")) && !full {
                continue;
            }
            let t = std::time::Instant::now();
            let (ok, text) = child(&out.join(format!("scn-{name}.png")), "640x360", &script);
            let n = text.lines().filter(|l| l.starts_with("PASS")).count();
            if ok {
                run.ok(format!("scenario {name}: {n} checks ({:.0} s)", t.elapsed().as_secs_f32()));
            } else {
                run.fail(format!("scenario {name}: {}", why(&text)));
            }
        }
    }

    // ---- views ----
    if wanted("views") {
        for (name, script) in named(&root.join("views.txt")) {
            let png = out.join(format!("view-{name}.png"));
            let (ok, text) = child(&png, VIEW_SIZE, &script);
            if !ok {
                run.fail(format!("view {name}: {}", why(&text)));
                continue;
            }
            let rp = refs.join(format!("{name}.png"));
            if accept {
                let _ = std::fs::copy(&png, &rp);
                run.note(format!("view {name}: reference stored"));
                continue;
            }
            match (read_png(&png), read_png(&rp)) {
                (Some(a), Some(b)) if a.0 == b.0 && a.1 == b.1 => {
                    let (mean, share, img) = compare(&a.2, &b.2);
                    let line = format!("view {name}: mean diff {mean:.2}, changed {:.1} %", share * 100.0);
                    if mean > VIEW_MEAN || share > VIEW_SHARE {
                        let _ = crate::headless::write_png(&out.join(format!("diff-{name}.png")), a.0, a.1, &img);
                        run.fail(format!("{line} (diff-{name}.png; `--qa accept` if intended)"));
                    } else {
                        run.ok(line);
                    }
                }
                (Some(_), None) => run.note(format!("view {name}: no reference yet (run `--qa accept`)")),
                _ => run.fail(format!("view {name}: unreadable or resized image")),
            }
        }
    }

    // ---- perf ----
    if wanted("perf") {
        let bpath = local.join("baselines.txt");
        let mut base = baselines(&bpath);
        for (name, script) in named(&root.join("perf.txt")) {
            let (ok, text) = child(&out.join(format!("perf-{name}.png")), "1280x720", &script);
            let m = metrics(&text);
            let (Some(&avg), Some(&worst)) = (m.get("bench_avg_ms"), m.get("bench_worst_ms")) else {
                run.fail(format!("perf {name}: {}", if ok { "no bench result".into() } else { why(&text) }));
                continue;
            };
            let line = format!("perf {name}: avg {avg:.2} ms, worst {worst:.2} ms");
            if accept {
                base.insert(name.clone(), (avg, worst));
                run.note(format!("{line} (baseline stored)"));
                continue;
            }
            match base.get(&name) {
                Some(&(ba, bw)) => {
                    let line = format!("{line} (baseline {ba:.2} / {bw:.2})");
                    if avg > ba * AVG_FACTOR + AVG_SLACK || worst > bw * WORST_FACTOR + WORST_SLACK {
                        run.fail(line);
                    } else {
                        run.ok(line);
                    }
                }
                None => run.note(format!("{line} (no baseline yet)")),
            }
        }
        if accept {
            let text: String = base.iter().map(|(k, (a, w))| format!("{k} {a:.3} {w:.3}\n")).collect();
            let _ = std::fs::write(&bpath, text);
        }
    }

    // ---- soak ----
    if full && wanted("soak") {
        for (name, script) in named(&root.join("soak.txt")) {
            let t = std::time::Instant::now();
            let (ok, text) = child(&out.join(format!("soak-{name}.png")), "640x360", &script);
            if ok {
                run.ok(format!("soak {name} ({:.0} s)", t.elapsed().as_secs_f32()));
            } else {
                run.fail(format!("soak {name}: {}", why(&text)));
            }
        }
    }

    // ---- stress ----
    if (full || only.as_deref() == Some("stress")) && wanted("stress") {
        let bpath = local.join("stress-baselines.txt");
        let mut base = baselines(&bpath);
        for (name, script) in named(&root.join("stress.txt")) {
            let t = std::time::Instant::now();
            let (ok, text) = child(&out.join(format!("stress-{name}.png")), "1280x720", &script);
            let m = metrics(&text);
            let (Some(&avg), Some(&worst)) = (m.get("bench_avg_ms"), m.get("bench_worst_ms")) else {
                run.fail(format!("stress {name}: {}", if ok { "no bench result".into() } else { why(&text) }));
                continue;
            };
            if !ok {
                run.fail(format!("stress {name}: {}", why(&text)));
                continue;
            }
            let gpu = m.get("bench_gpu_wall_ms").copied().unwrap_or(0.0);
            let mem = m.get("mem_mb").copied().unwrap_or(0.0);
            let over = if avg > STRESS_AVG || worst > STRESS_WORST { format!(" · over target {STRESS_AVG:.0}/{STRESS_WORST:.0}") } else { String::new() };
            // where the time goes: the last bench's per-system averages
            let systems = text.lines().filter(|l| l.starts_with("step systems avg:")).last().unwrap_or("").trim_start_matches("step systems avg: ").to_string();
            let line = format!("stress {name}: avg {avg:.1} ms, worst {worst:.1} ms, gpu {gpu:.1} ms, mem {mem:.0} MB{over} ({:.0} s) · step {systems}", t.elapsed().as_secs_f32());
            if accept {
                base.insert(name.clone(), (avg, worst));
                run.note(format!("{line} (baseline stored)"));
                continue;
            }
            match base.get(&name) {
                Some(&(ba, bw)) if avg > ba * AVG_FACTOR + AVG_SLACK || worst > bw * WORST_FACTOR + WORST_SLACK => run.fail(format!("{line} (baseline {ba:.1} / {bw:.1})")),
                Some(&(ba, bw)) => run.ok(format!("{line} (baseline {ba:.1} / {bw:.1})")),
                None => run.note(format!("{line} (no baseline yet: `--qa accept --only stress`)")),
            }
        }
        if accept {
            let text: String = base.iter().map(|(k, (a, w))| format!("{k} {a:.3} {w:.3}\n")).collect();
            let _ = std::fs::write(&bpath, text);
        }
    }

    let secs = t0.elapsed().as_secs_f32();
    let date = std::env::var("QA_DATE").unwrap_or_else(|_| "?".into());
    let summary = format!("{date} — qa {mode}: {} passed, {} failed, {} notes ({secs:.0} s)", run.passes, run.fails, run.lines.iter().filter(|l| l.starts_with("note")).count());
    let report = format!("{summary}\n{}\n", run.lines.join("\n"));
    println!("{report}");
    let _ = std::fs::write(local.join("report.txt"), &report);
    if !accept && only.is_none() {
        let log = PathBuf::from("docs/qa/LOG.md");
        let _ = std::fs::create_dir_all("docs/qa");
        let mut prev = std::fs::read_to_string(&log).unwrap_or_else(|_| "# QA log\n\nOne line per `tools/qa.sh` run (newest last). Failures are listed under their run.\n\n".into());
        prev += &format!("- {summary}\n");
        for l in run.lines.iter().filter(|l| l.starts_with("FAIL")) {
            prev += &format!("  - {}\n", &l[6..]);
        }
        let _ = std::fs::write(&log, prev);
    }
    if run.fails > 0 {
        std::process::exit(1);
    }
}
