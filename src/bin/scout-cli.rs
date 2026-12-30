#[path = "../tui.rs"]
mod tui;

use scout::app::{CliArgs, CommandMode};
use scout::scanner::{format_size, scan_path};
use scout::search;
use std::env;
use std::process;

const USAGE: &str = "\
scout-cli - Ultra-fast TreeSize disk analyzer & instant file search (CLI/TUI)

USAGE:
  scout-cli [PATH]                     Launch interactive TreeSize + Search TUI (default: .)
  scout-cli [PATH] --top <N>           Print top N largest entries in PATH
  scout-cli [PATH] -q <QUERY> [-n N]   Search indexed files by name/path/fuzzy query
  scout-cli --help                     Show this help message";

fn main() {
    let args = match CliArgs::parse(env::args()) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}\n\n{USAGE}");
            process::exit(2);
        }
    };

    if args.mode == CommandMode::Help {
        println!("{USAGE}");
        return;
    }

    let scan = match scan_path(&args.path) {
        Ok(scan) => scan,
        Err(err) => {
            eprintln!("error scanning '{}': {err}", args.path.display());
            process::exit(1);
        }
    };

    match args.mode {
        CommandMode::Help => unreachable!(),
        CommandMode::Tui => {
            if let Err(err) = tui::run(scan) {
                eprintln!("tui error: {err}");
                process::exit(1);
            }
        }
        CommandMode::Top(limit) => {
            let root = scan.node(scan.root);
            let mode_tag = if scan.used_mft { "MFT" } else { "FS" };
            println!(
                "{}  |  Total: {}  |  {} files, {} dirs  |  {} ms [{}]  |  Index RAM: {} ({} skipped)",
                scan.root_path.display(),
                format_size(root.size),
                root.file_count,
                root.dir_count,
                scan.elapsed_ms,
                mode_tag,
                format_size(scan.approx_memory_bytes() as u64),
                scan.skipped_errors,
            );
            println!("{:-<78}", "");
            for (cid, child) in scan.children_of(scan.root).into_iter().take(limit) {
                let pct = if root.size > 0 {
                    (child.size as f64 / root.size as f64) * 100.0
                } else {
                    0.0
                };
                let kind = if child.is_dir() { "[DIR]" } else { "     " };
                println!(
                    "{kind} {:>10}  {:>5.1}%  {:>7} files  {}",
                    format_size(child.size),
                    pct,
                    child.file_count,
                    scan.name(cid)
                );
            }
        }
        CommandMode::Query { query, limit } => {
            let hits = search::search(&scan, &query, limit);
            println!(
                "Query: '{}'  |  {} hit(s)  |  scanned {} items in {} ms (Index RAM: {})",
                query,
                hits.len(),
                scan.nodes.len().saturating_sub(1),
                scan.elapsed_ms,
                format_size(scan.approx_memory_bytes() as u64),
            );
            for hit in hits {
                let n = scan.node(hit.node_id);
                let kind = if n.is_dir() { "[DIR]" } else { "     " };
                let rel = scan.rel_path_of(hit.node_id);
                println!("{kind} {:>10}  {}", format_size(n.size), rel.display());
            }
        }
    }
}
