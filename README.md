![Screenshot](docs/capture-en.png)

# Introduction

Teyvin Companion is a build of [Irminsul](https://github.com/konkers/irminsul) that shares its exports with
[Teyvin](https://teyvin.app), a Genshin Impact planner, instead of the clipboard or a file.

Irminsul's capture and export code is used unchanged, apart from a wider key search so that it also works when the
game is already running. Teyvin Companion adds a small HTTP relay that serves the latest GOOD export on
`127.0.0.1:47317`. The relay only answers requests from the Teyvin website, and nothing is sent over the network.
Like Irminsul, it needs to run with admin privileges (for the packet capture). It reads the account at login: if
the game is already running when it starts, log out and back in.

## Features

- Everything Irminsul exports: artifacts, weapons, materials and characters, plus the wish history
- Local relay serving the latest export to the Teyvin website
- Simple window showing the current state of the capture and the relay
- One-click updates, always confirmed by the user

## Installation

Instructions are on the [Teyvin website](https://teyvin.app/en/companion).

## Building

The `teyvin` folder contains the relay, the window and a script that applies them to an Irminsul source tree.
Releases are built from that tree with Irminsul's own build setup.

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io), certificate by
[SignPath Foundation](https://signpath.org) (application in progress: current releases are not signed yet).

- Committers and reviewers: [kevinfern06](https://github.com/kevinfern06)
- Approvers: [kevinfern06](https://github.com/kevinfern06)

Privacy policy: this program will not transfer any information to other networked systems unless specifically
requested by the user or the person installing or operating it. Its only connection to the Internet checks the
GitHub releases of this repository for a new version; the account data stays on the computer and is only served
to the Teyvin website on `127.0.0.1`.

## Thanks

Teyvin Companion is built entirely on [Irminsul](https://github.com/konkers/irminsul) by Konkers and on the
projects it credits. Teyvin Companion is not affiliated with Irminsul: please don't report issues with it to
the Irminsul project.

## License

MIT, like Irminsul.
