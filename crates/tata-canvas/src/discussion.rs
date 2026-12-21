//! Reading a discussion topic and cutting it into each student's part.

use std::collections::HashMap;

use tata_core::discussion::{self, Context, Entry, Posts};

use crate::{
    CanvasClient, CanvasError,
    models::{Attachment, DiscussionEntry, DiscussionTopic},
};

/// Longest parent message quoted as context, in characters of HTML.
const CONTEXT_LIMIT: usize = 4000;

/// A topic with every live entry, flat and oldest first.
#[derive(Clone, Debug)]
pub struct Thread {
    pub topic: DiscussionTopic,
    pub entries: Vec<DiscussionEntry>,
    /// Participant names by user id.
    names: HashMap<u64, String>,
}

impl Thread {
    /// Submissions for a topic with no Canvas assignment: one per student,
    /// submitted when they first wrote.
    pub fn submissions(&self, students: &[crate::models::User]) -> Vec<crate::models::Submission> {
        students
            .iter()
            .map(|user| {
                let first = self
                    .entries
                    .iter()
                    .filter(|e| e.user_id == Some(user.id))
                    .filter_map(|e| e.created_at.clone())
                    .min();
                crate::models::Submission {
                    user_id: user.id,
                    user: Some(user.clone()),
                    workflow_state: if first.is_some() {
                        "submitted"
                    } else {
                        "unsubmitted"
                    }
                    .to_owned(),
                    submitted_at: first,
                    ..crate::models::Submission::default()
                }
            })
            .collect()
    }

    /// Reads the whole topic; a group discussion is read from every
    /// group's copy.
    pub async fn read(
        client: &CanvasClient,
        course_id: u64,
        topic_id: u64,
    ) -> Result<Self, CanvasError> {
        let topic = client.discussion_topic(course_id, topic_id).await?;
        let views = if topic.group_topic_children.is_empty() {
            vec![client.discussion_view(course_id, topic_id, None).await?]
        } else {
            let mut views = Vec::new();
            for child in &topic.group_topic_children {
                views.push(
                    client
                        .discussion_view(course_id, topic_id, Some(*child))
                        .await?,
                );
            }
            views
        };
        let mut names = HashMap::new();
        let mut entries = Vec::new();
        for view in &views {
            for p in &view.participants {
                names.insert(p.id, p.display_name.clone());
            }
            entries.extend(view.entries());
        }
        Ok(Self::new(topic, entries, names))
    }

    pub fn new(
        topic: DiscussionTopic,
        mut entries: Vec<DiscussionEntry>,
        names: HashMap<u64, String>,
    ) -> Self {
        entries.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        Self {
            topic,
            entries,
            names,
        }
    }

    pub fn name_of(&self, user: u64) -> Option<String> {
        self.names.get(&user).filter(|n| !n.is_empty()).cloned()
    }

    /// What students were asked: the topic's prompt, and the assignment's
    /// own instructions when it has different ones (an assignment linked to
    /// a topic often holds the rubric or the requirements).
    pub fn instructions(&self, assignment_description: Option<&str>) -> String {
        let prompt = self.topic.message.as_deref().unwrap_or_default().trim();
        let mut out = format!("<h1>{}</h1>\n{prompt}", escape(&self.topic.title));
        if let Some(extra) = assignment_description
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != prompt)
        {
            out.push_str("\n<hr>\n");
            out.push_str(extra);
        }
        out
    }

    /// `student`'s entries with the parent of each reply, and the files
    /// attached to them as `(entry id, file)`.
    pub fn posts_of(&self, student: u64, author: &str) -> (Posts, Vec<(u64, Attachment)>) {
        let by_id: HashMap<u64, &DiscussionEntry> =
            self.entries.iter().map(|e| (e.id, e)).collect();
        let mut entries = Vec::new();
        let mut files = Vec::new();
        for e in self.entries.iter().filter(|e| e.user_id == Some(student)) {
            let parent = e.parent_id.map(|id| {
                by_id.get(&id).map_or_else(
                    || Context {
                        id,
                        ..Context::default()
                    },
                    |p| Context {
                        id,
                        author: p
                            .user_id
                            .and_then(|u| self.name_of(u))
                            .unwrap_or_else(|| "a classmate".to_owned()),
                        message: clip(p.message.as_deref().unwrap_or_default()),
                        own: p.user_id == Some(student),
                    },
                )
            });
            entries.push(Entry {
                id: e.id,
                parent,
                created_at: e.created_at.clone(),
                edited_at: edited_at(e),
                message: e.message.clone().unwrap_or_default(),
                attachments: Vec::new(),
            });
            files.extend(e.attachment.iter().map(|a| (e.id, a.clone())));
        }
        let posts = Posts {
            topic: self.topic.title.clone(),
            author: author.to_owned(),
            due_at: None,
            entries,
        };
        (posts, files)
    }

    /// The thread as saved next to `raw/`.
    pub fn to_saved(&self) -> discussion::Thread {
        discussion::Thread {
            topic: self.topic.title.clone(),
            entries: self
                .entries
                .iter()
                .filter_map(|e| {
                    let author_id = e.user_id?;
                    Some(discussion::ThreadEntry {
                        id: e.id,
                        author_id,
                        author: self
                            .name_of(author_id)
                            .unwrap_or_else(|| format!("User {author_id}")),
                        parent_id: e.parent_id,
                        created_at: e.created_at.clone(),
                        message: e.message.clone().unwrap_or_default(),
                    })
                })
                .collect(),
        }
    }
}

/// When an entry was changed after posting; small differences are Canvas
/// bookkeeping, not edits.
fn edited_at(entry: &DiscussionEntry) -> Option<String> {
    let created: jiff::Timestamp = entry.created_at.as_deref()?.parse().ok()?;
    let updated: jiff::Timestamp = entry.updated_at.as_deref()?.parse().ok()?;
    (updated.duration_since(created).as_secs() > 120).then(|| entry.updated_at.clone())?
}

/// A parent message cut to a readable length, on a character boundary.
fn clip(html: &str) -> String {
    if html.len() <= CONTEXT_LIMIT {
        return html.to_owned();
    }
    let mut end = CONTEXT_LIMIT;
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} …", &html[..end])
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn thread() -> Thread {
        let topic: DiscussionTopic = serde_json::from_value(json!({
            "id": 5, "title": "Week <1>", "message": "<p>Discuss.</p>"
        }))
        .unwrap();
        let entries: Vec<DiscussionEntry> = serde_json::from_value(json!([
            {"id": 3, "user_id": 10, "parent_id": 1, "message": "I agree with Bo because…",
             "created_at": "2026-11-02T10:00:00Z", "updated_at": "2026-11-02T12:00:00Z"},
            {"id": 1, "user_id": 20, "message": "Bo's post",
             "created_at": "2026-11-01T10:00:00Z", "updated_at": "2026-11-01T10:00:30Z"},
            {"id": 2, "user_id": 10, "message": "Ada's post",
             "created_at": "2026-11-01T11:00:00Z",
             "attachment": {"id": 9, "display_name": "fig.png", "url": "https://x/f"}},
            {"id": 4, "user_id": 10, "parent_id": 2, "message": "Following up",
             "created_at": "2026-11-03T10:00:00Z"},
            {"id": 6, "user_id": 10, "parent_id": 99, "message": "to a deleted post",
             "created_at": "2026-11-04T10:00:00Z"}
        ]))
        .unwrap();
        let names = HashMap::from([(10, "Ada".to_owned()), (20, "Bo".to_owned())]);
        Thread::new(topic, entries, names)
    }

    #[test]
    fn a_student_gets_their_entries_with_what_they_answered() {
        let (posts, files) = thread().posts_of(10, "Ada");
        let ids: Vec<u64> = posts.entries.iter().map(|e| e.id).collect();
        assert_eq!(ids, [2, 3, 4, 6], "oldest first");
        assert_eq!(posts.posts().count(), 1);
        let reply = &posts.entries[1];
        let parent = reply.parent.as_ref().unwrap();
        assert_eq!(
            (parent.author.as_str(), parent.message.as_str()),
            ("Bo", "Bo's post")
        );
        assert!(!parent.own);
        assert_eq!(reply.edited_at.as_deref(), Some("2026-11-02T12:00:00Z"));
        assert!(posts.entries[2].parent.as_ref().unwrap().own);
        assert_eq!(posts.entries[3].parent.as_ref().unwrap().author, "");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, 2);
    }

    #[test]
    fn instructions_add_a_different_assignment_description() {
        let t = thread();
        assert_eq!(
            t.instructions(None),
            "<h1>Week &lt;1&gt;</h1>\n<p>Discuss.</p>"
        );
        assert_eq!(
            t.instructions(Some("<p>Discuss.</p>")),
            t.instructions(None)
        );
        assert!(
            t.instructions(Some("<p>Rubric</p>"))
                .ends_with("<hr>\n<p>Rubric</p>")
        );
    }

    #[test]
    fn the_saved_thread_names_authors_and_finds_replies_received() {
        let saved = thread().to_saved();
        assert_eq!(saved.entries[0].author, "Bo");
        let received: Vec<u64> = saved.replies_to(20).map(|e| e.id).collect();
        assert_eq!(received, [3]);
        assert_eq!(saved.replies_to(10).count(), 0, "own replies do not count");
    }
}
