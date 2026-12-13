Teyvin Companion is a build of [Irminsul](https://github.com/konkers/irminsul) v__UPSTREAM__ (commit `__SHA__`) that
shares its exports with [Teyvin](https://teyvin.app), a Genshin Impact planner, through a local relay on `127.0.0.1`.
Instructions are on [teyvin.app](https://teyvin.app/en/companion).

## Changes

- Live tracking no longer freezes during long sessions: when the capture missed a single network packet, item counts
  stopped updating until you logged in again, while Teyvin still showed "Live".
- "Live" now only lights up while the game server's messages are actually being read.
- Based on Irminsul 0.2.3.

## Credits

Built on [Irminsul](https://github.com/konkers/irminsul) by Konkers and the projects it credits. MIT license, like
Irminsul. Unofficial fan project, not affiliated with HoYoverse or with the authors of Irminsul: please report issues
[here](https://github.com/kevinfern06/teyvin-compagnon/issues), not to them.
