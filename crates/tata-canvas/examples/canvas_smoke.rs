//! Read-only check against a real Canvas site.
//!
//! ```sh
//! CANVAS_BASE_URL=https://school.instructure.com CANVAS_ACCESS_TOKEN=… \
//!   cargo run -p tata-canvas --example canvas_smoke
//! ```

use tata_canvas::CanvasClient;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let base = std::env::var("CANVAS_BASE_URL")?;
    let token = std::env::var("CANVAS_ACCESS_TOKEN")?;
    let client = CanvasClient::new(&base, &token)?;
    let me = client.profile().await?;
    println!("token belongs to user {} ({})", me.id, me.name);
    let courses = client.courses().await?;
    let teaching: Vec<_> = courses.iter().filter(|c| c.is_teaching()).collect();
    println!(
        "{} active course(s), teaching {}",
        courses.len(),
        teaching.len()
    );
    for course in teaching {
        let assignments = client.assignments(course.id).await?;
        println!(
            "  {} {:?}: {} assignment(s)",
            course.id,
            course.name,
            assignments.len()
        );
    }
    Ok(())
}
