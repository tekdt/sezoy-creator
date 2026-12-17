# SEZOY Bootstrap Creator

[English](README.md) · [Tiếng Việt](README.vi.md)

SEZOY Bootstrap Creator makes a USB stick or internal drive that boots into the SEZOY network install environment. The program signs in to SaaS with a parent token or with an account and password, requests a child token for the device you are about to create, then writes the boot file tree (iPXE + GRUB2, UEFI/Secure Boot and BIOS) to the disk you selected. The `sezoy-client.json` file that holds the bootstrap token lands in the output directory of each creation run.

The tool has two ways to use it: a web interface on loopback (default `http://127.0.0.1:8765`) and a CLI with the commands `serve`, `auth-device`, `auth-login`, `build-media`, `fetch-assets`, `mok-gen`, `mok-check`.

## Requirements

- Rust through `rustup` to run from source. The `cargo` command must be on your `PATH`.
- `curl` on your `PATH`. Creator uses curl to call the SaaS API and to download assets. Windows 10 and later ship with `curl.exe`.
- Administrator rights (Windows) or `sudo` (Linux) when writing to a real disk. You only need them for the process that opens the device for writing.
- A connection to the SaaS server (`https://tekdt.org`) when signing in and when creating a child token.
- An asset directory that holds the hash-pinned boot files: GRUB2 shim/core, GRUB2 modules and iPXE. Run `fetch-assets` to download the files that have an official source. The Secure Boot copies of `ipxe-shim.efi` and `ipxe.efi` have no download source and must already sit in the asset directory.

## Run from source

Windows:

```bat
run.bat                  REM open the web UI at http://127.0.0.1:8765
run.bat help             REM list the CLI commands
run.bat test             REM run the whole cargo test suite
run.bat check            REM fmt --check + clippy -D warnings + tests
run.bat examples         REM list the test examples
run.bat ex <name> [...]  REM run one example
```

On Linux or WSL, replace `run.bat` with `run.sh`, for example `bash run.sh gui`.

`run.bat` takes its defaults from environment variables. Override them when you need to:

| Variable | Default |
|---|---|
| `SEZOY_BASE_URL` | `https://tekdt.org` |
| `SEZOY_LABEL` | `local` |
| `SEZOY_OUT` | `<repo>\.run-out` |
| `SEZOY_RES` | `local-resource` |
| `SEZOY_BIND` | `127.0.0.1:8765` |
| `SEZOY_ASSETS` | `<repo>\assets` |

If the SEZOY repo sits next to this one (`..\SEZOY`), `run.bat` copies `ipxe-shim.efi`/`ipxe.efi` into the asset directory when they are missing. Creator still checks the pinned hashes before it uses them.

## Use the web UI

Open the loopback address that `serve` prints, for example `http://127.0.0.1:8765`.

1. **Sign in.** Until you sign in, the page shows only the sign-in screen, no wizard. Pick one of the two tabs:
   - **Parent token** tab: paste the full parent token in `<id>.<secret>` form. Pasting only the `<id>` part returns a format error.
   - **Account** tab: enter the account and password. The tenant code field is only needed when the same account name exists in several tenants.

   You can tick **Remember sign-in for 30 days** before you sign in. Creator writes the encrypted saved session to disk on this machine only after sign-in succeeds. Turn it on only on a technician machine, never on a customer machine.

2. **Step 1, pick a disk.** The disk list shows a verdict for each disk. A system disk with free space on a volume stays selectable in sidecar mode: creator copies files and adds a boot entry, and never formats. Disks that cannot be written are blocked on the spot.

3. **Step 2, configure the media.** Pick the partition table (MBR or GPT), the data partition filesystem (exFAT, FAT32, NTFS, ext4), the architecture (x86_64 or aarch64) and the disk label. Creator checks the assets as soon as you enter this step and downloads any missing asset that has an official source. **Next** lights up only when every required asset is ready.

4. **Step 3, confirm.** Tick both confirmation boxes to light up **Next**. Picking a different disk or changing any option in step 2 clears both boxes. The boot menu timeout field shows only when the target is an internal drive. A USB stick boots on its own, so it has no such field.

5. **Step 4, create the boot media.** The child token dropdown sits right above the create button. The default entry is **Create a new child token**. Pick an existing token in the list to reuse it. A token already bound to another machine shows `(bound)` after its name. Click **Create boot media** to start. The job creates the child token (or reuses the one you picked), writes `sezoy-client.json` into the output directory, and only then writes the disk. **Cancel** lights up only while a job runs.

The **Account** menu (the hamburger button in the topbar) shows how many more devices your tenant quota allows, and has **Sign out**. On sign-out, if this machine holds a saved 30-day session that is still valid, creator asks whether to delete it too. Agree and the next Creator start forces a fresh sign-in. Decline and only the current session ends; the saved session stays. With no saved session, sign-out goes straight to the sign-in screen.

Every child token of your parent token appears in the list and stays selectable. When SaaS returns a recoverable copy of a token (sealed in its SecretVault at issue time, for tokens issued since CH-1249), the creator stores the secret in this machine's encrypted local store, so a token created on another machine can be reused here. Tokens issued before CH-1249 exist on SaaS as hashes only and cannot be recovered; picking one stops the job at start with a clear error, so pick **Create a new child token** for those.

## Use the CLI

Sign in with an account to get a parent token, exchange it for a child token, and write `sezoy-client.json` into `--out-dir`:

```bat
auth-login --base-url https://tekdt.org --account <acc> --label <machine-name> ^
           --out-dir <output-dir> --resource-id <id> --password-stdin
```

The device approval flow (RFC 8628) replaces the password sign-in with the `auth-device` command, using the same arguments minus `--account`/`--password-*`. It requests a device code, waits for the user to approve it in a browser, then writes the same config file.

Run the web UI directly, without `run.bat`:

```bat
serve --base-url https://tekdt.org --label <machine-name> --out-dir <output-dir> ^
      --resource-id <id> --assets-dir <asset-dir> [--bind 127.0.0.1:8765]
```

`serve` reloads an existing `sezoy-client.json` from `--out-dir` when the file belongs to the same SaaS. The UI binds loopback only. The `--devices-json <snapshots.json>` option swaps the real disk enumerator for a JSON file, for lab use.

Build the boot file tree into an output directory without writing a disk:

```bat
build-media --target x86_64-uefi-sb --assets-dir <asset-dir> ^
            --iso <ipxe.iso-file> --out-dir <output-dir> ^
            --base-url https://tekdt.org --client-config <sezoy-client.json>
```

A target takes the form `<arch>-<bios|uefi[-sb|-nosb]>`: `x86_64-bios`, `x86_64-uefi-sb`, `x86_64-uefi-nosb`, `i386-bios`, `i386-uefi-nosb`, `aarch64-uefi-sb`, `aarch64-uefi-nosb`. The web UI always builds universal media for the architecture you picked (UEFI with Secure Boot, with GRUB branching to BIOS or UEFI at runtime); an explicit CLI target is for the case where you need one fixed firmware. `--auth-base-url` sets the base embedded in `autoexec.ipxe`, default `http://child.tekdt.org`. `--allow-unpinned` accepts GRUB2 files signed by a distro that the pin table has no hash for. `--fetch` downloads missing assets from official sources before building.

Download the pinned assets into the asset directory:

```bat
fetch-assets --assets-dir <asset-dir> [--target x86_64-uefi-sb]
```

Without `--target`, creator downloads every pinned asset. Only hosts on the hard-coded allowlist may be downloaded from, every download passes a sha256 check, and files already present are skipped.

Generate MOK keys to sign an ISO that has no Secure Boot support:

```bat
mok-gen --out-dir <output-dir>    REM creates private.pem, mok.cer, mok.esl
mok-check <file.cer>              REM prints the fingerprint of a .cer file
```

Run `sezoy-creator help` to see every argument of every command.

## Build the release

One command builds all 9 products (static-CRT Windows `.exe` and static Linux musl builds for amd64/i386/arm64, plus `.deb` packages) into `dist/`:

```bat
build.bat
```

```sh
bash build.sh
```

The scripts check for the toolchains they need and install what is missing. The Linux binaries are fully static musl builds with no interpreter and no dynamic libraries, so the `.deb` packages declare no `Depends` and run on any Debian-family release whatever its glibc version. [BUILD.md](BUILD.md) covers the options, why zig and musl, and how the `.deb` packages are assembled.

To build on the repository itself, use the **Build worker** GitHub Actions workflow (`.github/workflows/build-worker.yml`): open the **Actions** tab, choose **Build worker**, and click **Run workflow**. Leaving `release_tag` empty builds all 9 products and keeps them as downloadable artifacts without publishing a release. Pushing a `vX.Y.Z` tag, or filling `release_tag` with that tag when running the workflow, also publishes a GitHub release with the 9 files and `SHA256SUMS.txt` under the same name as the tag.

## Limits to know

- The web UI listens on loopback only. Put something else in front of it before you expose it to anyone else; creator does not open itself to the network.
- Writing a whole target disk wipes every byte on that disk. A system disk takes sidecar writes only and is never formatted, in any case.
- The saved 30-day session is encrypted per machine (DPAPI on Windows). Copying the config directory to another machine does not decrypt it.
- Sign-in is a condition of every media creation: the media carries the child token of the tenant you signed in with, and a missing token stops the job with an error instead of writing unusable media.
- Some assets, including the Secure Boot `ipxe-shim.efi` and `ipxe.efi`, must ship inside the asset directory. Creator reports them missing in plain words instead of skipping them silently.

## License

MIT, see [LICENSE](LICENSE).
