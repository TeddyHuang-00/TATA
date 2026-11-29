//! Ranks the most similar pairs among `<id>.md` files in a folder.
//!
//! ```sh
//! cargo run --release -p tata-plagiarism --example rank -- processed/ [boilerplate.md] [top]
//! ```

use tata_plagiarism::{Boilerplate, Document, compare_all};

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .expect("usage: rank <dir> [boilerplate.md] [top]");
    let boiler_text = args
        .next()
        .filter(|p| !p.is_empty())
        .map(|p| std::fs::read_to_string(p).expect("read boilerplate"));
    let top: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(10);
    let boiler = Boilerplate::from_markdown(boiler_text.as_deref());
    let mut docs = Vec::new();
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("read dir").flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "md") {
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let id = docs.len() as u64;
            names.push(stem);
            docs.push((id, Document::new(&text, &boiler)));
        }
    }
    let start = std::time::Instant::now();
    let pairs = compare_all(&docs);
    eprintln!(
        "{} documents, {} pairs in {:.2?}",
        docs.len(),
        pairs.len(),
        start.elapsed()
    );
    for p in pairs.iter().take(top) {
        println!(
            "{:5.1}  {} {}  code {:?} text {:?}",
            p.score() * 100.0,
            names[usize::try_from(p.a).unwrap_or_default()],
            names[usize::try_from(p.b).unwrap_or_default()],
            p.code.map(|c| (c.max() * 100.0).round()),
            p.text.map(|t| (t.max() * 100.0).round())
        );
    }
}
