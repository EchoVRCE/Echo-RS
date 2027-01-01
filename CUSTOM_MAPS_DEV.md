# Custom maps

> **Beta.** Custom maps work, but expect rough edges, and please report what you find.

The server knows the objects, goals and walls of the game's own levels. For any other map it reads them from one small file, `<level>.server.json`, which the map's editor (EchoConstruct) writes. The map's own game mode can be in that file too, as a script that the server runs.

Nothing here is made for one map or one mode. The game's own arena, combat and lobby levels can run by such a file as well.

## Host a map
1. Put the map's `.server.json` into a folder and start the server with `--maps <folder>`. The log says `map file loaded`, or why not.
2. Add `--match-map <level name>` to open every arena and combat match on it, or `--lobby-map <level name>` for every social lobby (built-in backend).
3. Players need the level itself (`.kfclvl`) in their game.

The server tells its backend which custom maps it has, beside the game's own levels, and tells it again when that changes. So a backend that looks at this list sends matches on a custom map only to servers that have it.

## Maps from the community's list: on by default
The server reads the same list as the players' games (`EchoVRCE/cdn-manifest`) and downloads only the small server files on it (`server/prod/*.server.json`), never the levels.

- It asks for the list at the start, about every five minutes, and at some match starts, once a minute or less for a map it has. No restart is needed; a running match keeps its map.
- Every file must have the SHA-256 that the list names. The list itself isn't signed: whoever can change it decides which maps the servers host.
- A file on the list can also change how matches on one of the game's own levels run.
- **To turn it off:** start with `--maps-cdn off`, or write `maps_cdn=off` under `[server]` in `echocombat.ini`.

[CDN.md](crates/echo-server-map/CDN.md) has the details, also for whoever keeps the list.

## What a map file can do
- Goals, spawn points, zones, doors, breakable walls, pickups, turrets and loose or moving objects, with the map's own collision.
- Match time, rounds, points, respawn times, smaller teams and the disc's place after a goal.
- More than one disc in a match, more than two goals.
- Capture points and payloads on the map's own places and paths.
- Arena, combat and social lobby levels.

A damaged or hostile file is refused with a reason in the log, and the server goes on.

## Map scripts
- Scripts can use timers, variables shared with the players, events, zones, scores, damage, teams, objects, doors and the match's state.
- They have no access to files, the network, bans or accounts.
- Each has a set amount of work for a frame, and all together 4 ms by the clock. A script that keeps going over is stopped.
- They are read from JSON once, when the map loads. A script that needs something the server lacks is named in the log.
- `crates/echo-script/examples` has king of the hill, infection, gun game, race and tag.

## Options

| Option | What it does |
|---|---|
| `--maps` | A folder with map files of your own. They go before the list's |
| `--maps-cdn` | Another address for the list, or `off` |
| `--match-map` | Every arena and combat match opens on this map (built-in backend) |
| `--lobby-map` | Every social lobby opens on this map (built-in backend) |
| `--stock-map` | Allows a file of your own to change one of the game's levels |
| `--loading-limit` | Removes a player who is still loading after so many seconds |
| `--custom-map-rewards` | Wins, statistics and XP count on custom maps too |
| `--script-times` | Logs how long each match's scripts took |

## Without a map file
- Matches on levels that aren't the game's own give no wins, statistics or XP, unless `--custom-map-rewards` is set. They are never sent to Apollo (APOLLO.md).
- An own goal tells the speed and distance of its throw, and gives the points of the place it came from.
- The balance settings' `handicapping_disc_respawn_*_offset` decide where the disc starts after a goal.

## Cost
A full arena with 8 players takes about 55 ms of processor time for each second of play by the built-in rules and about 59 ms by a map file. By a file the first match needs about 70 MB of memory, each further one on the same map about 3 MB.

## Known limits
- Of the 1,664 kinds of steps in the game's own scripts, none is missing. 15 are built without a test, 184 answer no, 0 or empty with the reason written down, and 541 can't be exported by the editor.
- Two of the engine's events never reach scripts: `Actorhit` and `ongamespacedisabled`. A gun's `Fired`, `OwnerConnected` and `OwnerDisconnected`, and turrets that nobody holds, need their values in the map file.
- A script that another one switches off goes on. In the game only its events do; its waits and loops stand still.
- Two teams at most, and four players a team in a public arena. No computer players. No new weapons or ways to move, because those are in the game itself.
- Private combat on the game's own levels keeps the built-in rules while EchoCombat is on.
- Changed variables are hardly limited: a map that changes hundreds of them in every frame costs every player a lot of bandwidth.
- A player with a changed game can remove objects that a map's scripts made. The server slows that to 20 a second.
- The server doesn't notice when a player has another version of the map.

## Working on it
- `crates/echo-server-map`: reads and checks the files. `FORMAT.md` is the format. `cargo run --release -- check my_map.server.json` in that folder checks a file.
- `crates/echo-script`: runs the scripts.
- `src/engine/map_file.rs`, `map_cdn.rs`, `scripts.rs` and `steps_*.rs`: join both to a match.
- `cargo test --workspace` runs the tests of all three.
- The server is built with `panic = "abort"`: a panic ends every match on it, not only the one. The two crates forbid `unwrap`, indexing and panics by lint. The `steps_*.rs` files don't, and they work with values from map files, so check every number there before you index, divide or make a `Duration` of it.

No scripts, levels or other assets of the game are included.
