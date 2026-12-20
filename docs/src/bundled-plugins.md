# Bundled plugins

Every plugin below ships with Wavyzon and is compiled into the default build.
`WAVYZON_PLUGINS` picks which ones load (empty = all of them, in this order);
each reads its settings from `WAVYZON_PLUGIN_<NAME>_<KEY>`
([configuration](configuration.md#plugins)). `GET /v1/plugins` lists the ones a
node loaded.

| Plugin | What it does | State in the default build | Turn it off / on | Docs |
| --- | --- | --- | --- | --- |
| [`example`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-example) | The reference plugin: a `tone:` source (sine waves), a `bitcrush` filter, an event counter and a stats route | On | leave it out of `WAVYZON_PLUGINS` | [Writing plugins](plugins.md) |
| [`apo`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-apo) | Plays through Equalizer APO configurations and presets (parametric EQ, GraphicEQ, convolution, reverb) with `filters.pluginFilters.apo` | On | leave it out of `WAVYZON_PLUGINS` | [Equalizer APO](apo.md) |
| [`flowery`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-flowery) | Text-to-speech as a source, with LavaSrc's `ftts://` identifiers (lavalink-client's `source: "ftts"` works) | On, no key needed | `WAVYZON_PLUGIN_FLOWERY_ENABLED=false` | [Flowery TTS](flowery-tts.md) |
| [`genius`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-genius) | Lyrics from Genius, asked after LRCLIB and lyrics.ovh (`WAVYZON_LYRICS_ORDER`) | On; `WAVYZON_PLUGIN_GENIUS_ACCESS_TOKEN` recommended | `WAVYZON_PLUGIN_GENIUS_ENABLED=false` | [Genius lyrics](genius-lyrics.md) |
| [`access`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-access) | **Authentication and accounts**: users with their own `wz_` tokens and rights, sessions and players sandboxed per user, an admin center at `/v4/admin-center`, fail2ban for failed logins | Off until configured | set `WAVYZON_PLUGIN_ACCESS_ADMIN_TOKEN` (users, admin center) and/or `WAVYZON_PLUGIN_ACCESS_FAIL2BAN` | [Users & admin center](access.md) |
| [`takeover`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-takeover) | Checkpoints the resumable sessions every few seconds: after a restart, **even a crash**, the node rejoins voice and resumes the music where it was | On | `WAVYZON_PLUGIN_TAKEOVER_ENABLED=false` | [Takeover](takeover.md) |

Without `access`, the node knows one credential, `WAVYZON_PASSWORD`, and every
client that has it sees every session. With it, each user authenticates with
their own token and only sees their own sessions; the password keeps working
as the owner `""` (see [Users & admin center](access.md)).

A build without some of them: `cargo build --release -p wavyzon --no-default-features --features plugin-access,plugin-takeover`.
To write your own, see [Writing plugins](plugins.md).
