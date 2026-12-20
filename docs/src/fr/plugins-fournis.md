# Plugins fournis

Tous les plugins ci-dessous sont livrés avec Wavyzon et compilés dans le binaire
par défaut. `WAVYZON_PLUGINS` choisit ceux qui se chargent (vide = tous, dans cet
ordre) ; chacun lit ses réglages dans `WAVYZON_PLUGIN_<NOM>_<CLÉ>`
([configuration](../configuration.md#plugins)). `GET /v1/plugins` liste ceux
qu'un nœud a chargés.

| Plugin | Ce qu'il fait | Par défaut | Le couper / l'activer | Doc |
| --- | --- | --- | --- | --- |
| [`example`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-example) | Le plugin de référence : une source `tone:` (sinusoïdes), un filtre `bitcrush`, un compteur d'événements et une route de statistiques | Actif | le retirer de `WAVYZON_PLUGINS` | [Écrire des plugins](plugins.md) |
| [`apo`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-apo) | Joue à travers des configurations et préréglages Equalizer APO (égaliseur paramétrique, GraphicEQ, convolution, réverbération) avec `filters.pluginFilters.apo` | Actif | le retirer de `WAVYZON_PLUGINS` | [Equalizer APO](../apo.md) |
| [`flowery`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-flowery) | La synthèse vocale comme source, avec les identifiants `ftts://` de LavaSrc (le `source: "ftts"` de lavalink-client marche) | Actif, sans clé | `WAVYZON_PLUGIN_FLOWERY_ENABLED=false` | [Flowery TTS](../flowery-tts.md) |
| [`genius`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-genius) | Les paroles de Genius, demandées après LRCLIB et lyrics.ovh (`WAVYZON_LYRICS_ORDER`) | Actif ; `WAVYZON_PLUGIN_GENIUS_ACCESS_TOKEN` conseillé | `WAVYZON_PLUGIN_GENIUS_ENABLED=false` | [Paroles Genius](../genius-lyrics.md) |
| [`access`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-access) | **Authentification et comptes** : des utilisateurs avec leurs propres tokens `wz_` et leurs droits, des sessions et lecteurs isolés par utilisateur, un centre d'admin sur `/v4/admin-center`, fail2ban contre les échecs de connexion | Inactif tant qu'il n'est pas configuré | régler `WAVYZON_PLUGIN_ACCESS_ADMIN_TOKEN` (utilisateurs, centre d'admin) et/ou `WAVYZON_PLUGIN_ACCESS_FAIL2BAN` | [Utilisateurs et centre d'admin](../access.md) |
| [`takeover`](https://gitlab.com/ihrz/wavyzon/-/tree/main/plugins/wavyzon-plugin-takeover) | Enregistre un point de reprise des sessions reprenables toutes les quelques secondes : après un redémarrage, **même un crash**, le nœud rejoint le salon vocal et reprend la musique là où elle en était | Actif | `WAVYZON_PLUGIN_TAKEOVER_ENABLED=false` | [Takeover](../takeover.md) |

Sans `access`, le nœud ne connaît qu'un identifiant, `WAVYZON_PASSWORD`, et tout
client qui l'a voit toutes les sessions. Avec lui, chaque utilisateur se connecte
avec son propre token et ne voit que ses sessions ; le mot de passe reste valable
comme propriétaire `""` (voir [Utilisateurs et centre d'admin](../access.md)).

Takeover en bref : sans lui, la reprise ne marche qu'après un arrêt propre
(`WAVYZON_STATE_FILE`). Avec lui, un crash, un `kill -9` ou une coupure ne font
perdre au plus qu'un intervalle de lecture (5 s par défaut,
`WAVYZON_PLUGIN_TAKEOVER_INTERVAL_MS`). Seules les sessions dont le bot a activé
la reprise sont gardées, et seulement pendant leur délai de reprise.

Pour écrire le vôtre : [Écrire des plugins](plugins.md).
