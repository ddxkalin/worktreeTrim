<p align="center">
  <img src="assets/icon/worktreetrim-256.png" width="112" height="112" alt="">
</p>

<h1 align="center">worktreeTrim</h1>

<p align="center"><strong>See what each Git worktree is running. Reclaim resources when you are done.</strong></p>

<p align="center"><a href="https://worktreetrim.vercel.app/">Website</a> · <a href="#install-wttrim">Install wttrim</a> · <a href="#get-the-desktop-app">Get the desktop app</a></p>

Which checkout is using port 3000? Which one started that Redis container? worktreeTrim puts processes, ports, and Docker memory next to the checkout they belong to.

Use the desktop app for an overview across projects, or use `wttrim` in the terminal.

## Install `wttrim`

### Get the refreshed terminal UI

Install [stable Rust and Cargo](https://rustup.rs/) and [Git](https://git-scm.com/). From any directory, run:

```sh
cargo install --locked --git https://github.com/ddxkalin/worktreeTrim.git --branch main wttrim
```

From a checkout of this project, you can also install the local source with `cargo install --locked --path crates/wttrim-cli`.

Cargo normally installs `wttrim` in `$HOME/.cargo/bin` (`%USERPROFILE%\.cargo\bin` on Windows). If the shell cannot find `wttrim`, add that directory to your `PATH`. To refresh an existing Cargo installation, run the install command again with `--force`.

```sh
wttrim --version
wttrim                           # Inside a Git checkout
wttrim --repo /path/to/checkout  # From anywhere
```

Git must be on `PATH` at runtime. The container view also needs the Docker CLI and a local Docker engine.

### Use a packaged binary

The [v0.1.0 release](https://github.com/ddxkalin/worktreeTrim/releases/tag/v0.1.0) predates the terminal refresh. Use the Git install above for the current terminal UI.

| Platform | Terminal archive | Desktop archive |
| --- | --- | --- |
| macOS (Apple silicon) | [tar.gz](https://github.com/ddxkalin/worktreeTrim/releases/download/v0.1.0/wttrim-0.1.0-aarch64-apple-darwin.tar.gz) | [App ZIP](https://github.com/ddxkalin/worktreeTrim/releases/download/v0.1.0/worktreeTrim-0.1.0-macos-arm64.zip) |
| Linux (ARM64, glibc) | [tar.gz](https://github.com/ddxkalin/worktreeTrim/releases/download/v0.1.0/wttrim-0.1.0-aarch64-unknown-linux-gnu.tar.gz) | [tar.gz](https://github.com/ddxkalin/worktreeTrim/releases/download/v0.1.0/wttrim-desktop-0.1.0-aarch64-unknown-linux-gnu.tar.gz) |

Compare your download with [SHA256SUMS.txt](https://github.com/ddxkalin/worktreeTrim/releases/download/v0.1.0/SHA256SUMS.txt).
To install the terminal binary, extract the archive. Then run these commands from the extracted directory:

```sh
install -d "$HOME/.local/bin"
install -m 755 wttrim "$HOME/.local/bin/wttrim"
export PATH="$HOME/.local/bin:$PATH"
wttrim --version
```

The `export` applies to the current shell. Add it to your shell startup file to keep `wttrim` on `PATH` in new terminals.

<p align="center">
  <img src="docs/images/monitor.png" width="900" alt="worktreeTrim Monitor view: CPU history and memory by worktree, the Compose containers of the selected checkout, and its processes grouped into stacks">
</p>

## What you can do

| | |
| --- | --- |
| **Monitor** | See CPU and resident memory by worktree. Inspect process working directories and find visible TCP listeners. |
| **Inspect containers** | See Docker-reported memory for Compose services by checkout, separately from host process memory. |
| **Compare snapshots** | Save a baseline and see which processes, containers, and checkouts changed since your last look. |
| **Trim** | Review a stop before sending it. Preview the size of a linked checkout and see what blocks removal. |

## Screenshots

The screenshots show a demo workspace with sample repositories.

| Trim | Review before stopping |
| --- | --- |
| <img src="docs/images/trim.png" alt="Trim mode with one worker process marked, the marked total, and the inspector explaining what a stop returns"> | <img src="docs/images/review-stop.png" alt="Review dialog listing the marked process, its command and checkout, rechecked as ready"> |
| Mark processes or whole stacks. The tray shows what a stop gives back. | Each target is checked again when you confirm. Nothing stops before that. |

<p align="center">
  <img src="docs/images/settings.png" width="760" alt="Settings: a watched folder chosen with the folder picker, search depth, the repositories found inside it, and the Docker option">
  <br><sub>Settings: choose folders with the system folder picker. worktreeTrim finds the repositories inside them.</sub>
</p>

## Get the desktop app

- **macOS:** Extract the App ZIP. Move `worktreeTrim.app` to Applications. Then open it. Gatekeeper can block the first launch because the app is not notarized.
- **Linux ARM64:** Extract the desktop archive and run `./wttrim-desktop` from a graphical session. The package passed an X11 startup check on Debian ARM64.
- **Windows:** There is no packaged desktop download yet. The Windows CI workflow builds the app and runs Docker resource checks.

### Build from source

Install [stable Rust](https://rustup.rs/) and [Git](https://git-scm.com/). The container view requires the Docker CLI and a local Docker engine.

```sh
git clone https://github.com/ddxkalin/worktreeTrim.git
cd worktreeTrim
cargo run --locked -p wttrim-desktop
```

1. Click **Settings** in the top bar. On macOS, you can also press **⌘,**.
2. Click **Browse folders…**. Select a Git checkout or a parent folder that contains several projects.
3. Review **Repositories found**. Use **Exclude** for entries you do not want to watch.
4. Click **Save and watch**. Select a worktree in the sidebar to inspect it.

In the desktop app, use **↑/↓** to select a process and **⇧↑/⇧↓** to select a worktree. Press **/** to filter, or type `:3000` and press Enter to find the owner of a port. Press **T** to switch to Trim, **Space** to mark, and **S** to review the stop.

To watch one repository for the current session, pass its path:

```sh
cargo run --locked -p wttrim-desktop -- /path/to/repo
```

To build a Finder-launchable app on macOS, run:

```sh
cargo build --locked --release -p wttrim-desktop
python3 tools/package_desktop.py target/release/wttrim-desktop
open target/dist/worktreeTrim.app
```

The local bundle is not notarized.

## Use the terminal

The terminal UI starts in read-only **Monitor**. At 112 columns or more, it shows the worktree list, workload table, and inspector together. In a narrower terminal, press **`1`**, **`2`**, or **`3`** to switch panes.

| Keys | Action |
| --- | --- |
| **↑/↓**, **Tab**, **Enter** | Move, change pane focus, or open the selection |
| **`/`**, **`a`** | Filter worktrees, or show and hide quiet worktrees |
| **`/:3000`** then **Enter** | Find a visible listener on TCP port 3000 |
| **`w`**, **`d`**, **`c`** | Show processes, sample Docker memory, or compare with a saved baseline |
| **`p`** | Read visible TCP ports |
| **`t`**, **Space**, **`s`** | Switch to Trim, mark a process, and review the marked targets |

Docker memory is sampled on demand. Use `wttrim changes --save` to create the baseline the terminal UI compares against.

| Command | What it shows |
| --- | --- |
| `wttrim list` | Worktrees and their observed processes |
| `wttrim port 3000` | Observed worktree processes that listen on TCP port 3000 |
| `wttrim containers` | Matched Compose services and Docker-reported memory |
| `wttrim containers --stop CONTAINER_ID` | Reviews a stop for one container and asks for typed approval |
| `wttrim changes --save` | Changes since the previous baseline, then saves the current snapshot |
| `wttrim changes` | Changes since the saved baseline, without replacing it |
| `wttrim remove /path/to/linked-checkout` | Logical checkout size and removal blockers |
| `wttrim remove /path/to/linked-checkout --apply` | Reviews the removal and asks for typed approval |

Run these commands from a checkout or pass `--repo /path/to/repo`. For inventory, you can repeat `--repo` to watch several repositories.

## How attribution and cleanup work

- **Ownership:** A process belongs to a checkout when its observed working directory is inside that checkout. Docker attribution uses the Compose working-directory label. Unmatched processes and containers can still be active.
- **Memory:** Host resident memory can include shared pages. Docker reports its own memory figures. Neither number guarantees how much RAM a stop will free.
- **Stop:** The app checks the selected targets again after approval. It skips historical matches and protected processes. macOS and Linux request shutdown with `SIGTERM`. Windows uses `TerminateProcess`.
- **Removal:** The disk estimate sums logical file sizes. Removal uses `git worktree remove` without force and keeps the branch. An active workload, local changes, or missing upstream evidence can block removal.
- **Local data:** Settings belong to the current user. A snapshot is saved only on request, under the repository’s common Git directory. Snapshots store workload identities, names, and memory readings.

## Development

`wttrim-core` collects and attributes workloads. The Ratatui terminal app and the GPUI desktop app share that core. The terminal build has no GPUI dependency.

```sh
cargo test --workspace --locked
cargo build --locked
python3 tests/platform_inventory.py target/debug/wttrim
```

The [Windows validation workflow](.github/workflows/windows-validation.yml) covers the terminal app. The [desktop workflow](.github/workflows/desktop-windows.yml) builds the Windows app and runs Docker resource checks.

The app icon masters are in [`assets/icon/`](assets/icon/). To regenerate the platform files, run `python3 tools/render_icon.py`.

### Website

The production site is [worktreetrim.vercel.app](https://worktreetrim.vercel.app/).

The static website lives in [`site/`](site/). From the repository root, build and preview it with Node.js and Python:

```sh
node site/build.mjs
python3 -m http.server 8000 --bind 127.0.0.1 --directory site/dist
```

Open `http://127.0.0.1:8000`. For Vercel, import this repository and keep the project root at the repository root. [`vercel.json`](vercel.json) builds the site without installing dependencies. Release archives stay on GitHub Releases. Update the download links and version notes in [`site/index.html`](site/index.html) when a new release is ready.
