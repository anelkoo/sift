use clap::{Parser, Subcommand};
use sift_core::Index;
use std::path::PathBuf;
use std::time::Instant;

mod tui;

/// Find files, see what fills your disk, uninstall cleanly.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Folders or drives to index (default: all drives, or `/`).
    #[arg(long, global = true)]
    root: Vec<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print paths whose name matches all terms (`*` and `?` work).
    Find {
        #[arg(required = true)]
        query: Vec<String>,
        #[arg(short, long, default_value_t = 100)]
        limit: usize,
    },
    /// Index and print counts and timing.
    Stats,
    /// Interactive search (default).
    Tui,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let roots = if cli.root.is_empty() { sift_core::default_roots() } else { cli.root };
    match cli.cmd.unwrap_or(Cmd::Tui) {
        Cmd::Find { query, limit } => {
            let ix = Index::build(&roots);
            for id in ix.search(&query.join(" "), limit) {
                println!("{}", ix.hit(id).path.display());
            }
        }
        Cmd::Stats => {
            let t = Instant::now();
            let ix = Index::build(&roots);
            for (root, method) in ix.roots() {
                println!("{}  {:?}", root.display(), method);
            }
            for note in ix.notes() {
                println!("{note}");
            }
            println!("{} entries ({} with size) in {:.2?}", ix.len(), ix.sized(), t.elapsed());
        }
        Cmd::Tui => tui::run(roots)?,
    }
    Ok(())
}
