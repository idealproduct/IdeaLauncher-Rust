# IdeaLauncher

A modern, lightweight Minecraft Launcher built with **Rust**, **Tauri 2**, and **React**.

IdeaLauncher aims to provide a simple and extensible Minecraft launching experience while keeping the launcher architecture easy to maintain and customize.

> **Status:** In Development

## Features

* Minecraft instance management
* Separate Minecraft instances
* Minecraft version management
* Mod and resource pack support
* Bundled Java runtime support
* Microsoft account authentication
* Minecraft launcher configuration
* Modern desktop UI
* Native Rust backend with a Tauri desktop shell
* GPU selection before launching Minecraft

More features are planned as development continues.

## Tech Stack

### Application

* [Rust](https://www.rust-lang.org/) (launcher backend, `crates/idea-core`)
* [Tauri 2](https://tauri.app/) (desktop shell, `src-tauri`)
* [React](https://react.dev/) + TypeScript (UI)
* [Vite](https://vite.dev/)

### Minecraft

* Native Rust installers for Vanilla, Forge, NeoForge and Fabric
* Minecraft Launcher metadata and asset services
* Java Runtime Environment

### UI

* Ant Design
* Tailwind CSS

### Package Manager

* pnpm

## Requirements

* Rust (stable, via [rustup](https://rustup.rs/))
* Node.js and pnpm
* On Windows: Microsoft Edge WebView2 (preinstalled on Windows 10/11) and the MSVC build tools

## Installation

```bash
git clone https://github.com/idealproduct/IdeaLauncher-Rust.git
cd IdeaLauncher-Rust
pnpm install
```

## Development

```bash
pnpm app:dev
```

This starts the Vite dev server on port 1420 and opens the Tauri window.

Run the backend tests:

```bash
cargo test --workspace
```

## Build

```bash
pnpm app:build
```

The installer is written to `target/release/bundle/nsis/`.

## Project Structure

```text
IdeaLauncher/
├── crates/idea-core/   # Launcher backend: accounts, installers, launching, CurseForge, downloads
├── src-tauri/          # Tauri shell: commands, events, restricted-download window
├── src/renderer/       # React UI (talks to Rust through src/renderer/src/api.ts)
├── src/shared/         # Types shared by the UI
├── package.json
├── vite.config.ts
└── Cargo.toml          # Cargo workspace
```

The UI calls the backend through `window.api`, which `src/renderer/src/api.ts` implements with Tauri commands and events.

## Data and migration from the Electron version

The launcher keeps its data in the same folder as the Electron version (`%APPDATA%\idealauncher` on Windows), so instances, settings and download settings carry over. Microsoft accounts must sign in once again, because the old login cache was stored by Electron and cannot be read by the Rust version. Tokens are now protected with Windows DPAPI.

## Minecraft Instances

IdeaLauncher stores each Minecraft instance separately.

A typical instance looks like:

```text
instances/
└── MyInstance/
    ├── instance.json
    ├── mods/
    ├── saves/
    └── resourcepacks/
```

Minecraft versions and shared game resources are managed separately from individual instances.

This allows multiple instances to share downloaded Minecraft libraries and versions while keeping instance-specific files isolated.

## Java Runtime

IdeaLauncher is designed to manage its own Java runtime rather than relying on the Java installation configured by the operating system.

This allows the launcher to provide a more consistent Minecraft environment across different systems.

## GPU Selection

IdeaLauncher is designed to allow users to select the GPU used by Minecraft before launching an instance.

This is particularly useful on systems with multiple GPUs, such as laptops with both integrated and discrete graphics.

The launcher can identify available GPU adapters and apply the selected adapter configuration when starting Minecraft.

## Discord Rich Presence

While IdeaLauncher is open, Discord shows that you are using it; while a game runs, it shows the instance (modpack) being played, its loader and Minecraft version, and a "下載 IdeaLauncher" button linking to the releases page. If Discord is not running, nothing happens and the launcher retries quietly every 15 seconds.

Setup:

1. Create an application at the [Discord Developer Portal](https://discord.com/developers/applications); its name is what Discord shows after "Playing".
2. Under Rich Presence → Art Assets, upload the launcher logo with the key `logo`.
3. The Application ID lives in `DEFAULT_APP_ID` in `src-tauri/src/presence.rs`, or set `IDEALAUNCHER_DISCORD_APP_ID` at build time or run time. With no ID, presence is off.

Discord does not show activity buttons to yourself; check them from another account.

## Authentication

Microsoft accounts sign in through the browser (OAuth with PKCE on `localhost:25555`), then through Xbox Live and the Minecraft services.

## Roadmap

### Launcher

* [x] Basic desktop application
* [x] Minecraft instance structure
* [x] Basic instance management
* [x] Minecraft launching
* [x] Minecraft version installer
* [x] Instance editing
* [ ] Instance import/export
* [ ] Instance cloning

### Account

* [x] Microsoft login
* [x] Multiple account support
* [x] Account switching

### Java

* [x] Automatic Java installation
* [x] Java version management
* [x] Automatic Java version selection

### GPU

* [x] Detect available GPUs
* [x] GPU selection UI
* [x] Per-instance GPU configuration
* [x] Verify selected adapter at launch

### UI

* [ ] Home page
* [x] Instance management
* [ ] Settings
* [x] Download progress
* [ ] Launch status
* [ ] Error reporting
* [ ] Dark/light theme

### Distribution

* [x] Windows packaging
* [ ] Linux packaging
* [ ] macOS packaging
* [ ] Automatic updates

## Contributing

Contributions, bug reports, and suggestions are welcome.

Before submitting a pull request, please make sure that:

* The project builds successfully.
* Existing functionality is not unnecessarily broken.
* New functionality is documented when appropriate.

## Disclaimer

IdeaLauncher is an independent Minecraft launcher project.

Minecraft is a trademark of Mojang Studios. IdeaLauncher is not affiliated with or endorsed by Mojang Studios or Microsoft.

## License

IdeaLauncher is licensed under the [MIT License](LICENSE).
