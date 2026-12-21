//! A student's discussion entries (`discussion.json`) as Markdown.
//!
//! The student's own words are plain Markdown under one heading per entry;
//! what a reply answers is quoted between context markers, so the model sees
//! it but similarity checks leave it out. Headings name the person replied
//! to ("Reply to Alan Turing"), never a number, so feedback can refer to
//! "your reply to Alan" the way a student would.

use std::fmt::Write as _;

use tata_core::discussion::{CONTEXT_END, CONTEXT_START, Entry, Posts};

use crate::{ConvertError, html};

pub fn convert(json: &str) -> Result<String, ConvertError> {
    let posts: Posts = serde_json::from_str(json)
        .map_err(|e| ConvertError::Invalid(format!("not a discussion file: {e}")))?;
    Ok(render(&posts))
}

pub fn render(posts: &Posts) -> String {
    let due = posts
        .due_at
        .as_deref()
        .and_then(|d| d.parse::<jiff::Timestamp>().ok());
    let late = |e: &Entry| {
        due.zip(e.created_at.as_deref().and_then(|c| c.parse().ok()))
            .is_some_and(|(due, at): (jiff::Timestamp, jiff::Timestamp)| at > due)
    };
    let mut out = vec![format!("# {}: {}", posts.topic, posts.author)];
    out.push(summary(
        posts,
        posts.entries.iter().filter(|e| late(e)).count(),
    ));
    for entry in &posts.entries {
        let mut heading = match &entry.parent {
            None => "## Post".to_owned(),
            Some(p) if p.own => "## Reply to their own post".to_owned(),
            Some(p) if p.author.is_empty() => "## Reply to a deleted post".to_owned(),
            Some(p) => format!("## Reply to {}", p.author),
        };
        if let Some(at) = entry.created_at.as_deref() {
            let _ = write!(heading, " ({})", when(at));
        }
        if late(entry) {
            heading.push_str(" (after the due date)");
        }
        out.push(heading);
        if let Some(parent) = entry.parent.as_ref().filter(|p| !p.message.is_empty()) {
            let who = if parent.own {
                "Their earlier post".to_owned()
            } else {
                format!("{} wrote", parent.author)
            };
            let quoted = quote(&format!(
                "**{who}:**\n\n{}",
                html::to_markdown(&parent.message)
            ));
            out.push(format!("{CONTEXT_START}\n{quoted}\n{CONTEXT_END}"));
        }
        let body = html::to_markdown(&entry.message);
        out.push(if body.trim().is_empty() {
            "*(no text)*".to_owned()
        } else {
            body
        });
        if let Some(edited) = entry.edited_at.as_deref() {
            out.push(format!("*Edited {}.*", when(edited)));
        }
        if !entry.attachments.is_empty() {
            out.push(format!("Attached: {}", entry.attachments.join(", ")));
        }
    }
    out.join("\n\n")
}

/// "Ada wrote 1 post and 2 replies; 1 came after the due date."
fn summary(posts: &Posts, late: usize) -> String {
    let n_posts = posts.posts().count();
    let n_replies = posts.replies().count();
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut line = format!(
        "{} wrote {} and {}.",
        posts.author,
        plural(n_posts, "post", "posts"),
        plural(n_replies, "reply", "replies")
    );
    if late > 0 {
        line.pop();
        let _ = write!(line, "; {late} came after the due date.");
    }
    line
}

/// `2026-11-01T10:00:00Z` → `2026-11-01 10:00 UTC`.
fn when(at: &str) -> String {
    at.parse::<jiff::Timestamp>().map_or_else(
        |_| at.to_owned(),
        |t| t.strftime("%Y-%m-%d %H:%M UTC").to_string(),
    )
}

fn quote(markdown: &str) -> String {
    markdown
        .lines()
        .map(|l| {
            if l.is_empty() {
                ">".to_owned()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use tata_core::discussion::{Context, strip_context};

    use super::*;

    fn posts() -> Posts {
        Posts {
            topic: "Week 1".into(),
            author: "Ada".into(),
            due_at: Some("2026-11-05T04:59:00Z".into()),
            entries: vec![
                Entry {
                    id: 1,
                    created_at: Some("2026-11-01T10:00:00Z".into()),
                    message: "<p>My <b>view</b>.</p>".into(),
                    attachments: vec!["fig.png".into()],
                    ..Entry::default()
                },
                Entry {
                    id: 2,
                    parent: Some(Context {
                        id: 9,
                        author: "Alan".into(),
                        message: "<p>His view.</p><p>Second line.</p>".into(),
                        own: false,
                    }),
                    created_at: Some("2026-11-06T10:00:00Z".into()),
                    edited_at: Some("2026-11-06T12:00:00Z".into()),
                    message: "<p>I disagree.</p>".into(),
                    ..Entry::default()
                },
            ],
        }
    }

    #[test]
    fn entries_read_as_a_student_would_name_them() {
        let md = render(&posts());
        assert_eq!(
            md,
            "# Week 1: Ada\n\n\
             Ada wrote 1 post and 1 reply; 1 came after the due date.\n\n\
             ## Post (2026-11-01 10:00 UTC)\n\n\
             My **view**.\n\n\
             Attached: fig.png\n\n\
             ## Reply to Alan (2026-11-06 10:00 UTC) (after the due date)\n\n\
             <!-- tata:context -->\n\
             > **Alan wrote:**\n>\n> His view.\n>\n> Second line.\n\
             <!-- /tata:context -->\n\n\
             I disagree.\n\n\
             *Edited 2026-11-06 12:00 UTC.*"
        );
    }

    #[test]
    fn similarity_sees_only_the_students_words() {
        let own = strip_context(&render(&posts()));
        assert!(own.contains("I disagree."));
        assert!(!own.contains("His view."));
    }

    #[test]
    fn a_folder_reads_the_thread_first_without_a_file_heading() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a-notes.md"), "attached notes").unwrap();
        std::fs::write(
            dir.path().join(tata_core::discussion::FILE),
            serde_json::to_string(&posts()).unwrap(),
        )
        .unwrap();
        let converted = crate::convert_submission(dir.path(), crate::Options::default()).unwrap();
        assert!(
            converted.markdown.starts_with("# Week 1: Ada"),
            "{}",
            converted.markdown
        );
        assert!(!converted.markdown.contains("## discussion.json"));
        assert!(
            converted
                .markdown
                .contains("## a-notes.md\n\nattached notes")
        );
    }

    #[test]
    fn several_late_entries_are_counted() {
        let mut p = posts();
        p.entries[0].created_at = Some("2026-11-07T00:00:00Z".into());
        assert!(
            render(&p).contains("; 2 came after the due date."),
            "{}",
            render(&p)
        );
    }
}
