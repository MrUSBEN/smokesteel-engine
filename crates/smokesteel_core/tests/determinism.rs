//! Multiplayer-ready checks (ENGINE-SPEC `[netplan]`): input is commands, a recorded session replays into a fresh
//! game with the same seed, and the gameplay state ends up the same.

use smokesteel_core::math::v3;
use smokesteel_core::tools::BOMB;
use smokesteel_core::{Cmd, Game, Key};

const DT: f32 = 1.0 / 60.0;

fn game() -> Game {
    let mut g = Game::new_with(3, false);
    g.start(true);
    g
}

/// The scripted session: walk, look around, swing, and a blast in the middle (a world event, same tick in both runs).
fn drive(g: &mut Game, t: u64) {
    match t {
        5 => g.apply(0, Cmd::KeyDown(Key::W)),
        40 => g.apply(0, Cmd::Look(120.0, -10.0)),
        60 => g.apply(0, Cmd::KeyUp(Key::W)),
        70 => g.apply(0, Cmd::MouseDown(0)),
        90 => g.apply(0, Cmd::MouseUp(0)),
        100 => g.explode(v3(6.0, 0.6, 3.0), BOMB, None),
        _ => {}
    }
}

#[test]
fn recorded_session_replays_to_the_same_state() {
    let mut a = game();
    a.start_recording();
    let mut hashes = Vec::new();
    for _ in 0..240 {
        let t = a.tick;
        drive(&mut a, t);
        a.step(DT);
        if a.tick % 40 == 0 {
            hashes.push(a.state_hash());
        }
    }
    let rec = a.stop_recording().unwrap();
    assert!(rec.cmds.len() >= 5, "commands were recorded");
    assert!(a.world.edited_count() > 0, "the blast is in the edit log");

    let mut b = game();
    let mut cur = 0;
    let mut got = Vec::new();
    for _ in 0..240 {
        b.replay_tick(&rec, &mut cur);
        if b.tick == 100 {
            b.explode(v3(6.0, 0.6, 3.0), BOMB, None);
        }
        b.step(DT);
        if b.tick % 40 == 0 {
            got.push(b.state_hash());
        }
    }
    assert_eq!(cur, rec.cmds.len(), "every command replayed");
    let first_diff = hashes.iter().zip(&got).position(|(x, y)| x != y);
    assert_eq!(first_diff, None, "state diverged at checkpoint {first_diff:?} (every 40 ticks)");
}

#[test]
fn edit_log_starts_empty_and_drains() {
    let mut g = game();
    assert_eq!(g.world.edited_count(), 0, "building the level is not an edit");
    g.explode(v3(6.0, 0.6, 3.0), BOMB, None);
    g.step(DT);
    let n = g.world.take_edits().len();
    assert!(n > 0);
    assert!(g.world.take_edits().is_empty(), "taken edits are gone from the pending list");
    assert!(g.world.edited_count() >= n, "but stay marked as edited since load");
}

#[test]
fn commands_for_absent_players_are_dropped() {
    let mut g = game();
    let p = g.pl.p;
    g.apply(1, Cmd::KeyDown(Key::W));
    for _ in 0..30 {
        g.step(DT);
    }
    assert_eq!(g.foreign_cmds, 1);
    assert!((g.pl.p - p).len() < 0.01, "player 0 did not move on player 1's command");
}
