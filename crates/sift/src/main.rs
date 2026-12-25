use anyhow::{anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};
use sift_core::programs::{self, Kind, Leftover, Program};
use sift_core::{Index, SortKey, human_size};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

mod tui;

/// Find files, see what fills your disk, uninstall cleanly.
///
/// Every command except `tui` takes --json, never asks questions and exits with
/// a non-zero code on failure. `delete`, `uninstall` and `leftovers --remove`
/// only show what they would do until you add --yes.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Folders or drives to index (default: all drives, or `/`).
    #[arg(long, global = true)]
    root: Vec<PathBuf>,
    /// Print JSON instead of text. Sizes are bytes, times are Unix seconds.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Find files and folders by name.
    ///
    /// Wildcards: `*` any text, `?` or `_` one character. '"my file"' finds exactly
    /// that name, !word excludes.
    ///
    /// Filters: ext:pdf,docx  size:>100mb  size:<1kb  file:  folder:
    Find {
        #[arg(required = true)]
        query: Vec<String>,
        #[arg(short = 'n', long, default_value_t = 100)]
        limit: usize,
        /// Default: closest name match first.
        #[arg(long, value_enum)]
        sort: Option<Sort>,
    },
    /// Show what takes up space, biggest first.
    Du {
        /// Folder or drive to measure (default: --root, or all drives).
        path: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = By::Items)]
        by: By,
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },
    /// Move files or folders to the Recycle Bin. Shows them only, unless --yes.
    Delete {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[arg(long)]
        yes: bool,
    },
    /// List installed programs (Windows).
    Programs {
        /// Only programs with this in their name.
        query: Option<String>,
    },
    /// Run a program's uninstaller, then list what it left behind (Windows).
    Uninstall {
        /// Name or id from `sift programs`.
        program: String,
        #[arg(long)]
        yes: bool,
        /// No uninstaller windows. Fails if the program does not support it.
        #[arg(long)]
        quiet: bool,
        /// Also move leftover folders with exactly its name to the Recycle Bin. That
        /// includes the user's data in them: saved games, bookmarks, passwords.
        /// Never touches the registry.
        #[arg(long)]
        clean: bool,
        /// Give up waiting after this many seconds.
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Find what an already uninstalled program left behind (Windows).
    Leftovers {
        /// The program's name, as it was listed.
        program: String,
        /// Helps to find folders like `Publisher\Program`.
        #[arg(long, default_value = "")]
        publisher: String,
        /// Remove this item from the list (repeatable). Files go to the Recycle
        /// Bin, registry keys are saved as a .reg file first.
        #[arg(long)]
        remove: Vec<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Index and print counts and timing.
    Stats,
    /// Interactive search (default).
    Tui,
}

#[derive(Clone, Copy, ValueEnum)]
enum Sort {
    Name,
    Path,
    Size,
    Modified,
}

#[derive(Clone, Copy, ValueEnum)]
enum By {
    /// Files and folders directly inside, folders with everything below them.
    Items,
    /// Largest files at any depth.
    Files,
    /// Folders whose own files take the most, at any depth.
    Folders,
    /// File types.
    Types,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            if json {
                println!("{}", json!({ "error": e.to_string() }));
            } else {
                eprintln!("error: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Print `value` as JSON, or run `text`.
fn show(json: bool, value: Value, text: impl FnOnce()) {
    if json { println!("{value:#}") } else { text() }
}

/// Returns false when some of the work failed.
fn run(cli: Cli) -> anyhow::Result<bool> {
    let json = cli.json;
    let roots = if cli.root.is_empty() { sift_core::default_roots() } else { cli.root };
    let build = |roots: &[PathBuf]| match roots.iter().find(|r| !r.is_dir()) {
        Some(r) => Err(anyhow!("not a folder: {}", r.display())),
        None => Ok(Index::build(&roots.iter().map(std::path::absolute).collect::<Result<Vec<_>, _>>()?)),
    };
    match cli.cmd.unwrap_or(Cmd::Tui) {
        Cmd::Find { query, limit, sort } => {
            let ix = build(&roots)?;
            let mut hits = ix.search(&query.join(" "), if sort.is_some() { usize::MAX } else { limit });
            if let Some(s) = sort {
                let (key, desc) = match s {
                    Sort::Name => (SortKey::Name, false),
                    Sort::Path => (SortKey::Path, false),
                    Sort::Size => (SortKey::Size, true),
                    Sort::Modified => (SortKey::Modified, true),
                };
                ix.sort(&mut hits, key, desc);
                hits.truncate(limit);
            }
            let rows = hits.iter().map(|&i| {
                let h = ix.hit(i);
                json!({ "path": h.path.display().to_string(), "folder": h.is_dir, "size": ix.info(i).total, "modified": h.modified })
            });
            show(json, rows.collect(), || hits.iter().for_each(|&i| println!("{}", ix.path(i).display())));
        }
        Cmd::Du { path, by, limit } => {
            let ix = build(&path.map_or(roots, |p| vec![p]))?;
            if let By::Types = by {
                let types = ix.by_extension(limit);
                let rows = types.iter().map(|(e, b, n)| json!({ "extension": e, "size": b, "files": n }));
                show(json, rows.collect(), || {
                    for (ext, bytes, n) in &types {
                        println!("{:>10}  {n:>8} files  {}", human_size(*bytes), if ext.is_empty() { "(none)" } else { ext });
                    }
                });
                return Ok(true);
            }
            let items: Vec<(u32, u64)> = match by {
                By::Files => ix.largest_files(limit),
                By::Folders => ix.largest_folders(limit),
                _ => {
                    let mut all: Vec<_> = (0..ix.roots().len() as u16)
                        .flat_map(|r| ix.top_by_size(r))
                        .map(|i| (i, ix.info(i).total))
                        .collect();
                    all.sort_by_key(|e| std::cmp::Reverse(e.1));
                    all.truncate(limit);
                    all
                }
            };
            let total: u64 = (0..ix.roots().len() as u16).map(|r| ix.root_total(r)).sum();
            let rows = items
                .iter()
                .map(|&(i, b)| json!({ "path": ix.path(i).display().to_string(), "folder": ix.info(i).is_dir, "size": b }));
            show(json, json!({ "total": total, "items": rows.collect::<Vec<_>>() }), || {
                for &(i, b) in &items {
                    println!("{:>10}  {}", human_size(b), ix.path(i).display());
                }
                println!("{:>10}  total", human_size(total));
            });
        }
        Cmd::Delete { paths, yes } => {
            let results = paths.iter().map(|p| {
                let r = if yes { sift_core::trash::delete(p) } else { sift_core::trash::check_deletable(p).map(|_| ()) };
                (p.display().to_string(), r)
            });
            return Ok(report(json, yes, results.collect()));
        }
        Cmd::Programs { query } => {
            let mut all = programs::list().map_err(|e| anyhow!(e))?;
            if let Some(q) = query.map(|q| q.to_lowercase()) {
                all.retain(|p| p.name.to_lowercase().contains(&q));
            }
            show(json, all.iter().map(program_json).collect(), || {
                for p in &all {
                    let size = if p.size > 0 { human_size(p.size) } else { String::new() };
                    println!("{size:>10}  {}  {}", p.name, p.version);
                }
            });
        }
        Cmd::Uninstall { program, yes, quiet, clean, timeout } => {
            let all = programs::list().map_err(|e| anyhow!(e))?;
            let p = match programs::find(&all, &program)[..] {
                [p] => p,
                [] => bail!("no installed program matches \"{program}\""),
                ref many => {
                    let ids: Vec<String> = many.iter().take(10).map(|p| format!("  {}  ({})", p.id, p.name)).collect();
                    bail!("\"{program}\" matches {} programs, name one by its id:\n{}", many.len(), ids.join("\n"));
                }
            };
            if !yes {
                show(json, json!({ "dry_run": true, "program": program_json(p) }), || {
                    println!("would uninstall {} {}\n  runs: {}\nadd --yes to do it", p.name, p.version, p.uninstall);
                });
                return Ok(true);
            }
            let start = Instant::now();
            let mut ended: Option<Instant> = None;
            let gone = programs::uninstall(p, quiet, |process_ended| {
                if process_ended {
                    ended.get_or_insert_with(Instant::now);
                }
                // A cancelled uninstaller ends and leaves the entry, so do not wait the full time then.
                start.elapsed().as_secs() < timeout && ended.is_none_or(|t| t.elapsed() < Duration::from_secs(60))
            })
            .map_err(|e| anyhow!(e))?;
            if !gone {
                bail!("{} is still installed: its uninstaller was cancelled, failed or is still running", p.name);
            }
            let left = programs::leftovers(p).map_err(|e| anyhow!(e))?;
            let results: Vec<_> = left
                .iter()
                .filter(|l| clean && l.sure)
                .map(|l| (l.path.clone(), programs::remove(l)))
                .collect();
            let ok = results.iter().all(|r| r.1.is_ok());
            let value = json!({
                "program": program_json(p),
                "uninstalled": true,
                "leftovers": left.iter().map(leftover_json).collect::<Vec<_>>(),
                "removed": results.iter().map(result_json).collect::<Vec<_>>(),
            });
            show(json, value, || {
                println!("uninstalled {}", p.name);
                print_leftovers(&left);
                for (path, r) in &results {
                    println!("{}  {path}", r.as_ref().err().map_or("removed", |e| e));
                }
            });
            return Ok(ok);
        }
        Cmd::Leftovers { program, publisher, remove, yes } => {
            let all = programs::list().map_err(|e| anyhow!(e))?;
            let q = program.to_lowercase();
            // An exact match only: "Foo" may be gone while "Foo Tools" is installed.
            let known = all.into_iter().find(|p| p.id.to_lowercase() == q || p.name.to_lowercase() == q);
            let p = known.unwrap_or(Program { name: program, publisher, ..Default::default() });
            let left = programs::leftovers(&p).map_err(|e| anyhow!(e))?;
            if remove.is_empty() {
                show(json, left.iter().map(leftover_json).collect(), || print_leftovers(&left));
                return Ok(true);
            }
            let results = remove.into_iter().map(|path| {
                let r = match left.iter().find(|l| l.path.eq_ignore_ascii_case(&path)) {
                    Some(l) if yes => programs::remove(l),
                    Some(_) => Ok(()),
                    None => Err("not a leftover of this program".into()),
                };
                (path, r)
            });
            return Ok(report(json, yes, results.collect()));
        }
        Cmd::Stats => {
            let t = Instant::now();
            let ix = build(&roots)?;
            let secs = t.elapsed().as_secs_f64();
            let method = ix.roots().iter().map(|(r, m)| json!({ "path": r.display().to_string(), "method": format!("{m:?}") }));
            let value = json!({
                "entries": ix.len(), "with_size": ix.sized(), "seconds": secs,
                "roots": method.collect::<Vec<_>>(), "notes": ix.notes(),
            });
            show(json, value, || {
                for (root, method) in ix.roots() {
                    println!("{}  {:?}", root.display(), method);
                }
                for note in ix.notes() {
                    println!("{note}");
                }
                println!("{} entries ({} with size) in {secs:.2} s", ix.len(), ix.sized());
            });
        }
        Cmd::Tui => tui::run(roots)?,
    }
    Ok(true)
}

type Outcome = (String, Result<(), String>);

/// Print one line per item; true if all of them worked.
fn report(json: bool, done: bool, results: Vec<Outcome>) -> bool {
    let value = json!({ "dry_run": !done, "items": results.iter().map(result_json).collect::<Vec<_>>() });
    show(json, value, || {
        for (path, r) in &results {
            match r {
                Ok(()) => println!("{}  {path}", if done { "removed" } else { "would remove" }),
                Err(e) => println!("failed  {path}: {e}"),
            }
        }
        if !done {
            println!("add --yes to do it");
        }
    });
    results.iter().all(|r| r.1.is_ok())
}

fn result_json((path, r): &Outcome) -> Value {
    json!({ "path": path, "ok": r.is_ok(), "error": r.as_ref().err() })
}

fn program_json(p: &Program) -> Value {
    json!({
        "id": p.id, "name": p.name, "version": p.version, "publisher": p.publisher,
        "location": p.location.as_deref().map(|l: &Path| l.display().to_string()),
        "size": p.size, "installed": p.installed, "uninstall_command": p.uninstall,
        "quiet_supported": p.quiet.is_some() || p.uninstall.to_lowercase().contains("msiexec"),
        "uninstaller_missing": p.broken,
    })
}

fn leftover_json(l: &Leftover) -> Value {
    let kind = match l.kind {
        Kind::Folder => "folder",
        Kind::File => "file",
        Kind::Registry => "registry",
    };
    json!({ "path": l.path, "kind": kind, "size": l.size, "sure": l.sure })
}

fn print_leftovers(left: &[Leftover]) {
    if left.is_empty() {
        println!("no leftovers found");
    }
    for l in left {
        let size = if l.kind == Kind::Registry { "registry".into() } else { human_size(l.size) };
        println!("{size:>10}  {}  {}", if l.sure { "sure " } else { "check" }, l.path);
    }
}
