//! HTTP access to the Canvas REST API.

use std::{path::Path, time::Duration};

use futures::TryStreamExt;
use reqwest::{Response, StatusCode, header};
use serde::de::DeserializeOwned;
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::{
    models::{
        Assignment, Course, DiscussionTopic, DiscussionView, GroupTopicChild, Module, ModuleItem,
        Profile, QuestionScore, QuizSubmission, Rubric, Submission,
    },
    params::SubmissionParams,
};

const PER_PAGE: &str = "100";
const MAX_RETRIES: u32 = 5;

/// Errors worded for the person using the app.
#[derive(Debug, thiserror::Error)]
pub enum CanvasError {
    #[error("'{0}' is not a valid Canvas address (expected e.g. https://school.instructure.com)")]
    BadBaseUrl(String),
    #[error("Canvas rejected the access token — it may be mistyped, expired, or revoked")]
    Unauthorized,
    #[error("your Canvas account cannot access this ({0})")]
    Forbidden(String),
    #[error("Canvas could not find {0}")]
    NotFound(String),
    #[error("Canvas answered {status} for {path}: {message}")]
    Http {
        status: StatusCode,
        path: String,
        message: String,
    },
    #[error("cannot reach Canvas: {0}")]
    Network(#[from] reqwest::Error),
    #[error("unexpected response from Canvas for {path}: {message}")]
    Decode { path: String, message: String },
    #[error("cannot write {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
}

/// A Canvas API client bound to one site and one token.
#[derive(Clone)]
pub struct CanvasClient {
    http: reqwest::Client,
    api: Url,
    token: String,
    /// Base delay for retries; shortened in tests.
    backoff: Duration,
}

impl std::fmt::Debug for CanvasClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CanvasClient")
            .field("api", &self.api.as_str())
            .finish_non_exhaustive()
    }
}

impl CanvasClient {
    /// `base_url` is the site address (`https://school.instructure.com`);
    /// a trailing path such as `/courses/123` copied from the browser is
    /// ignored.
    pub fn new(base_url: &str, token: &str) -> Result<Self, CanvasError> {
        let trimmed = base_url.trim();
        let with_scheme = if trimmed.contains("://") {
            trimmed.to_owned()
        } else {
            format!("https://{trimmed}")
        };
        let mut api = Url::parse(&with_scheme)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some())
            .ok_or_else(|| CanvasError::BadBaseUrl(base_url.to_owned()))?;
        api.set_path("/api/v1/");
        api.set_query(None);
        api.set_fragment(None);
        let http = reqwest::Client::builder()
            .user_agent(concat!("TATA/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()?;
        Ok(Self {
            http,
            api,
            token: token.trim().to_owned(),
            backoff: Duration::from_millis(500),
        })
    }

    #[cfg(test)]
    pub(crate) const fn with_backoff(mut self, backoff: Duration) -> Self {
        self.backoff = backoff;
        self
    }

    /// The site address this client talks to, e.g. `https://school.instructure.com/`.
    pub fn site(&self) -> String {
        let mut site = self.api.clone();
        site.set_path("/");
        site.to_string()
    }

    /// Who the token belongs to. Doubles as a connection test.
    pub async fn profile(&self) -> Result<Profile, CanvasError> {
        self.get_one("users/self", &[]).await
    }

    /// Courses the user is actively enrolled in, in any role; see
    /// [`Course::is_teaching`](crate::models::Course::is_teaching).
    pub async fn courses(&self) -> Result<Vec<Course>, CanvasError> {
        self.get_all(
            "courses",
            &[("enrollment_state", "active"), ("include[]", "term")],
        )
        .await
    }

    pub async fn assignments(&self, course_id: u64) -> Result<Vec<Assignment>, CanvasError> {
        self.get_all(
            &format!("courses/{course_id}/assignments"),
            &[("order_by", "due_at")],
        )
        .await
    }

    /// A course's modules, in course order.
    pub async fn modules(&self, course_id: u64) -> Result<Vec<Module>, CanvasError> {
        self.get_all(&format!("courses/{course_id}/modules"), &[])
            .await
    }

    /// The ids of the assignments a module lists, in module order.
    pub async fn module_assignment_ids(
        &self,
        course_id: u64,
        module_id: u64,
    ) -> Result<Vec<u64>, CanvasError> {
        let items: Vec<ModuleItem> = self
            .get_all(
                &format!("courses/{course_id}/modules/{module_id}/items"),
                &[],
            )
            .await?;
        Ok(items
            .into_iter()
            .filter(|i| i.kind == "Assignment")
            .filter_map(|i| i.content_id)
            .collect())
    }

    pub async fn assignment(
        &self,
        course_id: u64,
        assignment_id: u64,
    ) -> Result<Assignment, CanvasError> {
        self.get_one(
            &format!("courses/{course_id}/assignments/{assignment_id}"),
            &[],
        )
        .await
    }

    /// A course's discussion topics, graded or not; announcements left out.
    pub async fn discussion_topics(
        &self,
        course_id: u64,
    ) -> Result<Vec<DiscussionTopic>, CanvasError> {
        let topics: Vec<DiscussionTopic> = self
            .get_all(
                &format!("courses/{course_id}/discussion_topics"),
                &[("order_by", "position")],
            )
            .await?;
        Ok(topics.into_iter().filter(|t| !t.is_announcement).collect())
    }

    pub async fn discussion_topic(
        &self,
        course_id: u64,
        topic_id: u64,
    ) -> Result<DiscussionTopic, CanvasError> {
        self.get_one(
            &format!("courses/{course_id}/discussion_topics/{topic_id}"),
            &[],
        )
        .await
    }

    /// The whole thread of a topic. A group discussion's posts live in the
    /// groups' own copies: pass `group` to read one.
    pub async fn discussion_view(
        &self,
        course_id: u64,
        topic_id: u64,
        group: Option<GroupTopicChild>,
    ) -> Result<DiscussionView, CanvasError> {
        let path = group.map_or_else(
            || format!("courses/{course_id}/discussion_topics/{topic_id}/view"),
            |child| {
                format!(
                    "groups/{}/discussion_topics/{}/view",
                    child.group_id, child.id
                )
            },
        );
        self.get_one(&path, &[("include_new_entries", "1")]).await
    }

    /// The course's students (active enrollments), with the Test Student
    /// as assignment submissions include it.
    pub async fn students(&self, course_id: u64) -> Result<Vec<crate::models::User>, CanvasError> {
        self.get_all(
            &format!("courses/{course_id}/users"),
            &[
                ("enrollment_type[]", "student"),
                ("enrollment_type[]", "student_view"),
            ],
        )
        .await
    }

    /// Every student's current submission, with user names and attachments.
    pub async fn submissions(
        &self,
        course_id: u64,
        assignment_id: u64,
    ) -> Result<Vec<Submission>, CanvasError> {
        self.get_all(
            &format!("courses/{course_id}/assignments/{assignment_id}/submissions"),
            &[("include[]", "user")],
        )
        .await
    }

    /// Streams a file (e.g. an attachment URL) to `dest`, atomically.
    pub async fn download(&self, url: &str, dest: &Path) -> Result<u64, CanvasError> {
        let response = self.send(url, &[]).await?;
        let io_err = |path: &Path| {
            let path = path.to_owned();
            move |source| CanvasError::Io { path, source }
        };
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(io_err(parent))?;
        }
        let tmp = dest.with_extension("part~");
        let mut file = tokio::fs::File::create(&tmp).await.map_err(io_err(&tmp))?;
        let mut stream = response.bytes_stream();
        let mut written = 0u64;
        let result: Result<(), CanvasError> = async {
            while let Some(chunk) = stream.try_next().await? {
                file.write_all(&chunk).await.map_err(io_err(&tmp))?;
                written += chunk.len() as u64;
            }
            file.flush().await.map_err(io_err(&tmp))?;
            Ok(())
        }
        .await;
        drop(file);
        if let Err(err) = result {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(err);
        }
        tokio::fs::rename(&tmp, dest).await.map_err(io_err(dest))?;
        Ok(written)
    }

    // ----- plumbing -----

    fn endpoint(&self, path: &str) -> Result<Url, CanvasError> {
        self.api
            .join(path)
            .map_err(|_| CanvasError::BadBaseUrl(path.to_owned()))
    }

    async fn get_one<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, CanvasError> {
        let url = self.endpoint(path)?;
        let response = self.send(url.as_str(), query).await?;
        decode(path, response).await
    }

    /// Follows `Link: <…>; rel="next"` until the last page.
    async fn get_all<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<T>, CanvasError> {
        let mut query = query.to_vec();
        query.push(("per_page", PER_PAGE));
        let first = self.endpoint(path)?;
        let mut items = Vec::new();
        let mut next = Some((first.to_string(), true));
        while let Some((url, is_first)) = next.take() {
            // The `next` links already carry the query string.
            let params: &[(&str, &str)] = if is_first { &query } else { &[] };
            let response = self.send(&url, params).await?;
            next = next_link(response.headers()).map(|u| (u, false));
            let page: Vec<T> = decode(path, response).await?;
            items.extend(page);
        }
        Ok(items)
    }

    /// Sends a GET with auth, retrying rate limits and server errors.
    async fn send(&self, url: &str, query: &[(&str, &str)]) -> Result<Response, CanvasError> {
        self.request(Write::None, url, query).await
    }

    /// Sends a request with auth. Reads and idempotent writes (PUT) retry rate
    /// limits and server errors; POSTs never retry, so a timeout cannot
    /// create something twice.
    async fn request(
        &self,
        write: Write<'_>,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<Response, CanvasError> {
        let mut attempt = 0;
        loop {
            let builder = match &write {
                Write::None => self.http.get(url),
                Write::PostForm(form) => self.http.post(url).form(form),
                Write::PostJson(body) => self.http.post(url).json(body),
                Write::PutJson(body) => self.http.put(url).json(body),
                Write::PutForm(form) => self.http.put(url).form(form),
            };
            let result = builder.bearer_auth(&self.token).query(query).send().await;
            // A rubric PUT on a shared rubric makes a copy, so neither it nor a
            // POST is ever repeated.
            let retryable = !matches!(
                write,
                Write::PostForm(_) | Write::PostJson(_) | Write::PutForm(_)
            ) && match &result {
                Ok(r) => is_retryable(r),
                Err(e) => e.is_timeout() || e.is_connect(),
            };
            if retryable && attempt < MAX_RETRIES {
                attempt += 1;
                let delay = self.backoff * 2u32.pow(attempt - 1);
                tracing::warn!(url, attempt, ?delay, "Canvas busy; retrying");
                tokio::time::sleep(delay).await;
                continue;
            }
            return check(url, result?).await;
        }
    }

    // ----- writes (used only by publishing, which dry-runs unless confirmed)
    // -----

    /// Creates a rubric attached to an assignment for grading. `form` holds
    /// Canvas's indexed form fields (`rubric[criteria][0][points]`, …).
    pub async fn create_rubric(
        &self,
        course_id: u64,
        form: &[(String, String)],
    ) -> Result<Rubric, CanvasError> {
        let path = format!("courses/{course_id}/rubrics");
        let url = self.endpoint(&path)?;
        let response = self
            .request(Write::PostForm(form), url.as_str(), &[])
            .await?;
        let value: serde_json::Value = decode(&path, response).await?;
        rubric_from(&path, value)
    }

    pub async fn rubric(&self, course_id: u64, rubric_id: u64) -> Result<Rubric, CanvasError> {
        let path = format!("courses/{course_id}/rubrics/{rubric_id}");
        let url = self.endpoint(&path)?;
        let response = self.send(url.as_str(), &[]).await?;
        let value: serde_json::Value = decode(&path, response).await?;
        rubric_from(&path, value)
    }

    /// Submissions with their current rubric assessments (for verification).
    pub async fn submissions_with_assessments(
        &self,
        course_id: u64,
        assignment_id: u64,
    ) -> Result<Vec<Submission>, CanvasError> {
        self.get_all(
            &format!("courses/{course_id}/assignments/{assignment_id}/submissions"),
            &[("include[]", "user"), ("include[]", "rubric_assessment")],
        )
        .await
    }

    /// Rewrites a rubric's title and criteria. On a rubric attached to more
    /// than one assignment Canvas copies it for the association named in the
    /// form; the rubric returned is the one now attached. Never retried.
    pub async fn update_rubric(
        &self,
        course_id: u64,
        rubric_id: u64,
        form: &[(String, String)],
    ) -> Result<Rubric, CanvasError> {
        let path = format!("courses/{course_id}/rubrics/{rubric_id}");
        let url = self.endpoint(&path)?;
        let response = self
            .request(Write::PutForm(form), url.as_str(), &[])
            .await?;
        let value: serde_json::Value = decode(&path, response).await?;
        rubric_from(&path, value)
    }

    /// Sets an assignment's points possible (to undo a change Canvas made on
    /// its own).
    pub async fn set_points_possible(
        &self,
        course_id: u64,
        assignment_id: u64,
        points: f64,
    ) -> Result<(), CanvasError> {
        let url = self.endpoint(&format!("courses/{course_id}/assignments/{assignment_id}"))?;
        let body = serde_json::json!({"assignment": {"points_possible": points}});
        self.request(Write::PutJson(&body), url.as_str(), &[])
            .await?;
        Ok(())
    }

    /// Attaches an existing rubric to another assignment, for grading. Never
    /// retried, like every POST.
    pub async fn associate_rubric(
        &self,
        course_id: u64,
        rubric_id: u64,
        assignment_id: u64,
    ) -> Result<(), CanvasError> {
        let url = self.endpoint(&format!("courses/{course_id}/rubric_associations"))?;
        let form = [
            (
                "rubric_association[rubric_id]".to_owned(),
                rubric_id.to_string(),
            ),
            (
                "rubric_association[association_id]".to_owned(),
                assignment_id.to_string(),
            ),
            (
                "rubric_association[association_type]".to_owned(),
                "Assignment".to_owned(),
            ),
            // Must be the string "1": Canvas compares the parameter to 1.
            (
                "rubric_association[use_for_grading]".to_owned(),
                "1".to_owned(),
            ),
            (
                "rubric_association[purpose]".to_owned(),
                "grading".to_owned(),
            ),
        ];
        self.request(Write::PostForm(&form), url.as_str(), &[])
            .await?;
        Ok(())
    }

    /// A classic quiz's questions (those listed with it; bank questions are
    /// not).
    pub async fn quiz_questions(
        &self,
        course_id: u64,
        quiz_id: u64,
    ) -> Result<Vec<crate::quiz_api::QuizQuestion>, CanvasError> {
        self.get_all(
            &format!("courses/{course_id}/quizzes/{quiz_id}/questions"),
            &[],
        )
        .await
    }

    /// Every submission with all its attempts (a classic quiz's answers are
    /// in each attempt's `submission_data`).
    pub async fn submission_histories(
        &self,
        course_id: u64,
        assignment_id: u64,
    ) -> Result<Vec<crate::quiz_api::HistoryOf>, CanvasError> {
        self.get_all(
            &format!("courses/{course_id}/assignments/{assignment_id}/submissions"),
            &[("include[]", "submission_history"), ("include[]", "user")],
        )
        .await
    }

    /// A classic quiz's submissions: each student's latest attempt.
    pub async fn quiz_submissions(
        &self,
        course_id: u64,
        quiz_id: u64,
    ) -> Result<Vec<QuizSubmission>, CanvasError> {
        #[derive(serde::Deserialize)]
        struct Page {
            quiz_submissions: Vec<QuizSubmission>,
        }
        let path = format!("courses/{course_id}/quizzes/{quiz_id}/submissions");
        let mut url = Some(self.endpoint(&path)?.to_string());
        let mut first = true;
        let mut out = Vec::new();
        while let Some(current) = url.take() {
            let params: &[(&str, &str)] = if first {
                &[("per_page", PER_PAGE)]
            } else {
                &[]
            };
            first = false;
            let response = self.send(&current, params).await?;
            url = next_link(response.headers());
            let page: Page = decode(&path, response).await?;
            out.extend(page.quiz_submissions);
        }
        Ok(out)
    }

    /// Scores questions of one classic quiz attempt, each with an optional
    /// comment. Canvas recomputes the attempt's total (and the grade) from
    /// every question's score.
    pub async fn score_quiz_questions(
        &self,
        course_id: u64,
        quiz_id: u64,
        submission: &QuizSubmission,
        questions: &std::collections::BTreeMap<String, QuestionScore>,
    ) -> Result<(), CanvasError> {
        let path = format!(
            "courses/{course_id}/quizzes/{quiz_id}/submissions/{}",
            submission.id
        );
        let url = self.endpoint(&path)?;
        let body = serde_json::json!({"quiz_submissions": [{
            "attempt": submission.attempt.unwrap_or(1),
            "questions": questions,
        }]});
        self.request(Write::PutJson(&body), url.as_str(), &[])
            .await?;
        Ok(())
    }

    /// Runs a GraphQL mutation; Canvas reports its failures in the body.
    async fn graphql(
        &self,
        query: &str,
        variables: serde_json::Value,
        field: &str,
    ) -> Result<serde_json::Value, CanvasError> {
        let mut url = self.api.clone();
        url.set_path("/api/graphql");
        let body = serde_json::json!({"query": query, "variables": variables});
        let response = self
            .request(Write::PostJson(&body), url.as_str(), &[])
            .await?;
        let value: serde_json::Value = response.json().await.map_err(|e| CanvasError::Decode {
            path: "/api/graphql".to_owned(),
            message: e.to_string(),
        })?;
        let messages = |errors: Option<&serde_json::Value>| {
            errors
                .and_then(serde_json::Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|e| e.get("message").and_then(serde_json::Value::as_str))
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|m| !m.is_empty())
        };
        let result = value.pointer(&format!("/data/{field}"));
        let failure = messages(value.get("errors"))
            .or_else(|| messages(result.and_then(|r| r.get("errors"))));
        match (failure, result) {
            (None, Some(result)) if !result.is_null() => Ok(result.clone()),
            (failure, _) => Err(CanvasError::Http {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                path: format!("/api/graphql ({field})"),
                message: failure.unwrap_or_else(|| "no result".to_owned()),
            }),
        }
    }

    /// Sets whether an assignment's grades wait for someone to post them
    /// (`true`) or reach students as soon as they are entered.
    pub async fn set_post_manually(
        &self,
        assignment_id: u64,
        manual: bool,
    ) -> Result<(), CanvasError> {
        self.graphql(
            "mutation($id: ID!, $manual: Boolean!) { setAssignmentPostPolicy(input: \
             {assignmentId: $id, postManually: $manual}) { postPolicy { postManually } \
             errors { message } } }",
            serde_json::json!({"id": assignment_id.to_string(), "manual": manual}),
            "setAssignmentPostPolicy",
        )
        .await?;
        Ok(())
    }

    /// Releases an assignment's entered grades to its students (only those
    /// graded). Canvas finishes the release in the background.
    pub async fn post_grades(&self, assignment_id: u64) -> Result<(), CanvasError> {
        self.graphql(
            "mutation($id: ID!) { postAssignmentGrades(input: {assignmentId: $id, \
             gradedOnly: true}) { progress { state } errors { message } } }",
            serde_json::json!({"id": assignment_id.to_string()}),
            "postAssignmentGrades",
        )
        .await?;
        Ok(())
    }

    /// Hides an assignment's posted grades from its students again.
    pub async fn hide_grades(&self, assignment_id: u64) -> Result<(), CanvasError> {
        self.graphql(
            "mutation($id: ID!) { hideAssignmentGrades(input: {assignmentId: $id}) \
             { progress { state } errors { message } } }",
            serde_json::json!({"id": assignment_id.to_string()}),
            "hideAssignmentGrades",
        )
        .await?;
        Ok(())
    }

    /// Updates one student's submission (grade, rubric assessment, or status).
    pub async fn update_submission_json(
        &self,
        course_id: u64,
        assignment_id: u64,
        user_id: u64,
        body: &serde_json::Value,
    ) -> Result<(), CanvasError> {
        let path = format!("courses/{course_id}/assignments/{assignment_id}/submissions/{user_id}");
        let url = self.endpoint(&path)?;
        self.request(Write::PutJson(body), url.as_str(), &[])
            .await?;
        Ok(())
    }

    /// Sets one student's late, missing, extended, or excused status.
    pub async fn update_submission(
        &self,
        course_id: u64,
        assignment_id: u64,
        user_id: u64,
        params: &SubmissionParams,
    ) -> Result<(), CanvasError> {
        self.update_submission_json(course_id, assignment_id, user_id, &params.body())
            .await
    }
}

/// A rubric from a create or update reply. Canvas wraps it as
/// `{"rubric": …, "rubric_association": …}`, and an update's rubric carries
/// its criteria twice (`data` and `criteria`); `data` is the one read.
fn rubric_from(path: &str, value: serde_json::Value) -> Result<Rubric, CanvasError> {
    let mut rubric = value.get("rubric").cloned().unwrap_or(value);
    if let Some(fields) = rubric.as_object_mut()
        && fields.contains_key("data")
    {
        fields.remove("criteria");
    }
    serde_json::from_value(rubric).map_err(|e| CanvasError::Decode {
        path: path.to_owned(),
        message: e.to_string(),
    })
}

/// The body of a request.
enum Write<'a> {
    None,
    PostForm(&'a [(String, String)]),
    PostJson(&'a serde_json::Value),
    PutForm(&'a [(String, String)]),
    PutJson(&'a serde_json::Value),
}

fn is_retryable(response: &Response) -> bool {
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        return true;
    }
    // Canvas signals throttling with 403 and an exhausted rate-limit budget.
    status == StatusCode::FORBIDDEN
        && response
            .headers()
            .get("x-rate-limit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok())
            .is_some_and(|remaining| remaining <= 0.0)
}

async fn check(url: &str, response: Response) -> Result<Response, CanvasError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let path = Url::parse(url).map_or_else(|_| url.to_owned(), |u| u.path().to_owned());
    let body = response.text().await.unwrap_or_default();
    let message = canvas_message(&body).unwrap_or_else(|| body.chars().take(200).collect());
    Err(match status {
        StatusCode::UNAUTHORIZED => CanvasError::Unauthorized,
        StatusCode::FORBIDDEN => CanvasError::Forbidden(path),
        StatusCode::NOT_FOUND => CanvasError::NotFound(path),
        _ => CanvasError::Http {
            status,
            path,
            message,
        },
    })
}

/// Canvas errors look like `{"errors":[{"message":"…"}]}`.
fn canvas_message(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let messages: Vec<&str> = value
        .get("errors")?
        .as_array()?
        .iter()
        .filter_map(|e| e.get("message")?.as_str())
        .collect();
    (!messages.is_empty()).then(|| messages.join("; "))
}

async fn decode<T: DeserializeOwned>(path: &str, response: Response) -> Result<T, CanvasError> {
    let bytes = response.bytes().await?;
    serde_json::from_slice(&bytes).map_err(|e| CanvasError::Decode {
        path: path.to_owned(),
        message: e.to_string(),
    })
}

/// Extracts the `rel="next"` URL from a `Link` header.
fn next_link(headers: &header::HeaderMap) -> Option<String> {
    let link = headers.get(header::LINK)?.to_str().ok()?;
    link.split(',').find_map(|part| {
        let (target, params) = part.split_once(';')?;
        let is_next = params
            .split(';')
            .any(|p| p.trim().replace(' ', "") == "rel=\"next\"");
        is_next.then(|| {
            target
                .trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_owned()
        })
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param},
    };

    use super::*;

    fn client(server: &MockServer) -> CanvasClient {
        CanvasClient::new(&server.uri(), "tok")
            .unwrap()
            .with_backoff(Duration::from_millis(1))
    }

    #[tokio::test]
    async fn grade_visibility_changes_go_through_graphql_and_report_failures() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .and(wiremock::matchers::body_partial_json(
                json!({"variables": {"id": "7", "manual": true}}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
                "setAssignmentPostPolicy": {"postPolicy": {"postManually": true}, "errors": null}
            }})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .and(wiremock::matchers::body_partial_json(
                json!({"variables": {"id": "8"}}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
                "postAssignmentGrades": {"progress": null,
                    "errors": [{"attribute": "assignmentId", "message": "not found"}]}
            }})))
            .mount(&server)
            .await;
        let c = client(&server);
        c.set_post_manually(7, true).await.unwrap();
        let err = c.post_grades(8).await.unwrap_err().to_string();
        assert!(err.contains("not found"), "{err}");
    }

    #[test]
    fn base_url_is_normalized() {
        let c = CanvasClient::new("school.instructure.com/courses/12?x=1", "t").unwrap();
        assert_eq!(c.api.as_str(), "https://school.instructure.com/api/v1/");
        assert_eq!(c.site(), "https://school.instructure.com/");
        assert!(CanvasClient::new("not a url", "t").is_err());
        assert!(CanvasClient::new("ftp://x.edu", "t").is_err());
    }

    #[test]
    fn link_header_parsing() {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::LINK,
            "<https://x/api/v1/courses?page=1>; rel=\"current\",\
             <https://x/api/v1/courses?page=2&per_page=100>; rel=\"next\""
                .parse()
                .unwrap(),
        );
        assert_eq!(
            next_link(&headers).as_deref(),
            Some("https://x/api/v1/courses?page=2&per_page=100")
        );
        headers.insert(header::LINK, "<https://x/a>; rel=\"last\"".parse().unwrap());
        assert_eq!(next_link(&headers), None);
    }

    #[tokio::test]
    async fn pagination_follows_next_links_with_auth() {
        let server = MockServer::start().await;
        let page2 = format!("{}/api/v1/courses?page=2&per_page=100", server.uri());
        Mock::given(method("GET"))
            .and(path("/api/v1/courses"))
            .and(query_param("enrollment_state", "active"))
            .and(header("authorization", "Bearer tok"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("link", format!("<{page2}>; rel=\"next\"").as_str())
                    .set_body_json(serde_json::json!([{"id": 1, "name": "A"}])),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([{"id": 2}])))
            .mount(&server)
            .await;
        let courses = client(&server).courses().await.unwrap();
        let ids: Vec<_> = courses.iter().map(|c| c.id).collect();
        assert_eq!(ids, [1, 2]);
    }

    #[tokio::test]
    async fn discussions_leave_out_announcements_and_read_group_copies() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/discussion_topics"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": 5, "title": "Week 1", "assignment_id": 50},
                {"id": 6, "title": "News", "is_announcement": true},
                {"id": 7, "title": "Open forum"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/groups/30/discussion_topics/8/view"))
            .and(query_param("include_new_entries", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "participants": [], "view": [{"id": 1, "user_id": 2, "message": "hi"}]
            })))
            .mount(&server)
            .await;
        let c = client(&server);
        let topics = c.discussion_topics(1).await.unwrap();
        let ids: Vec<_> = topics.iter().map(|t| (t.id, t.is_graded())).collect();
        assert_eq!(ids, [(5, true), (7, false)]);
        let child = GroupTopicChild {
            id: 8,
            group_id: 30,
        };
        let view = c.discussion_view(1, 5, Some(child)).await.unwrap();
        assert_eq!(view.entries().len(), 1);
    }

    #[tokio::test]
    async fn unauthorized_is_friendly() {
        let server = MockServer::start().await;
        Mock::given(path("/api/v1/users/self"))
            .respond_with(ResponseTemplate::new(401).set_body_json(
                serde_json::json!({"errors": [{"message": "Invalid access token."}]}),
            ))
            .mount(&server)
            .await;
        let err = client(&server).profile().await.unwrap_err();
        assert!(matches!(err, CanvasError::Unauthorized));
        assert!(err.to_string().contains("access token"));
    }

    #[tokio::test]
    async fn rate_limits_and_server_errors_are_retried() {
        let server = MockServer::start().await;
        Mock::given(path("/api/v1/users/self"))
            .respond_with(ResponseTemplate::new(403).insert_header("x-rate-limit-remaining", "0.0"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(path("/api/v1/users/self"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(path("/api/v1/users/self"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"id": 7, "name": "TA"})),
            )
            .mount(&server)
            .await;
        let me = client(&server).profile().await.unwrap();
        assert_eq!(me.name, "TA");
    }

    #[tokio::test]
    async fn plain_forbidden_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(path("/api/v1/courses/1/assignments/2"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        let err = client(&server).assignment(1, 2).await.unwrap_err();
        assert!(matches!(err, CanvasError::Forbidden(_)), "{err}");
    }

    #[tokio::test]
    async fn rubric_creation_is_never_retried() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/courses/1/rubrics"))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&server)
            .await;
        let form = vec![("rubric[title]".to_owned(), "T".to_owned())];
        assert!(client(&server).create_rubric(1, &form).await.is_err());
    }

    #[tokio::test]
    async fn download_is_atomic() {
        let server = MockServer::start().await;
        Mock::given(path("/files/1"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"hello".to_vec()))
            .mount(&server)
            .await;
        Mock::given(path("/files/missing"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a/b.txt");
        let c = client(&server);
        let n = c
            .download(&format!("{}/files/1", server.uri()), &dest)
            .await
            .unwrap();
        assert_eq!(n, 5);
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
        let missing = dir.path().join("a/m.txt");
        assert!(
            c.download(&format!("{}/files/missing", server.uri()), &missing)
                .await
                .is_err()
        );
        assert!(!missing.exists());
        assert!(!missing.with_extension("part~").exists());
    }

    #[tokio::test]
    async fn submission_status_sends_only_what_canvas_accepts() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v1/courses/1/assignments/2/submissions/10"))
            .and(header("authorization", "Bearer tok"))
            .and(body_json(json!({
                "submission": {"late_policy_status": "late", "seconds_late_override": 7200}
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user_id": 10})))
            .expect(1)
            .mount(&server)
            .await;
        let params = SubmissionParams::new().status("late").seconds_late(7200);
        client(&server)
            .update_submission(1, 2, 10, &params)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn canvas_rejection_keeps_its_message() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v1/courses/1/assignments/2/submissions/10"))
            .respond_with(ResponseTemplate::new(422).set_body_json(json!({
                "errors": [{"message": "Extended submission status requires the feature to be enabled"}]
            })))
            .mount(&server)
            .await;
        let err = client(&server)
            .update_submission(1, 2, 10, &SubmissionParams::new().status("extended"))
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("Extended submission status requires the feature to be enabled"),
            "{err}"
        );
    }
}
