//! Converts one file and prints the Markdown (images are summarized on stderr).
//!
//! ```sh
//! cargo run -p tata-convert --example convert_one -- path/to/file.ipynb
//! ```

#![expect(
    clippy::expect_used,
    reason = "a developer tool: failing loudly is the point"
)]

fn main() {
    let path = std::env::args().nth(1).expect("usage: convert_one <file>");
    match tata_convert::convert_file(
        std::path::Path::new(&path),
        tata_convert::Options::default(),
    ) {
        Ok(out) => {
            println!("{}", out.markdown);
            for image in &out.images {
                eprintln!(
                    "[image] {} {} ({} bytes)",
                    image.name,
                    image.mime,
                    image.bytes.len()
                );
            }
            for warning in &out.warnings {
                eprintln!("[warning] {warning}");
            }
        }
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    }
}
