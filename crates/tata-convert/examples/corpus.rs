//! Converts every supported file under a folder and reports per-format
//! counts, failures, and timing. Used to check converters against real data.
//!
//! ```sh
//! cargo run --release -p tata-convert --example corpus -- data/<course>
//! ```

#![expect(
    clippy::expect_used,
    reason = "a developer tool: failing loudly is the point"
)]

use std::{collections::BTreeMap, path::Path, time::Instant};

use tata_convert::{Format, Options, convert_file};

fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.components().any(|c| c.as_os_str() == "raw") {
            out.push(path);
        }
    }
}

fn main() {
    let root = std::env::args().nth(1).expect("usage: corpus <folder>");
    let mut files = Vec::new();
    walk(Path::new(&root), &mut files);
    let mut stats: BTreeMap<String, (usize, usize, usize, usize)> = BTreeMap::new();
    let mut failures = Vec::new();
    let start = Instant::now();
    for path in &files {
        let Some(format) = Format::of(path) else {
            continue;
        };
        let key = format!("{format:?}");
        let entry = stats.entry(key).or_default();
        entry.0 += 1;
        match convert_file(path, Options::default()) {
            Ok(converted) => {
                entry.2 += converted.markdown.len();
                entry.3 += converted.images.len();
            }
            Err(err) => {
                entry.1 += 1;
                failures.push(format!("{}: {err}", path.display()));
            }
        }
    }
    let elapsed = start.elapsed();
    println!(
        "{:<20} {:>6} {:>6} {:>12} {:>7}",
        "format", "files", "failed", "md bytes", "images"
    );
    for (format, (n, failed, bytes, images)) in &stats {
        println!("{format:<20} {n:>6} {failed:>6} {bytes:>12} {images:>7}");
    }
    println!(
        "{} files in {elapsed:.2?}",
        stats.values().map(|s| s.0).sum::<usize>()
    );
    failures.sort_by_key(|f| !f.contains(".ipynb"));
    for failure in failures.iter().take(15) {
        println!("FAIL {failure}");
    }
}
