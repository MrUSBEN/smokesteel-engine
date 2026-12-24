//! Player input as commands (multiplayer-ready rule, ENGINE-SPEC `[netplan]`).
//!
//! Everything a player does reaches the game as a `Cmd` through `Game::apply(player, cmd)`. Commands are applied at
//! once (no added input latency) and, when recording is on, stamped with the sim tick they arrived in, so a recorded
//! session can be replayed into a fresh `Game` with the same seed (replays, bots, tests, later the network).
//! Only player 0 exists today; commands for other players are counted and dropped until `Game` holds many players.

use crate::game::{Game, Key};

/// One player action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    KeyDown(Key),
    KeyUp(Key),
    /// Mouse button 0 left, 1 middle, 2 right.
    MouseDown(u8),
    MouseUp(u8),
    /// Look: mouse movement in pixels.
    Look(f32, f32),
    Wheel(i32),
    /// Wield tool by tool index.
    Select(usize),
    /// The window lost focus: let go of everything.
    FocusLost,
    /// Edit mode: change the world (`edit.rs`).
    Edit(crate::edit::Op),
    Undo,
    Redo,
    /// Run with these detail sims (`detail::DETAILS`, a bit each).
    Detail(u32),
}

/// A command stamped with the tick it arrived in and who sent it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stamped {
    pub tick: u64,
    pub player: u8,
    pub cmd: Cmd,
}

/// Recorded commands of a session.
#[derive(Default, Clone, Debug)]
pub struct Recording {
    pub seed: u64,
    pub cmds: Vec<Stamped>,
}

impl Game {
    /// Apply one player command now (and record it when recording).
    pub fn apply(&mut self, player: u8, cmd: Cmd) {
        if let Some(r) = &mut self.recording {
            r.cmds.push(Stamped { tick: self.tick, player, cmd });
        }
        if player != 0 {
            self.foreign_cmds += 1;
            return;
        }
        if let Some(l) = &mut self.cmd_log {
            if !matches!(cmd, Cmd::Look(..)) && l.len() < 4096 {
                l.push((self.now, cmd));
            }
        }
        match cmd {
            Cmd::KeyDown(k) => self.key_down(k),
            Cmd::KeyUp(k) => self.key_up(k),
            Cmd::MouseDown(b) => self.mouse_down(b),
            Cmd::MouseUp(b) => self.mouse_up(b),
            Cmd::Look(dx, dy) => self.mouse_move(dx, dy),
            Cmd::Wheel(d) => self.wheel(d),
            Cmd::Select(i) => self.select(i),
            Cmd::FocusLost => self.focus_lost(),
            Cmd::Edit(op) => self.edit(op),
            Cmd::Undo => self.undo_edit(),
            Cmd::Redo => self.redo_edit(),
            Cmd::Detail(set) => self.apply_detail(set),
        }
    }

    /// Start recording commands from this tick on.
    pub fn start_recording(&mut self) {
        // (a fresh game runs every detail sim)
        let set = self.detail();
        let cmds = if set == crate::detail::ALL { Vec::new() } else { vec![Stamped { tick: self.tick, player: 0, cmd: Cmd::Detail(set) }] };
        self.recording = Some(Recording { seed: self.seed, cmds });
    }

    pub fn stop_recording(&mut self) -> Option<Recording> {
        self.recording.take()
    }

    /// Feed a recording's commands for the current tick (call before each `step` while replaying).
    pub fn replay_tick(&mut self, rec: &Recording, cursor: &mut usize) {
        while let Some(s) = rec.cmds.get(*cursor) {
            if s.tick > self.tick {
                break;
            }
            let s = *s;
            *cursor += 1;
            self.apply(s.player, s.cmd);
        }
    }

    /// Order-independent fingerprint of the gameplay state that must match between machines: voxels, loose bodies,
    /// people, the player. Cosmetic state (particles, smoke, sounds) is left out on purpose.
    pub fn state_hash(&self) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut mix = |v: u64| {
            h ^= v;
            h = h.wrapping_mul(0x100000001b3);
        };
        let mut pages: Vec<(usize, &[u8; 4096])> = self.world.mat.pages().collect();
        pages.sort_by_key(|p| p.0);
        for (c, p) in pages {
            for (o, &m) in p.iter().enumerate() {
                if m != 0 {
                    mix((c as u64).wrapping_mul(4099) ^ o as u64 ^ ((m as u64) << 40));
                }
            }
        }
        let q = |f: f32| (f * 1000.0).round() as i64 as u64;
        for b in &self.bodies {
            mix(b.id as u64);
            mix(q(b.pos.x));
            mix(q(b.pos.y));
            mix(q(b.pos.z));
        }
        for c in &self.chars {
            mix(c.id as u64);
            mix(q(c.pos.x));
            mix(q(c.pos.z));
        }
        mix(q(self.pl.p.x));
        mix(q(self.pl.p.y));
        mix(q(self.pl.p.z));
        if self.detail() != crate::detail::ALL {
            mix(self.detail() as u64);
        }
        h
    }
}
