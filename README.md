# SEZOY Bootstrap Creator

[English](README.md) · [Tiếng Việt](README.vi.md)

SEZOY Bootstrap Creator writes a USB stick or a disk that boots into the SEZOY network install environment (iPXE + GRUB2, for UEFI and BIOS). It signs in to SaaS at `https://tekdt.org`, requests a child token for the machine you are about to create, writes `sezoy-client.json` with that token into the output directory, then writes the boot files to the disk you picked.

Two ways to run it: a web interface that listens on loopback only (default `http://127.0.0.1:8765`), and a CLI (`serve`, `auth-device`, `auth-login`, `build-media`, `fetch-assets`, `mok-gen`, `mok-check`). A system disk is never formatted. Creator can only add files to it (sidecar mode) and add a boot entry.

## Get a parent token first

You sign in to Creator with a parent token, or with an account and password. The parent token comes from your technician account at TekDT.

1. Open [https://tekdt.org](https://tekdt.org) and go to the SaaS portal at `https://tekdt.org/saas`.
2. In the **Technician** area, open the **Register** tab. You need the code of your provider (the company or team that sells you service). The code is the last part of the link your provider sent you, for example `https://tekdt.org/saas/<provider-code>` fills it in for you.
3. Fill in the provider code, an account name (3 to 64 characters: letters, digits, `.`, `_`, `-`), your name and email (both optional), and a password of at least 10 characters, entered twice. Solve the CAPTCHA and submit. If the portal shows Google or GitHub buttons, you can register with one of those instead.
4. Your account works at once. The portal shows your parent token once, in `<id>.<secret>` form. Copy it into a password manager right then. Paste the whole token into Creator, both parts included. Pasting only the `<id>` part gives a format error.
5. If you lose the token later, sign in to Creator with the account tab instead: account, password, and the provider code when the same account name exists in several providers.

The account menu in Creator shows how many more devices your provider quota allows.

## Run your own boot point

If you want to sell boot service instead of buying it, prepare your own VPS and register as a provider (tenant) with TekDT:

1. Get a VPS you control. It will serve your customers as one boot point in the SEZOY system.
2. At `https://tekdt.org/saas`, use the **Provider** area and its **Register** tab. Enter your provider name, choose a code (6 to 64 lowercase letters, digits, or hyphens), an email, a phone number (optional), an admin account name, and a password of at least 10 characters.
3. Your code becomes your address: technicians register under `https://tekdt.org/saas/<your-code>`, and their accounts, tokens, and media count against your provider.
4. TekDT reviews every provider request by hand. You get an email when yours is approved, and only then can the admin account sign in. Contact TekDT about your VPS at registration time so the approval and the boot point setup happen together.

## Requirements

- Rust through `rustup` to run from source. `cargo` must be on your `PATH`.
- `curl` on your `PATH`. Creator calls the SaaS API and downloads assets with it. Windows 10 and later ship `curl.exe`.
- Administrator rights on Windows, or `sudo` on Linux, for the process that writes a real disk.
- A connection to `https://tekdt.org` for sign-in and for requesting a child token.
- An asset directory with the hash-pinned boot files (GRUB2 shim/core and modules, iPXE). `fetch-assets` downloads the files that have an official source. The Secure Boot copies of `ipxe-shim.efi` and `ipxe.efi` have no download source and must already be in the asset directory.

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

On Linux or in WSL, use `run.sh` in place of `run.bat`, for example `bash run.sh gui`.

On Windows, `run.bat` runs the server in the terminal you already opened (no new console window); the server log stays in that terminal and `Ctrl+C` there stops it.

`run.bat` reads defaults from environment variables. Override them when you need to:

| Variable | Default |
|---|---|
| `SEZOY_BASE_URL` | `https://tekdt.org` |
| `SEZOY_LABEL` | `local` |
| `SEZOY_OUT` | `<repo>\.run-out` |
| `SEZOY_RES` | `local-resource` |
| `SEZOY_BIND` | `127.0.0.1:8765` |
| `SEZOY_ASSETS` | `<repo>\assets` |

If the SEZOY repo sits next to this one (`..\SEZOY`), `run.bat` copies `ipxe-shim.efi` and `ipxe.efi` into the asset directory when they are missing. Creator still checks the pinned hashes before it uses them.

## Use the web UI

Open the loopback address that `serve` prints, for example `http://127.0.0.1:8765`.

1. **Sign in.** Until you sign in, the page shows only the sign-in screen. Two tabs:
   - **Parent token**: paste the full token, `<id>.<secret>`.
   - **Account**: account and password. The provider code field is only needed when the same account name exists in several providers.

   Tick **Remember sign-in for 30 days** before you sign in to save an encrypted session on this machine. Use it on a technician machine only, never on a customer machine. On sign-out, Creator asks whether to delete the saved session too.

2. **Step 1, pick a disk.** Each disk carries a verdict from the assessment. A system disk with free space on a volume stays selectable in sidecar mode: Creator copies files and adds a boot entry, and never formats. Disks that cannot be written are blocked on the spot.

3. **Step 2, configure the media.** Pick the data partition filesystem (exFAT, FAT32, NTFS, ext4), the architecture (x86_64 or aarch64), and the disk label. The partition table depends on the disk: for a system disk in sidecar mode, Creator detects MBR or GPT from the disk itself and locks the choice to that one value; for a USB stick or external disk that gets formatted as a whole, you pick MBR or GPT. Creator checks the assets as soon as you enter this step and downloads any missing asset that has an official source. **Next** lights up only when every required asset is ready.

4. **Step 3, confirm.** Tick both confirmation boxes to light up **Next**. Picking a different disk or changing any step 2 option clears both boxes. The boot menu timeout field shows only for an internal disk. A USB stick boots on its own and has no such field.

5. **Step 4, create the boot media.** The child token dropdown sits right above the create button. The default entry is **Create a new child token**. Pick an existing token to reuse it. A token already bound to another machine shows `(bound)` after its name. Click **Create boot media** to start. The job creates or reuses the child token, writes `sezoy-client.json` into the output directory, and only then writes the disk. **Cancel** lights up only while a job runs.

Every child token of your parent token appears in the list and stays selectable. When SaaS returns a recoverable copy of a token (sealed in its SecretVault at issue time, for tokens issued since CH-1249), Creator stores the secret in this machine's encrypted local store, so a token created on another machine can be reused here. Tokens issued before CH-1249 exist on SaaS as hashes only and cannot be recovered. Picking one stops the job at start with a clear error, so pick **Create a new child token** for those.

## Use the CLI

Sign in with an account to get a parent token, exchange it for a child token, and write `sezoy-client.json` into `--out-dir`:

```bat
auth-login --base-url https://tekdt.org --account <acc> --label <machine-name> ^
           --out-dir <output-dir> --resource-id <id> --password-stdin
```

The device approval flow (RFC 8628) replaces the password sign-in with `auth-device`, using the same arguments minus `--account` and `--password-*`. It requests a device code, waits for you to approve it in a browser, then writes the same config file.

Run the web UI directly, without `run.bat`:

```bat
serve --base-url https://tekdt.org --label <machine-name> --out-dir <output-dir> ^
      --resource-id <id> --assets-dir <asset-dir> [--bind 127.0.0.1:8765]
```

`serve` reloads an existing `sezoy-client.json` from `--out-dir` when the file belongs to the same SaaS. The UI binds loopback only. `--devices-json <snapshots.json>` swaps the real disk enumerator for a JSON file, for lab use.

Build the boot file tree into an output directory without writing a disk:

```bat
build-media --target x86_64-uefi-sb --assets-dir <asset-dir> ^
            --iso <ipxe.iso-file> --out-dir <output-dir> ^
            --base-url https://tekdt.org --client-config <sezoy-client.json>
```

A target takes the form `<arch>-<bios|uefi[-sb|-nosb]>`: `x86_64-bios`, `x86_64-uefi-sb`, `x86_64-uefi-nosb`, `i386-bios`, `i386-uefi-nosb`, `aarch64-uefi-sb`, `aarch64-uefi-nosb`. The web UI always builds universal media for the architecture you picked (UEFI with Secure Boot, with GRUB branching to BIOS or UEFI at runtime). An explicit CLI target fixes one firmware. `--auth-base-url` sets the base embedded in `autoexec.ipxe`, default `http://child.tekdt.org`. `--allow-unpinned` accepts GRUB2 files signed by a distro that the pin table has no hash for. `--fetch` downloads missing assets from official sources before building.

Writing to a system disk in sidecar mode takes no partition table argument, on the CLI either: `--table` is refused there, because Creator detects the table from the disk. `--table` applies only when you format a whole USB or external disk.

Download the pinned assets into the asset directory:

```bat
fetch-assets --assets-dir <asset-dir> [--target x86_64-uefi-sb]
```

Without `--target`, Creator downloads every pinned asset. Only hosts on the hard-coded allowlist may be downloaded from, every download passes a sha256 check, and files already present are skipped.

Generate MOK keys to sign an ISO that has no Secure Boot support:

```bat
mok-gen --out-dir <output-dir>    REM creates private.pem, mok.cer, mok.esl
mok-check <file.cer>              REM prints the fingerprint of a .cer file
```

Run `sezoy-creator help` to see every argument of every command.

## Build the release

Nine products exist: Windows `.exe` for amd64, i386, and arm64 (static CRT, so they run inside WinPE with no VC++ redistributable), Linux musl binaries for the same three architectures (fully static, no glibc), and `.deb` packages for amd64, i386, and arm64. All nine land in `dist/`. You usually need only one of them. The build scripts and the GitHub Actions worker both let you pick.

On your own machine, one command builds all nine:

```bat
build.bat
```

```sh
bash build.sh
```

To build one product locally:

```bat
build.bat --windows-only --win-arch amd64
```

```sh
bash build.sh --targets "x86_64"            REM Linux binary + its .deb
bash build.sh --no-deb --targets "x86_64"   REM Linux binary only
```

On the repository, use the **Build worker** workflow (`.github/workflows/build-worker.yml`). Open the **Actions** tab, choose **Build worker**, click **Run workflow**, and pick the product in the **product** dropdown:

| Choice | What gets built |
|---|---|
| `all` (default) | All 9 products |
| `windows-amd64` / `windows-i386` / `windows-arm64` | The one `.exe` |
| `linux-amd64` / `linux-i386` / `linux-arm64` | The one Linux binary |
| `deb-amd64` / `deb-i386` / `deb-arm64` | The one `.deb` package |

A single product ends up as a downloadable artifact (kept 30 days) and nothing else is built: picking a Windows product skips the Linux job, picking the arm64 `.exe` is the only case that installs LLVM and the MSVC ARM64 toolset. The scripts install missing toolchains by themselves. The `.deb` packages declare no `Depends`, so they install on any Debian-family release. [BUILD.md](BUILD.md) covers the options, why zig and musl, and how the `.deb` packages are assembled.

This workflow only builds files for you to download. It never creates a tag and never publishes a GitHub release. Official releases come from the repository owner: the owner builds all nine products on their own machine with `build.bat` or `build.sh`, checks the files, and publishes the release by hand on the repo's Releases page. If you need a file before the next official release, build it yourself with the workflow above.

## Limits to know

- The web UI listens on loopback only. Put something else in front of it before you expose it to anyone else. Creator does not open itself to the network.
- Writing a whole target disk wipes every byte on that disk. A system disk takes sidecar writes only and is never formatted, in any case.
- The saved 30-day session is encrypted per machine (DPAPI on Windows). Copying the config directory to another machine does not decrypt it.
- Sign-in is a condition of every media creation. The media carries the child token of the provider you signed in with. A missing token stops the job with an error instead of writing unusable media.
- Some assets, including the Secure Boot `ipxe-shim.efi` and `ipxe.efi`, must ship inside the asset directory. Creator reports them missing in plain words instead of skipping them silently.

## License

MIT, see [LICENSE](LICENSE).
