# Smokesteel

**A voxel world where everything can be broken, burned, melted or flooded.**

> **Tech demo, under development.** This is not a finished game. There are no levels or goals yet, things will break in ways
> they shouldn't, and every version changes a lot.

![A city skyline in the evening light](docs/images/city.jpg)

Smokesteel is a game engine written from scratch in Rust, and the start of a heist game built with it. The world is made of
5 cm blocks, and nothing in it is just scenery: walls crack, steel dents and tears, fires spread through houses, and towers
come down when you take out what holds them up.

## What you can do in the demo

| | |
|---|---|
| ![A tower block collapsing](docs/images/tower-falling.jpg) | ![A huge missile exploding over downtown](docs/images/titan-missile.jpg) |
| **Bring down buildings.** Blow away the base and the weight above does the rest. | **Overdo it.** Missiles go from "one wall" to "that was a district". |
| ![A house on fire](docs/images/house-fire.jpg) | ![A lake with the city behind it](docs/images/lake.jpg) |
| **Set things on fire.** Fire spreads, needs air, smokes and burns out. | **Explore a big open map** with a city, villages, lakes, a river and mountains. |

- Cut, smash, shoot, burn and blast with 17 tools, from a crowbar to huge missiles, many with several modes
- Water, lava, acid and gas that flow, leak, cool down and react
- Heat that travels through materials: metal glows, melts and sets again
- Two jeeps to drive, residents who go about their day, weather, and day and night
- A build mode for painting, copying and placing whole buildings while you are in the world
- A smaller test room with labs for electricity, gases, ropes, metalwork and liquids

## Try it

1. Download `smokesteel.exe` from the [latest release](../../releases/latest).
2. Put it in a folder of its own (it writes its settings and logs next to itself) and start it.
3. Pick **Outskirts (big world)** in the start menu.

There is nothing to install. The exe isn't signed, so Windows may warn you the first time: choose *More info*, then *Run anyway*.

**You need** 64-bit Windows 10 or 11 and a graphics card with up-to-date drivers. It has only been tested on an RTX 4070.
On weaker PCs, open Settings and choose the **Weak** preset, or lower the **3D resolution**.

## Controls

| Key | Does |
|---|---|
| W A S D, Shift, Space, C | Move, sprint, jump, crouch |
| Left mouse | Use the tool |
| Right mouse | Grab things; with a tool that has options, hold it (or Q) for its menu |
| 1–0 or mouse wheel | Pick a tool |
| Tab / T | Inventory / tool shop |
| E | Use, pick up, get in or out of a jeep |
| R | Switch ammo, set off remote charges |
| V | Pour water |
| N | Fly |
| F | Flashlight |
| B | Build mode |
| Esc | Pause and settings |
| F3 | Performance figures |

## Known problems

- Very big events, such as a meteor storm over the city, still cause short stutters even on a fast PC
- Trees and bushes are switched off for now
- You can't save your world yet
- The people are simple figures, and there is little for them to do

## What comes next

The engine has reached a base we are happy with. Next is the first real level of the heist game.

## For developers

<details>
<summary>Building, testing and finding your way around the code</summary>

You need a current stable [Rust](https://rustup.rs) toolchain.

```
cargo run -p smokesteel_app --release      # the demo
cargo test -p smokesteel_core --release    # simulation tests
sh tools/qa.sh quick                       # tests, scenarios, screenshot and frame-time comparison
sh tools/release.sh                        # release exe without local paths in it
```

Pictures can be taken without opening a window:

```
target/release/smokesteel --shot out.png --script "outskirts; gpos 648 1900; gaim 648 80 2600; ready"
```

| Folder | Holds |
|---|---|
| `crates/smokesteel_core` | the simulation: no dependencies, tested on its own |
| `crates/smokesteel_app` | the desktop app: window, drawing, sound, menus, build mode |
| `projects/smokesteel` | the game's own data: materials, tools and other tables, reloaded when you save them |
| `docs` | [engine spec](docs/ENGINE-SPEC.md), [roadmap](docs/ROADMAP.md), [performance](docs/PERFORMANCE.md), [architecture review](docs/ARCHITECTURE-REVIEW.md) |
| `qa`, `tools` | automatic checks and scripts |
| `prototype` | the browser prototype it all started with |

Once per clone, turn on the commit check that keeps personal paths and names out: `git config core.hooksPath tools/hooks`

</details>

## Licence

All rights reserved: you are welcome to look around and play the demo, but please don't reuse the code or assets. See
[LICENSE](LICENSE).
