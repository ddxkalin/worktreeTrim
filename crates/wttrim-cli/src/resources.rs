use super::Action;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use wttrim_core::Inventory;
use wttrim_core::resources::{Docker, Removal, Snapshot};

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / 1048576.0)
}

fn confirm(phrase: &str) -> io::Result<bool> {
    if !io::stdin().is_terminal() {
        return Err(io::Error::other(
            "confirmation requires an interactive terminal",
        ));
    }
    print!("Type {phrase:?} to confirm (anything else cancels): ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']) == phrase)
}

pub fn run(action: &Action, repos: &[PathBuf], inventory: &Inventory) -> io::Result<()> {
    if repos.len() != 1 && !matches!(action, Action::Containers { .. }) {
        return Err(io::Error::other("select one repository for this operation"));
    }
    let docker = Docker::local()?;
    let containers = docker.running(inventory, !matches!(action, Action::Remove { .. }))?;
    match action {
        Action::Containers { stop } => {
            let mut owned = 0;
            for root in inventory.groups.keys() {
                let rows: Vec<_> = containers
                    .iter()
                    .filter(|c| c.root.as_ref() == Some(root))
                    .collect();
                if rows.is_empty() {
                    continue;
                }
                let measured: Vec<_> = rows.iter().filter_map(|c| c.memory).collect();
                println!(
                    "Worktree {root:?} — {} across {} measured / {} running",
                    mib(measured.iter().copied().sum()),
                    measured.len(),
                    rows.len()
                );
                for c in rows {
                    owned += 1;
                    println!(
                        "  {}  {:?}  service={:?}  Docker memory={}",
                        &c.id[..12],
                        c.name,
                        c.service.as_deref().unwrap_or("unknown"),
                        c.memory.map_or_else(|| "unavailable".into(), mib)
                    );
                }
            }
            println!(
                "{owned} attributed; {} other running containers. Docker usage is separate from host process RSS.",
                containers.len() - owned
            );
            if let Some(prefix) = stop {
                let matches: Vec<_> = containers
                    .iter()
                    .filter(|c| c.id.starts_with(prefix))
                    .collect();
                if prefix.len() < 12 || matches.len() != 1 || matches[0].root.is_none() {
                    return Err(io::Error::other(
                        "choose a unique attributed container ID of at least 12 characters",
                    ));
                }
                let c = matches[0];
                println!(
                    "Stop only {:?} ({}) from {:?}. Docker allows 10 seconds before forceful termination. Container and volumes remain.",
                    c.name, c.id, c.root
                );
                if confirm(&format!("stop {}", &c.id[..12]))? {
                    let fresh = wttrim_core::snapshot(repos)?;
                    docker.stop(c, &fresh)?;
                    println!("Docker completed the stop request.");
                } else {
                    println!("Cancelled.");
                }
            }
        }
        Action::Changes { save } => {
            let path = Snapshot::location(&repos[0])?;
            let now = Snapshot::capture(inventory, &containers);
            if let Some(old) = Snapshot::load(&path)? {
                println!("Compared to saved snapshot {} (Unix time):", old.timestamp);
                let lines = now.differences(&old);
                for line in &lines {
                    println!("{line}");
                }
                if lines.is_empty() {
                    println!("No changes observed.");
                }
            } else {
                println!("No saved baseline. Use changes --save to create one.");
            }
            if *save {
                now.save(&path)?;
                println!("Saved baseline in {path:?}.");
            }
        }
        Action::Remove { path, apply } => {
            let plan = Removal::preview(&repos[0], path, inventory, &containers)?;
            println!(
                "Remove checkout {path:?}: {} of logical file sizes (not guaranteed free disk). Includes ignored node_modules/ and target/ if present. Branch, containers, images and volumes are retained.",
                mib(plan.bytes)
            );
            for reason in &plan.blockers {
                println!("Blocked: {reason}");
            }
            if *apply {
                if !plan.blockers.is_empty() {
                    return Err(io::Error::other("resolve blockers before removal"));
                }
                if confirm(&format!("remove {}", path.display()))? {
                    plan.execute(&repos[0])?;
                    println!("Checkout removed.");
                } else {
                    println!("Cancelled.");
                }
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}
