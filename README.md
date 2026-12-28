# rine

**A Windows PE executable loader for Linux, written from scratch in Rust.**

Project website: https://scriptandcompile.github.io/rine/

rine translates Windows NT syscalls to Linux syscalls in userspace and provides Rust reimplementations of core Windows DLLs, allowing you to run Windows `.exe` files directly on Linux — no virtual machine, no CPU emulator, no Wine.

> **Status:** v0.1.4 — early development. Console applications with basic I/O, threading, and synchronization work. GUI support is landing — windows, messages, window classes, and the `BUTTON`/`EDIT`/`STATIC` controls work, and the GDI drawing surface is landing (issue #117). Networking support is planned; the `ws2_32` crate is a placeholder. Current Goal: Load and run the Windows 95 version of notepad.exe.

## How It Works

rine loads x86_64 PE binaries directly into memory, resolves their imports against reimplemented DLLs, and translates Windows API calls to Linux equivalents at runtime:

```
./app.exe
    │
    ▼
┌──────────────────────┐
│  PE Parser (goblin)  │  Parse COFF headers, validate PE64
└──────────┬───────────┘
           ▼
┌──────────────────────┐
│  Memory Loader       │  mmap sections, apply relocations, TLS
└──────────┬───────────┘
           ▼
┌──────────────────────┐
│  Import Resolver     │  Match imports → DLL plugin registry
└──────────┬───────────┘
           ▼
┌──────────────────────────────────────────┐
│  Reimplemented DLLs                      │
│  ntdll · kernel32 · msvcrt · advapi32    │
│  gdi32 · user32 · comdlg32 · shell32     │
│  ws2_32                                  │
└──────────┬───────────────────────────────┘
           ▼
┌──────────────────────┐
│  Linux syscalls      │  via nix / libc
└──────────────────────┘
```

## Features

- **PE Loading** — Parses and loads x64/x86 PE executables using `goblin`, maps sections via `mmap`, applies base relocations, handles TLS
- **DLL Plugin System** — 9 core Windows DLLs reimplemented in Rust as separate crates, each implementing the `DllPlugin` trait
- **Tagged Export Maturity** — every DLL export carries an `implemented`/`partial`/`stubbed` attribute, generated into the registry and validated by the CI build (`crates/rine-dll-attrs`, `crates/rine-dll-build`)
- **Conformance Lane** — vendored Wine test ports run as guests under both Wine and rine, captures diffed, known divergences baselined (`conformance/`)
- **Per-Run State Bundles** — handles, TLS slots, window/GDI registries, clocks and CRT tables live per run, not process-wide
- **Per-App Configuration** — TOML configs with Windows version spoofing, drive mapping, DLL overrides, and environment injection
- **Desktop Integration** — `binfmt_misc` registration, `.desktop` MIME types, and file manager context menus
- **Desktop Thumbnailer** — Supports Exe/COM/MSI Freedesktop-compliant thumbnail extraction. KDE coming soon!
- **Developer Dashboard** — Real-time Tauri 2 GUI (`--dev`) showing imports, handles, threads, and events
- **Config Editor** — Tauri 2 GUI for editing per-app settings

## Supported DLLs

| DLL | Status | Coverage |
|-----|--------|----------|
| `kernel32.dll` | Active | Process, thread, file, console, memory, synchronization APIs |
| `ntdll.dll` | Active | NtCreateFile, NtReadFile, NtWriteFile, NtClose, NtTerminateProcess |
| `msvcrt.dll` | Active | printf, puts, malloc, free, exit, string ops, CRT init |
| `advapi32.dll` | Partial | Registry emulation (saved per-app data, config UI), security functions stubbed |
| `comdlg32.dll` | Partial | GetOpenFileNameA/W, GetSaveFileNameA/W, CommDlgExtendedError |
| `gdi32.dll` | Partial | Device contexts, GDI objects (pens, brushes, fonts, bitmaps), TextOut, BitBlt — the drawing surface is landing (issue #117) |
| `user32.dll` | Partial | Window management, message dispatching, class registration, `BUTTON`/`EDIT`/`STATIC` controls, clipboard and cursors |
| `shell32.dll` | Partial | DragQueryFileA/W, DragAcceptFiles, ShellExecuteA/W |
| `ws2_32.dll` | Stub | Winsock networking — placeholder crate, sockets planned |

## Quick Start

### Requirements

- **Rust** 1.85+ (edition 2024)
- **Linux x86_64** (WSL2 supported)
- **MinGW** cross-compiler (optional, for building test fixtures)

### Build

```bash
# Because cargo assumes only a single target platform per workspace per build process
# we are required to specify the two target platforms explicitly for the different executables.

# build the 64bit components of rine without dev features
cargo build --release --target x86_64-unknown-linux-gnu -p rine --no-default-features -p rine-config

# build the 32bit components of rine without dev features. Required if you want to run 32bit Windows programs.
cargo build --release -p rine32 --target i686-unknown-linux-gnu --no-default-features
```

This produces the runtime binaries:

| Binary | Description |
|--------|-------------|
| `target/x86_64-unknown-linux-gnu/release/rine` | Main loader |
| `target/x86_64-unknown-linux-gnu/release/rine-config` | Config editor GUI (Tauri 2) |
| `target/i686-unknown-linux-gnu/release/rine32` | x86 helper runtime (32-bit guests) |
| `target/release/rine-dev` | Developer dashboard (Tauri 2), built when default features are enabled |


### Run a Windows executable

```bash
# Run both 32bit and 64bit programs in the same way. If both rine and rine32 are built, rine should handle both automatically.
rine ./hello.exe
rine ./myapp.exe arg1 arg2 --flag
```

### Developer dashboard

Launch the real-time developer dashboard alongside execution:

```bash
rine --dev ./myapp.exe
```

This opens a Tauri 2 GUI:

[Dev App Tour](https://scriptandcompile.github.io/rine/dev-app-tour.html)

### Per-app configuration

```bash
# Show or create the per-app config file
rine --config

# Or use the GUI editor directly
rine-config ./myapp.exe
```

Configuration is stored at `~/.rine/apps/<app-hash>/config.toml`:

```toml
[windows]
version = "win10"  # winxp, win7, win10, win11

[filesystem]
case_insensitive = true

[filesystem.drives]
c = "/mnt/windows/drive_c"
d = "/mnt/media"

[dll]
builtin = ["kernel32.dll", "ntdll.dll", "msvcrt.dll"]
force_stub = []

[environment]
RINE_LOG = "debug"
```

To run an app with settings from one file, pass the file and rine uses it
instead of the config file stored for that app:

```bash
rine --config ./myapp-settings.toml ./myapp.exe
```

By default rine keeps its files — app settings, saved registry data, run
records — in `~/.rine`. To keep them somewhere else for one run, name a
directory. Nothing is written to `~/.rine` during that run:

```bash
RINE_STATE_DIR=/tmp/rine-scratch rine ./myapp.exe
```

### Desktop integration

```bash
# Register with binfmt_misc (run .exe files directly, requires root)
sudo rine --install-binfmt

# After registration:
chmod +x app.exe
./app.exe  # runs through rine automatically

# File manager integration
rine --install-desktop         # .desktop MIME type handler
rine --install-context-menu    # right-click context menu

# Check status
rine --binfmt-status
rine --desktop-status
rine --context-menu-status
```

## Architecture

```
┌─────────────────────────────────────────────┐
│                   rine CLI                  │
├──────────┬──────────┬───────────┬───────────┤
│ PE Parser│  Config  │  Loader   │  Commands │
│ (goblin) │ Manager  │ (mmap,    │ (run,     │
│          │          │  relocs,  │  binfmt,  │
│          │          │  TLS)     │  desktop) │
├──────────┴──────────┴───────────┴───────────┤
│          Import Resolution Engine           │
├─────────────────────────────────────────────┤
│              DLL Plugin Registry            │
├───────┬────────┬───────┬────────┬───────────┤
│ntdll  │kernel32│msvcrt │advapi32│user32 ... │
├───────┴────────┴───────┴────────┴───────────┤
│    Common Platform OS Translation Layer     │
│  (filesystem, threading, registry, sync,    │
│   memory, environment, process, heap)       │
├─────────────────────────────────────────────┤
│               Linux (syscalls)              │
└─────────────────────────────────────────────┘
```

## Project Structure

```
crates/
├── rine/                      # Main CLI binary
│   └── src/
│       ├── commands/          # run, config, binfmt, desktop, context_menu
│       ├── cli.rs             # argument parsing
│       ├── pe/                # PE file parsing
│       ├── session.rs         # per-run session and state bundle
│       ├── subsys/            # OS subsystem emulation
│       ├── config/            # Per-app configuration
│       ├── compat/            # Compatibility database
│       └── integration/       # Desktop integration
├── rine32/                    # x86 helper runtime (32-bit guests)
├── rine-runtime-core/         # Shared loader and PE handling for both binaries
├── rine-build-stamp/          # Build identity behind `--version`
├── rine-types/                # Shared types (handles, strings, errors, threading, registry)
├── rine-dlls/                 # DllPlugin trait, import registry, fallback stub
├── rine-dll-attrs/            # implemented/partial/stubbed export attributes
├── rine-dll-build/            # Codegen: export attributes → registry tables
├── rine-channel/              # IPC protocol (Unix domain socket) for dev dashboard
├── rine-dev/                  # Developer dashboard (Tauri 2)
├── rine-dev-bridge/           # Host-side consumer of dev events and state queries
├── rine-config/               # Config editor GUI (Tauri 2)
├── rine-frontend-common/      # Shared frontend assets
├── rine-thumbnailer-core/     # Exe/COM/MSI thumbnail parsing
├── rine-thumbnailer-cli/      # Thumbnailer CLI front
├── platform/win-common/       # Bitness-neutral DLL implementations
|   ├── rine-common-kernel32/  rine-common-ntdll/   rine-common-msvcrt/
|   ├── rine-common-advapi32/  rine-common-gdi32/   rine-common-user32/
|   └── rine-common-comdlg32/  rine-common-shell32/ rine-common-ws2_32/
├── platform/win32-dll/        # 32bit DLL ABI adapters
|   └── rine32-<dll>/          # one per DLL above
└── platform/win64-dll/        # 64bit DLL ABI adapters
    └── rine64-<dll>/          # one per DLL above
```

## Testing

```bash
# Install MinGW cross-compilers (Debian/Ubuntu)
sudo apt install gcc-mingw-w64-x86-64 gcc-mingw-w64-i686

# Build rine with dev dashboard so it is ready to run
./scripts/build-rine.sh

# Build rine and run all unit tests
./scripts/build-rine-unit-tests.sh

# Build everything needed for integration tests
./scripts/build-integration-prereqs.sh

# Run the test suite
cargo test
```

Test fixtures are C programs under `tests/fixtures/src/` (organized by domain, e.g. `core/`, `system/`, `ui/`) compiled to PE executables in `tests/fixtures/bin/x64/` and `tests/fixtures/bin/x86/`.
By default, integration tests use `x64` fixtures; set `RINE_FIXTURE_ARCH=x86` to target x86 fixture binaries.

The differential conformance lane builds every case under `conformance/cases/`
as a guest, runs it under both Wine and rine, and diffs the captures:

```bash
./conformance/build.sh
RINE_CONFORMANCE_REPORT=$PWD/target/conformance/report.json \
    cargo test -p rine --test conformance -- --nocapture
```

Known-diverging answers are baselined in `conformance/baseline/divergences.txt`;
the human-readable summary lives in `conformance/RESULTS.md`. A full CI-style
build, including the export-attribute metadata validator, is `./scripts/full_build.sh`.

## Debian Packaging

Build a Debian package that includes all runtime-facing components:

- `rine` (main runtime)
- `rine32` (x86 helper runtime)
- `rine-dev` (developer dashboard)
- `rine-config` (configuration editor)

```bash
./scripts/build-rine-deb.sh
```

Output artifact:

- `target/debian/rine_<version>_<arch>.deb`

Install locally:

```bash
sudo dpkg -i target/debian/rine_<version>_<arch>.deb
```

Package install behavior:

- Registers `binfmt_misc` automatically (best-effort, non-fatal if unavailable).
- Installs system-wide desktop + MIME association for `.exe` files on Freedesktop environments (including GNOME).
- Installs per-user file-manager right-click context menu actions automatically for local desktop users (UID >= 1000).

## Roadmap

- [x] PE parsing and memory loading
- [x] Import resolution and DLL plugin system
- [x] Basic kernel32, ntdll, msvcrt (console I/O, threading, sync)
- [x] Per-app configuration system
- [x] Desktop integration (binfmt_misc, .desktop, context menus, thumbnailer)
- [x] Developer dashboard (rine-dev)
- [x] File I/O subsystem with path translation and drive mapping
- [x] Full threading and TLS support
- [x] Registry emulation (with configuration UI support)
- [x] Differential conformance lane against Wine (vendored test ports, baselined divergences)
- [x] Per-run session state bundles (handles, TLS slots, window/GDI registries)
- [ ] GUI subsystem (user32/gdi32 → X11/Wayland) — windows, messages, classes, and the `BUTTON`/`EDIT`/`STATIC` controls answer today; the GDI drawing surface lands next (issue #117)
- [ ] Networking (ws2_32 → POSIX sockets) — crate is an empty placeholder today
- [ ] COM/OLE, DirectX, audio

## License

[MIT](https://opensource.org/licenses/MIT)
