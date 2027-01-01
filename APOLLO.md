# Hosting with Apollo

Echo-RS can send its arena matches to Apollo, which looks for cheaters. It only does that with a `central.json` beside the server. Without
that file it sends nothing at all.

## Set it up

1. Get your own `central.json` from whoever invited you to host.
2. Put it next to `echo-rust-server.exe`.
3. In the launcher, make sure *Record arena matches* is ticked.
4. Start the server again.

It works when the log says `matches are sent to Apollo` and `Apollo answers`.

## If something is wrong

| Problem | Fix |
|---|---|
| The log says nothing about Apollo | `central.json` must be next to `echo-rust-server.exe`, and not be called `central.json.txt` |
| `central.json can't be used` | Ask for a new file |
| `Apollo can't be reached` | Check your internet. Matches wait on your PC and are sent later |

## What it sends

Only arena matches: what the players' games send to the server, their names, account numbers and connection quality, and the match's
replay if Apollo asks for it. **Never** IP addresses, your sign-in, your files, voice, or lobby and combat matches. Please tell your
players that matches are recorded and checked.

Never share your `central.json`. If it gets out, say so and you get a new one.

The code for it: `src/engine/apollo.rs`, `feed.rs` and `wire_apollo.rs`.
