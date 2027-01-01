# Maps from the CDN

## For hosts

This is on by default, and there is nothing to set. The server reads the same list as the players' games (EVR-Runtime): `https://raw.githubusercontent.com/EchoVRCE/cdn-manifest/main/manifest.json`, with the files on `cdn.readyatdusk.com`. It loads only the server files in it, `server/prod/<map>.server.json`, about 1 to 3 MB each for the game's own levels, and never the levels themselves. Beta folders aren't read.

- **To turn it off,** write `maps_cdn=off` under `[server]` in `echocombat.ini` beside the server, or start with `--maps-cdn off` (`ERS_MAPS_CDN`), which goes before the file.
- **Another address** in the same place (`maps_cdn=https://example.com/maps`) loads `manifest.json` and the files from that folder instead. With `ECHO_NO_CDN=1` in the environment the server takes maps only from an address on the same machine (`http://127.0.0.1`); that is for tests.
- **When it looks:** at the start, about every five minutes, and when a match is asked for on a map from there (at most once a minute) or on a level it doesn't know (at most every 30 seconds). Such a match waits a few seconds at most.
- **New and changed maps** count from the next match on, without a restart. A match that runs keeps its map to its end, private restarts included. A map taken off the list gets no new matches.
- **Without the CDN** the server runs with the maps it loaded the last time, or as without custom maps. A start waits 5 seconds at most, the first one up to 20 when files are listed. What is late follows while the server runs.
- **The files** are kept in `maps-cdn` in the data folder and may be deleted at any time. In a container, put that folder on a volume, else every start loads all of them again. Servers may share a data folder.
- **Your own files** (`--maps`) go before the CDN's for the same level.

## For whoever keeps the list

A server file is an entry like any other, in the list's own format:

```json
"server/prod/my_map.server.json": { "sha256": "<SHA-256 of the file>" }
```

To publish a map:

1. Get the author's agreement and the approval of the CDN's maintainers. Without both, nothing goes on the list.
2. Upload the map (`pc/prod/<map>.kfclvl`) and its server file (`server/prod/<map>.server.json`) to `cdn.readyatdusk.com` and `cdn2.readyatdusk.com`. Quest players need the map in a Quest pack (`quest/prod/content-*.zip`) as well.
3. Download both from both addresses and compare the SHA-256. If an old file comes, the cache isn't through yet.
4. Add both lines to `manifest.json` in one commit. If they must be separate, the players' first: as soon as the server file is listed, servers say that they host the map.
5. Within about 10 minutes a server's log says `map loaded from the CDN`.

To take a map back, remove both lines in one commit. The files can go later. A list that has only the players' files takes all server files back at once; one that names nothing at all, or can't be read, changes nothing.

**Changed maps.** A changed map can keep its name. Put the new players' file and the new server file on the list in one commit. Servers use the new one within about 10 minutes. A player's game loads it while it runs and uses it from its next start. Until then the two can differ, so goals, doors or objects may not match, and nothing compares the versions yet. Use a new name only if both versions are to be played side by side.

**Names.** Give a custom map a level name of its own, don't replace one of the game's levels with it. The matchmaker sees names only, no versions, so it can't tell the two apart.

**The game's own levels.** A file for one of them (`mpl_arena_a.server.json`) needs nothing more: that the list names its SHA-256 is the permission. It must fit the version of the level that the players have at that moment. While a seasonal lobby is out, for example, don't list the server file of the usual one.

**Limits.** The part before `.server.json` may have letters, digits, `.`, `_` and `-`. It doesn't have to be the level's name; that is in the file. A server takes 64 files, 16 MB each and 128 MB together.

**The list isn't signed.** Whoever can change it decides which maps the servers host and, with a file for one of the game's own levels, how matches there run.
