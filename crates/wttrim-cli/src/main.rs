use clap::{Parser, Subcommand};
use std::path::PathBuf;
mod resources;
mod tui;

#[derive(Parser)]
#[command(version, about = "Inspect local processes by Git worktree")]
struct Cli {
    #[command(subcommand)]
    command: Option<Action>,
    #[arg(long = "repo", default_value = ".", global = true)]
    repos: Vec<PathBuf>,
}

#[derive(Subcommand)]
enum Action {
    /// List worktrees and processes with matching current directories.
    List,
    /// Find observed worktree processes listening on a TCP port.
    Port { port: u16 },
    /// Inspect Compose-attributed containers and their reported memory.
    Containers {
        /// Preview stopping this exact container ID or unique prefix.
        #[arg(long)]
        stop: Option<String>,
    },
    /// Compare process and container memory against this repo's saved snapshot.
    Changes {
        /// Replace the baseline after displaying the comparison.
        #[arg(long)]
        save: bool,
    },
    /// Estimate checkout disk usage and review removal of a linked checkout.
    Remove {
        path: PathBuf,
        /// Ask for interactive confirmation after all checks pass.
        #[arg(long)]
        apply: bool,
    },
}

fn main() -> std::io::Result<()> {
    let cli = Cli::parse();
    if cli.command.is_none() {
        return tui::run(cli.repos);
    }
    let inventory = wttrim_core::snapshot(&cli.repos)?;
    if let Some(
        action @ (Action::Containers { .. } | Action::Changes { .. } | Action::Remove { .. }),
    ) = &cli.command
    {
        return resources::run(action, &cli.repos, &inventory);
    }
    if let Some(Action::Port { port }) = cli.command {
        let sockets = wttrim_core::listening_ports()?;
        let mut found = false;
        for (root, rows) in &inventory.groups {
            for row in rows {
                if sockets
                    .get(&(row.pid, row.start))
                    .is_some_and(|ports| ports.contains(&port))
                {
                    println!(
                        "TCP {port}  pid={} {:?}  worktree={root:?}  branch={:?}",
                        row.pid, row.name, inventory.branches[root]
                    );
                    found = true;
                }
            }
        }
        if !found {
            println!("No visible listener matched a monitored worktree on TCP {port}.");
        }
        return Ok(());
    }
    for (root, rows) in inventory.groups {
        println!("{root:?} — {} observed", rows.len());
        for row in rows {
            println!(
                "  {:>7}  {:>6} MiB  {:?}  cwd={:?}",
                row.pid,
                row.memory_bytes / (1024 * 1024),
                row.name,
                row.cwd
            );
        }
    }
    println!(
        "Unknown ownership (working directory unavailable): {}",
        inventory.unavailable_cwd
    );
    Ok(())
}
