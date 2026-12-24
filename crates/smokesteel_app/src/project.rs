//! Project folders (ENGINE-SPEC `[project]`): a game's own data lives in `projects/<name>/` — `project.txt`, one file
//! per property table under `tables/`, and (edit mode) `prefabs/` and `levels/`. Table files hold every value of the
//! table (`live::write_table`); the running game reloads a table when its file changes on disk.
//!
//! Found next to the exe (`projects/`), one or two folders up (dist/ and target/release in the repo), or in the working
//! folder; `SMOKESTEEL_PROJECT` names another folder. Without one the built-in tables run as they are.
//!
//! `project.txt` says which detail sims the game uses (`detail = gas, heat`, or `all`; `smokesteel_core::detail`). A
//! project that has no such line runs the core only; without a project they all run.
use smokesteel_core::{detail, live, Game};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

pub const DEFAULT: &str = "smokesteel";

pub struct Project {
    pub root: Option<PathBuf>,
    /// Last seen change time per table file (by table index).
    seen: Vec<Option<SystemTime>>,
    last_poll: Instant,
    /// What the last load or reload did, for the debug panel and the log.
    pub msg: String,
    /// The detail sims project.txt lists, which reading of it that was (`Game::detail_ver`), and its change time.
    detail: u32,
    detail_ver: u32,
    text_seen: Option<SystemTime>,
    /// Detail sims picked in the debug panel, for the running game only.
    pub asked: Option<u32>,
}

/// The detail sims a project.txt lists (none without a `detail` line) and the names on it that are none.
pub fn detail_line(text: &str) -> (u32, Vec<String>) {
    let (mut set, mut bad) = (0, Vec::new());
    for l in text.lines() {
        let l = l.split('#').next().unwrap_or("");
        if let Some((k, v)) = l.split_once('=') {
            if k.trim() == "detail" {
                let (s, b) = detail::parse(v);
                set |= s;
                bad.extend(b);
            }
        }
    }
    (set, bad)
}

/// The project folder, if one exists.
pub fn find() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SMOKESTEEL_PROJECT") {
        return Some(PathBuf::from(p));
    }
    let mut c = Vec::new();
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        c.push(d.join("projects"));
        c.push(d.join("..").join("projects"));
        c.push(d.join("..").join("..").join("projects"));
    }
    c.push(PathBuf::from("projects"));
    c.into_iter().map(|d| d.join(DEFAULT)).find(|d| d.join("project.txt").is_file())
}

impl Project {
    pub fn open() -> Self {
        let mut p = Project { root: find(), seen: vec![None; live::tables().len()], last_poll: Instant::now(), msg: String::new(), detail: detail::ALL, detail_ver: 0, text_seen: None, asked: None };
        p.load_all();
        p
    }

    pub fn tables_dir(&self) -> Option<PathBuf> {
        self.root.as_ref().map(|r| r.join("tables"))
    }
    /// A subfolder of the project (created on demand): `prefabs`, `levels`.
    pub fn dir(&self, sub: &str) -> Option<PathBuf> {
        let d = self.root.as_ref()?.join(sub);
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    }

    fn file(&self, i: usize) -> Option<PathBuf> {
        Some(self.tables_dir()?.join(format!("{}.txt", live::tables()[i].name)))
    }

    fn mtime(p: &Path) -> Option<SystemTime> {
        std::fs::metadata(p).and_then(|m| m.modified()).ok()
    }

    /// Load every table file; a table without a file gets one written from the built-in values.
    pub fn load_all(&mut self) {
        let Some(dir) = self.tables_dir() else {
            self.msg = "no project folder: built-in tables".into();
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        let (mut vals, mut bad, mut wrote) = (0, 0, 0);
        for i in 0..live::tables().len() {
            let f = self.file(i).unwrap();
            match std::fs::read_to_string(&f) {
                Ok(text) => {
                    let (n, b) = live::load_table(&live::tables()[i], &text);
                    vals += n;
                    bad += b.len();
                }
                Err(_) => {
                    if std::fs::write(&f, live::write_table(&live::tables()[i])).is_ok() {
                        wrote += 1;
                    }
                }
            }
            self.seen[i] = Self::mtime(&f);
        }
        self.msg = format!("project tables: {vals} values{}{}", if wrote > 0 { format!(", {wrote} files written") } else { String::new() }, if bad > 0 { format!(", {bad} lines not understood") } else { String::new() });
        crate::devlog::line("PROJECT", self.msg.clone());
        self.read_text();
    }

    /// Read project.txt if it changed.
    fn read_text(&mut self) -> bool {
        let Some(f) = self.root.as_ref().map(|r| r.join("project.txt")) else { return false };
        let m = Self::mtime(&f);
        if m.is_none() || m == self.text_seen {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(&f) else { return false };
        self.text_seen = m;
        let (set, bad) = detail_line(&text);
        if set != self.detail || self.detail_ver == 0 {
            self.detail = set;
            self.detail_ver += 1;
        }
        let bad = if bad.is_empty() { String::new() } else { format!(", {} names not understood (first: {})", bad.len(), bad[0]) };
        crate::devlog::line("PROJECT", format!("detail sims: {}{bad}", detail::names(set)));
        true
    }

    /// Give `g` the project's detail sims (a new game, or the line changed) or what the debug panel asked for. Call
    /// between steps.
    pub fn apply(&mut self, g: &mut Game) {
        if g.detail_ver != self.detail_ver {
            g.detail_ver = self.detail_ver;
            g.set_detail(self.detail);
        }
        if let Some(set) = self.asked.take() {
            g.set_detail(set);
        }
    }

    /// Write every table's current values to its file (the debug panel's Save).
    pub fn save_all(&mut self) -> usize {
        let mut n = 0;
        for i in 0..live::tables().len() {
            if let Some(f) = self.file(i) {
                if std::fs::write(&f, live::write_table(&live::tables()[i])).is_ok() {
                    n += 1;
                    self.seen[i] = Self::mtime(&f);
                }
            }
        }
        self.msg = format!("saved {n} table files");
        n
    }

    /// Reload tables whose files changed (checked about once a second, or now with `force`). Call between steps.
    pub fn poll(&mut self, force: bool) -> Vec<&'static str> {
        let mut changed = Vec::new();
        if self.root.is_none() || (!force && self.last_poll.elapsed().as_secs_f32() < 1.0) {
            return changed;
        }
        self.last_poll = Instant::now();
        if self.read_text() {
            changed.push("project.txt");
        }
        for i in 0..live::tables().len() {
            let Some(f) = self.file(i) else { continue };
            let m = Self::mtime(&f);
            if m.is_some() && m != self.seen[i] {
                self.seen[i] = m;
                if let Ok(text) = std::fs::read_to_string(&f) {
                    let t = &live::tables()[i];
                    let (n, bad) = live::load_table(t, &text);
                    self.msg = format!("reloaded {}: {n} values{}", t.name, if bad.is_empty() { String::new() } else { format!(", {} lines not understood (first: {})", bad.len(), bad[0]) });
                    crate::devlog::line("PROJECT", self.msg.clone());
                    changed.push(t.name);
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_detail_line_lists_what_runs() {
        assert_eq!(detail_line("# a game\nname = X\n"), (0, vec![]));
        assert_eq!(detail_line("detail = all # everything\n").0, detail::ALL);
        assert_eq!(detail_line("#detail = all\ndetail = Gas, heat\n"), (1 << detail::GAS | 1 << detail::HEAT, vec![]));
        let (set, bad) = detail_line("detail = soft, lasers\r\n");
        assert_eq!((set, bad), (1 << detail::SOFT, vec!["lasers".to_string()]));
    }

    #[test]
    fn a_game_takes_the_line_once_and_again_when_it_changes() {
        let mut p = Project { root: None, seen: vec![], last_poll: Instant::now(), msg: String::new(), detail: 1 << detail::GAS, detail_ver: 1, text_seen: None, asked: None };
        let mut g = Game::new_with(1, false);
        p.apply(&mut g);
        assert_eq!(g.detail(), 1 << detail::GAS);
        // the panel's pick holds until the line changes
        p.asked = Some(detail::ALL);
        p.apply(&mut g);
        p.apply(&mut g);
        assert_eq!(g.detail(), detail::ALL);
        (p.detail, p.detail_ver) = (0, 2);
        p.apply(&mut g);
        assert_eq!(g.detail(), 0);
    }
}
