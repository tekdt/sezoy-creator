# Changelog

## v0.1.1 — 2026-12-28

### Fixes

- USB media created by Creator can now be written to in Windows. The `SEZOY_DATA` partition previously opened read-only in Windows, so no new files could be copied into it.
- NTFS partitions created by Creator now mount healthy and writable in Windows without running `chkdsk` first. The initial volume is built with the required `$MFT` records (`$Quota`, `$ObjId`, `$Reparse`), `$Extend` index entries, `$Secure` indexes, `$Bitmap` padding bits and root security descriptor, so Windows does not mark the volume for repair.
- Fixed the `PartitionOffset` field in the data partition. It was written as 0 instead of the partition's real location on the disk.
- The progress status on the Create screen no longer repeats the stage, state and last log line (for example `Done: Done 100.0%, done`). The job log below the progress bar now shows detailed steps: target device, partition layout, boot files, GRUB BIOS, data partition and final result.
- When a write job finishes successfully, Creator refreshes the device list, clears the selected drive and returns to step 1 (Select drive) so the next drive can be written right away. Reloading during a running job keeps the progress screen; reloading after completion lands on step 1 instead of showing a finished job with a green step 1 and step 4.
- New USB drives plugged in while Creator is open now appear automatically on both Windows and Linux, without pressing F5.
- Fixed reformatting a USB drive with the FAT32 `SEZOY_DATA` partition failing with `os error 87` (`The parameter is incorrect`) on Windows. The GUI write job now wraps the raw disk handle with sector-aligned buffering, the same way the `build-media` command line path already did.
- The job log is now shared across all wizard steps, so after a media creation finishes it stays visible on steps 1, 2 and 3 as well as the Build step. It is kept after a page reload for the whole Creator session. A dashed separator line marks the start of each new media creation run, and the log box stays hidden while there is no log to show.
- Job log lines now show clear stage headings (for example `== Formatting boot partition ==`, `== Writing media tree ==`) and no longer repeat the stage name or byte progress on every update.
- The status pill now shows a plain `Signed in` label after signing in with an account and password instead of `Signed in (parent token)`.
- The sign-in buttons now show a spinner and `Signing in...` text while the request is in flight, and the form controls are disabled until the response arrives so repeated clicks cannot send duplicate requests to the SaaS server.
- Creating boot media now shows a toast notification in the bottom-right corner of the browser: green when the media is created successfully, red when the job fails, and yellow when it is cancelled. The toast dismisses itself after 5 seconds, can be closed by hand, and is translated in English, Vietnamese and Chinese.
- On the Remote tab, a client machine now shows the green online dot as soon as it first reports, but the Connect button stays disabled until the machine is actually ready for a remote connection (after authentication, in WinPE or Windows). Until then the card says it is online but not ready to connect yet, instead of offering a Connect button that cannot work.

### Remote

- New Remote tab: lists deployed machines and opens a machine's screen with the Connect button. Creator asks the SEZOY binary to open the session; the user does not request a ticket by hand.
- The machine list refreshes online status every 30–45 seconds on its own.
- When the server rotates `parent_token`, Creator signs out the old session instead of staying logged in with a dead token.

## v0.1.0

First release.

- Windows `.exe` for amd64, i386, arm64. Runs inside WinPE.
- Linux musl binaries for amd64, i386, arm64.
- Debian `.deb` packages for amd64, i386, arm64, with no declared dependencies.
