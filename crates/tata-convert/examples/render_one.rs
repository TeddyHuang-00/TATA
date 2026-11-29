//! Renders page images of one file into a folder (for checking visual
//! evaluation).
//!
//! ```sh
//! cargo run -p tata-convert --example render_one -- report.docx out/
//! ```

#![expect(
    clippy::expect_used,
    reason = "a developer tool: failing loudly is the point"
)]

use std::path::Path;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(file), Some(out)) = (args.next(), args.next()) else {
        eprintln!("usage: render_one <file> <out dir>");
        std::process::exit(2);
    };
    let start = std::time::Instant::now();
    let images = tata_convert::render::page_images(Path::new(&file)).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(1);
    });
    std::fs::create_dir_all(&out).expect("create out dir");
    for image in &images {
        std::fs::write(Path::new(&out).join(&image.name), &image.bytes).expect("write image");
    }
    println!("{} page image(s) in {:.2?}", images.len(), start.elapsed());
}
