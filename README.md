# worktreeTrim

Inspect local processes by Git worktree in a live terminal monitor. Start with `cargo run -- --repo /path/to/checkout` or run `wttrim` from a checkout after installation. Process statistics refresh every two seconds; reopen the monitor to discover newly registered worktrees.

Use ↑/↓ or `j`/`k` to navigate. Enter expands a worktree or fetches the selected process's command. The evidence panel shows its working directory. Press `a` to include worktrees with no observed processes, and `q` to quit. CPU appears after two observations. `wttrim list` still prints a single snapshot.

Each process row names its checkout. The selected row's panel shows the full worktree path and its Git branch (or detached commit), read when the monitor opened. If a checkout directory disappears, a surviving process retains its **last observed** association for this session. This is historical evidence, not a current directory match.

Press `p` on a process to look up visible listening TCP ports. To find the checkout for a known port, run `wttrim port 3000 --repo /path/to/checkout`. Both lookups run on demand; an empty result does not rule out a listener outside your monitored checkouts or visibility.

Press `s` on a process to preview a stop. To review several together, mark individual rows with Space, then press `s`. When marks exist, only the marked rows enter the preview. Review each PID, CWD and worktree; `y` confirms, `Esc` or `n` cancels. Neither descendants nor entire checkouts are selected automatically.

macOS and Linux request shutdown with SIGTERM. Windows uses forceful `TerminateProcess` (tested under a standard user on Windows Server 2025 x64). Linux uses a pidfd and Windows a process handle bound at preview; macOS checks identity and CWD immediately before signaling the numeric PID, so the check and signal are not atomic. The monitor skips historical matches, its own ancestry, and recognized shells, editors and shared services. A CWD match alone cannot prove that other projects do not use a process. Results distinguish a failed request from one sent successfully, with a status check after 350 ms.

With stable Rust and Git on your PATH, run from this repository:

```sh
cargo run -- list
cargo run -- list --repo /path/to/another/checkout
cargo test --workspace
```

Repeat `--repo` for unrelated projects. Worktree headings include idle checkouts. Processes are shown only when their reported current directory is inside a listed checkout. A missing process is not proof that the checkout has no running jobs.

### Containers, changes and checkout disk

**Desktop:** build and launch the native monitor with `cargo run --locked -p wttrim-desktop -- /path/to/repo`.
On macOS, `cargo build --locked --release -p wttrim-desktop` followed by
`python3 tools/package_desktop.py target/release/wttrim-desktop` produces `target/dist/worktreeTrim.app`.
Use **Open repo** to switch projects, the arrow keys to select a checkout, and **Refresh** to sample again.
The checkout and branch stay visible above the scrollable workload list. **Since last look** uses the same
saved baseline as the CLI. **Enter Trim** exposes single-target review and cancellation; removing a
checkout also requires typing `remove`. Desktop builds are separate from the default terminal build. The app icon lives in `assets/icon/`; regenerate the platform files with `python3 tools/render_icon.py` after editing the SVGs. Settings (⌘,) choose which repositories or parent folders to watch.

```sh
wttrim containers --repo /path/to/repo             # Compose services and Docker memory by checkout
wttrim containers --stop <12-character-id>        # preview; type the requested phrase to stop one
wttrim changes --save                             # save or replace this repository's baseline
wttrim changes                                    # compare without overwriting it
wttrim remove /path/to/linked-checkout            # estimate logical disk size and show blockers
wttrim remove /path/to/linked-checkout --apply    # prompt, recheck, then use git worktree remove
```

Press **`d`** in the TUI to sample Docker memory for the selected checkout. These resource commands use the Docker CLI with a local engine socket or named pipe. The regular monitor does not need Docker. Unlabeled containers are not attributed by name. Container memory is the Docker stats reading, not a guarantee of RAM freed on the host. A stop keeps the container, images and volumes.

`changes` stores an explicit baseline under the repository's common Git directory (not in tracked files), containing process/container identities, names and memory readings. It does not record commands or environment variables.

Run removal from outside the target. Disk estimates count regular file sizes, not allocated or uniquely reclaimable blocks. The preview includes ignored `node_modules/` and `target/` directories; other ignored data, uncommitted/untracked files, observed processes, running associated containers or overlapping bind mounts block removal. The upstream check uses the local remote-tracking ref, not a network fetch. The branch is preserved. Docker inspection failure aborts the resource operation rather than treating missing evidence as an empty inventory.

The unknown-ownership count covers visible processes whose working directory is missing or unusable. It is machine-wide within the current process namespace, not a count for any one checkout.

To repeat the platform inventory, run `cargo build --locked` and then `python3 tests/platform_inventory.py target/debug/wttrim` as a normal user. On Windows, use `py -3 tests/platform_inventory.py target/debug/wttrim.exe` from a non-elevated terminal. The fixture creates temporary checkouts and verifies two identical listeners are grouped correctly while an unrelated listener is excluded.

To validate a packaged Windows x64 build, place its `.sha256` file beside the ZIP. From a non-elevated Windows terminal with Git and Python installed, run:

```powershell
py -3 -m pip install psutil pywinpty
py -3 tools/validate_windows.py path\to\wttrim-0.1.0-x86_64-pc-windows-gnu.zip
```

This checks the archive, runs the inventory and interactive stop fixtures against its executable, then prints the startup, CPU and memory measurements.
