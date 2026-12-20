# Takeover

The `takeover` plugin makes a restart, **even a crash**, invisible to your
listeners: the node comes back, rejoins every voice channel on its own and goes
on playing the same track from where it was.

## Why

Wavyzon already resumes after a restart when your bot enabled resuming: with
`WAVYZON_STATE_FILE`, the sessions are saved while the node stops and restored
when it starts. But that file is only written on a **graceful** shutdown
(`SIGTERM`, `Ctrl+C`). A crash, a `kill -9`, an out-of-memory kill, a container
killed without its grace period or a power cut lose everything: the bot
reconnects to an empty node and the music stops.

Takeover writes a **checkpoint** of the resumable sessions every few seconds,
and restores the last one at start, whatever stopped the node.

## What is kept

Only sessions whose client enabled resuming (Lavalink: `PATCH /v4/sessions/{id}`
with `"resuming": true`, or your client's resume option), with each of their
players:

- the current track (with its `userData`) and its **position**;
- paused or playing, the volume, the filters, the bitrate;
- the **voice server** it was connected to, so the node rejoins the channel
  without waiting for the bot.

The queue itself lives in your bot (as with Lavalink): once the bot resumes its
session it carries on with its queue as usual.

## How a restart goes

1. The node starts and restores `WAVYZON_STATE_FILE` if there is one (graceful
   restart), then the takeover checkpoint, skipping the sessions the state file
   already brought back.
2. A session comes back only within its resume window (`timeout`), counted from
   the last checkpoint. An older checkpoint is ignored.
3. Each restored player rejoins its voice channel and plays its track from the
   checkpointed position: **at most one interval behind** after a crash
   (5 seconds by default), exactly where it was after a graceful stop.
4. Your bot reconnects and resumes its session (the same session id), as after
   any network blip. If it never does, the session expires at the end of its
   resume window and the player stops.

## Settings

| Variable | Default | Meaning |
| --- | --- | --- |
| `WAVYZON_PLUGIN_TAKEOVER_ENABLED` | `true` | `false` turns it off: sessions then resume after a graceful shutdown only (with `WAVYZON_STATE_FILE`). |
| `WAVYZON_PLUGIN_TAKEOVER_INTERVAL_MS` | `5000` | Checkpoint interval, 250 to 300 000 ms: the most playback a crash can rewind. Lower means fresher checkpoints and more small writes. |

The checkpoint is `$WAVYZON_DATA_DIR/plugins/takeover/checkpoint.json`. It holds
session ids and voice tokens, so it is written owner-only (`0600`, in a `0700`
directory), atomically (a temporary file renamed over the old one). It is
removed when no session is resumable, and never read past 16 MiB. Keep
`WAVYZON_DATA_DIR` on a persistent volume (the Docker image uses
`/var/lib/wavyzon`).

## Watching it

`GET /v1/plugins/takeover/` (with the node's password):

```json
{
  "intervalMs": 5000,
  "checkpoints": 1342,
  "failures": 0,
  "lastCheckpointUnixMs": 1797700000000,
  "lastCheckpointBytes": 2210,
  "lastError": null,
  "restored": { "sessions": 1, "players": 3, "skipped": 0, "ageMs": 4100 }
}
```

A failed write or restore is logged (`takeover failed`), counted in `failures`
and kept in `lastError`; it never stops the node. `restored` is `null` when the
node started without a checkpoint.

## For plugin authors

Takeover is an ordinary plugin built on the **state keeper** extension of the
plugin API (`Registry::state_keeper`, the `StateKeeper` and `NodeState`
traits): see [Writing plugins](plugins.md#8-state-keepers) to keep the sessions
somewhere else (a database, another machine).
