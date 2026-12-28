# Changelog

## v0.1.1 — 2026-12-28

### Fixes

- USB media created by Creator can now be written to in Windows. The `SEZOY_DATA` partition previously opened read-only in Windows, so no new files could be copied into it.
- Fixed the `PartitionOffset` field in the data partition. It was written as 0 instead of the partition's real location on the disk.

### Remote

- New Remote tab: lists deployed machines and opens a machine's screen with the Connect button. Creator asks the SEZOY binary to open the session; the user does not request a ticket by hand.
- The machine list refreshes online status every 30–45 seconds on its own.
- When the server rotates `parent_token`, Creator signs out the old session instead of staying logged in with a dead token.

## v0.1.0

First release.

- Windows `.exe` for amd64, i386, arm64. Runs inside WinPE.
- Linux musl binaries for amd64, i386, arm64.
- Debian `.deb` packages for amd64, i386, arm64, with no declared dependencies.
