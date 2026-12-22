//! Smokesteel simulation core.
//!
//! Pure Rust, no dependencies and no graphics, so every rule can be unit-tested headless.
//! Holds the whole Vault Toy game: voxel world, materials, sheet metal, structural support, loose rigid bodies,
//! destruction, heat, water, smoke, effects, the player and the tools. The app crate only feeds input in and draws.
//! Behaviour reference: `prototype/vault-toy.html`; numbers and rules: `docs/ENGINE-SPEC.md`.

pub mod bigalloc;
pub mod actions;
pub mod attention;
pub mod bigevent;
pub mod blocks;
pub mod bodies;
pub mod buildings;
pub mod coarse;
pub mod load;
pub mod burnzone;
pub mod calls;
pub mod buoyancy;
pub mod carry;
pub mod columns;
pub mod cast;
pub mod combat;
pub mod contact;
pub mod cutter;
pub mod character;
pub mod damage;
pub mod debris;
pub mod edit;
pub mod demos;
pub mod feedback;
pub mod fire;
pub mod fireclock;
pub mod roomair;
pub mod blockfire;
pub mod fluids;
pub mod fx;
pub mod gore;
pub mod governor;
pub mod game;
pub mod heat;
pub mod input;
pub mod interact;
pub mod level;
pub mod live;
pub mod material;
pub mod metalblast;
pub mod math;
pub mod player;
pub mod pool;
pub mod present;
pub mod probe;
pub mod react;
pub mod gas;
pub mod paged;
pub mod moisture;
pub mod nav;
pub mod outskirts;
pub mod radiation;
pub mod electric;
pub mod hands;
pub mod gasgun;
pub mod soft;
pub mod ragdoll;
pub mod raycast;
pub mod routines;
pub mod rocket;
pub mod sandbox;
pub mod sheet;
pub mod slicer;
pub mod stability;
pub mod store;
pub mod structures;
pub mod terrain;
pub mod thermal;
pub mod tools;
pub mod vegetation;
pub mod vehicle;
pub mod weather;
pub mod world;

pub use game::{Game, Key};
pub use input::Cmd;
pub use level::{test_room, Exhibit};
pub use material::{color_of, hex_linear, material, srgb_to_linear, Material, MATERIALS};
pub use math::{v3, Quat, V3};
pub use sheet::{Sheet, Sheets};
pub use stability::{Region, Stability};
pub use world::{World, VS};
