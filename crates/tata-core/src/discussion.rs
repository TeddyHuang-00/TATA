//! A student's part of a discussion, as fetched into their `raw/` folder.
//!
//! Fetch writes one [`Posts`] per student as [`FILE`]: their own posts and
//! replies, each reply with the post it answers (as context, never graded),
//! and the names of files attached to their entries. Convert renders it as
//! Markdown, where quoted context sits between [`CONTEXT_START`] and
//! [`CONTEXT_END`] so similarity checks can leave it out.

use serde::{Deserialize, Serialize};

/// The file name in `raw/<student>/`.
pub const FILE: &str = "discussion.json";
/// The whole thread, next to `raw/`.
pub const THREAD_FILE: &str = "thread.json";
/// Marks the start of quoted context in converted Markdown.
pub const CONTEXT_START: &str = "<!-- tata:context -->";
/// Marks the end of quoted context in converted Markdown.
pub const CONTEXT_END: &str = "<!-- /tata:context -->";

/// One student's entries in one discussion topic.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Posts {
    /// The topic's title.
    pub topic: String,
    /// The student's name.
    pub author: String,
    /// The student's due date (RFC 3339), overrides applied, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<String>,
    /// Oldest first.
    pub entries: Vec<Entry>,
}

/// One post or reply the student wrote.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Entry {
    pub id: u64,
    /// The entry this one answers; `None` for a post that starts a thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Context>,
    /// RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// Set when the entry was edited after it was posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
    /// The message as Canvas stores it (HTML).
    pub message: String,
    /// Names of the entry's attached files in the student's folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
}

/// The entry a reply answers.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Context {
    pub id: u64,
    /// Who wrote it; empty when it was deleted.
    pub author: String,
    /// Its message (HTML); empty when it was deleted.
    pub message: String,
    /// True when it is the student's own entry (a reply in their own
    /// thread).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
}

/// Every live entry of a topic, oldest first, as saved in [`THREAD_FILE`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Thread {
    pub topic: String,
    pub entries: Vec<ThreadEntry>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ThreadEntry {
    pub id: u64,
    pub author_id: u64,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// HTML.
    pub message: String,
}

/// Whether the student whose raw folder is `dir` wrote anything in the
/// discussion (as of the last fetch).
pub fn has_entries(dir: &std::path::Path) -> bool {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Posts>(&t).ok())
        .is_some_and(|p| !p.entries.is_empty())
}

impl Thread {
    /// Replies others wrote to `student`'s entries.
    pub fn replies_to(&self, student: u64) -> impl Iterator<Item = &ThreadEntry> {
        let own: std::collections::HashSet<u64> = self
            .entries
            .iter()
            .filter(|e| e.author_id == student)
            .map(|e| e.id)
            .collect();
        self.entries.iter().filter(move |e| {
            e.author_id != student && e.parent_id.is_some_and(|p| own.contains(&p))
        })
    }
}

impl Entry {
    pub const fn is_reply(&self) -> bool {
        self.parent.is_some()
    }
}

impl Posts {
    /// Posts that start a thread.
    pub fn posts(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| !e.is_reply())
    }

    /// Replies to someone else's entry (answers in one's own thread are
    /// counted as replies too, since a student may continue a conversation).
    pub fn replies(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.is_reply())
    }

    /// Whether `entry` came after the student's due date (never, without
    /// one).
    pub fn is_late(&self, entry: &Entry) -> bool {
        let parse = |t: Option<&str>| t.and_then(|t| t.parse::<jiff::Timestamp>().ok());
        parse(self.due_at.as_deref())
            .zip(parse(entry.created_at.as_deref()))
            .is_some_and(|(due, at)| at > due)
    }
}

/// Text inside context markers removed, for comparing students' own words.
pub fn strip_context(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(start) = rest.find(CONTEXT_START) {
        out.push_str(&rest[..start]);
        match rest[start..].find(CONTEXT_END) {
            Some(end) => rest = &rest[start + end + CONTEXT_END.len()..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_is_left_out() {
        let md = format!("mine\n{CONTEXT_START}\n> theirs\n{CONTEXT_END}\nalso mine");
        assert_eq!(strip_context(&md), "mine\n\nalso mine");
        assert_eq!(strip_context("plain"), "plain");
        // An unclosed marker drops the rest rather than leaking context.
        assert_eq!(strip_context(&format!("a{CONTEXT_START}b")), "a");
    }

    #[test]
    fn lateness_follows_the_students_due_date() {
        let entry = |at: &str| Entry {
            created_at: Some(at.to_owned()),
            ..Entry::default()
        };
        let mut posts = Posts::default();
        assert!(
            !posts.is_late(&entry("2030-01-01T00:00:00Z")),
            "no due date"
        );
        posts.due_at = Some("2026-11-05T04:59:00Z".to_owned());
        assert!(posts.is_late(&entry("2026-11-05T05:00:00Z")));
        assert!(!posts.is_late(&entry("2026-11-05T04:59:00Z")));
        assert!(!posts.is_late(&Entry::default()), "no time, not late");
    }

    #[test]
    fn posts_and_replies_are_told_apart() {
        let posts = Posts {
            entries: vec![
                Entry {
                    id: 1,
                    ..Entry::default()
                },
                Entry {
                    id: 2,
                    parent: Some(Context::default()),
                    ..Entry::default()
                },
            ],
            ..Posts::default()
        };
        assert_eq!(posts.posts().count(), 1);
        assert_eq!(posts.replies().map(|e| e.id).collect::<Vec<_>>(), [2]);
    }
}
