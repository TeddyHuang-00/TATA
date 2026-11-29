//! Builds a demo workspace with made-up students, submissions, and grades,
//! for screenshots and trying TATA without a Canvas course.
//!
//! ```sh
//! cargo run -p tata-migrate --example demo_workspace -- /tmp/tata-demo
//! TATA_WORKSPACE=/tmp/tata-demo tata similarity 10001/20003 --check
//! TATA_WORKSPACE=/tmp/tata-demo tata-gui 10001/20003
//! ```
//!
//! Everything here is invented. It writes a TATA v1 data folder and moves it
//! in with `tata migrate`, so the grades arrive already "graded".

use std::{error::Error, fmt::Write as _, path::Path};

use serde_json::json;
use tata_core::rubric::Rubric;

const COURSE: u64 = 10001;
const ESSAY: u64 = 20002;
const LAB: u64 = 20003;

const STUDENTS: [(&str, &str); 24] = [
    ("Chen", "Avery"),
    ("Patel", "Noah"),
    ("Rodriguez", "Mia"),
    ("O'Connor", "Liam"),
    ("Rossi", "Sofia"),
    ("Kim", "Ethan"),
    ("Ahmed", "Zara"),
    ("Müller", "Lucas"),
    ("Sato", "Hana"),
    ("Garcia", "Mateo"),
    ("Dubois", "Chloe"),
    ("Mehta", "Arjun"),
    ("Okafor", "Grace"),
    ("Walsh", "Owen"),
    ("Novak", "Lena"),
    ("Nakamura", "Kai"),
    ("Brown", "Isla"),
    ("Alvarez", "Diego"),
    ("Singh", "Maya"),
    ("Weber", "Felix"),
    ("Lindqvist", "Nora"),
    ("Kumar", "Ravi"),
    ("Johansson", "Emma"),
    ("Martin", "Theo"),
];

const LAB_RUBRIC: &str = r#"[[criterion]]
name = "BFS finds the goal"
desc = "Breadth-first search returns a path from the start to the goal on the given maze. Correct: the path exists and is shortest in steps. Incorrect: no path, or the search never terminates."
pts = 30
rating = "binary"

[[criterion]]
name = "A* with an admissible heuristic"
desc = "A* uses a heuristic that never overestimates (e.g. Manhattan distance on a grid). Correct: admissible heuristic and correct priority. Partial: works, but the heuristic can overestimate or ties are mishandled. Incorrect: no A*, or it is plain BFS."
pts = 30
rating = "ternary"

[[criterion]]
name = "Reports path and cost"
desc = "Prints the path found and its total cost for both searches. Partial: one of the two is missing."
pts = 20
rating = "ternary"

[[criterion]]
name = "Readable code"
desc = "Functions are named for what they do and the search loop is easy to follow. Partial: works but is hard to follow (one long function, unclear names)."
pts = 20
rating = "ternary"
grading = "half up"
"#;

const ESSAY_RUBRIC: &str = r#"[[criterion]]
name = "A task for explicit rules"
desc = "Gives a concrete task where hand-written rules work well and says why. Partial: a task without a reason."
pts = 30
rating = "ternary"

[[criterion]]
name = "A task for learning from data"
desc = "Gives a concrete task where learning from examples works better and says why. Partial: a task without a reason."
pts = 30
rating = "ternary"

[[criterion]]
name = "Why rules fall short there"
desc = "Explains what makes the second task hard to cover with rules (variety of inputs, subtle patterns, change over time). Partial: a generic statement not tied to the task."
pts = 40
rating = "ternary"
"#;

/// A helper only this student wrote, so their files differ beyond the
/// shared skeleton.
fn own_helper(index: usize) -> String {
    let words = [
        "trail", "route", "steps", "track", "way", "hops", "line", "walk",
    ];
    let w = words[index % words.len()];
    let pad = index % 5 + 1;
    format!(
        "def show_{w}_{index}(maze, {w}):\n    # draw the {w} with dots, {pad} space(s) wide\n    \
         grid = [list(row) for row in maze]\n    for r, c in {w}[1:-1]:\n        \
         grid[r][c] = \"*\"\n    for row in grid:\n        print(\"{sep}\".join(row))\n    \
         return len({w}) * {pad} + {index}\n",
        sep = " ".repeat(pad),
    )
}

/// The program the two copying students share: a class-based agent, unlike
/// anyone else's.
const SHARED_PROGRAM: &str = r##"# Lab 3: search agents
import heapq
from collections import deque


class MazeAgent:
    """Searches a grid maze; walls are '#'."""

    moves = {"down": (1, 0), "up": (-1, 0), "right": (0, 1), "left": (0, -1)}

    def __init__(self, rows):
        self.rows = rows
        self.height, self.width = len(rows), len(rows[0])
        self.explored = 0

    def open_cells_around(self, here):
        for name, (dr, dc) in self.moves.items():
            r, c = here[0] + dr, here[1] + dc
            if 0 <= r < self.height and 0 <= c < self.width and self.rows[r][c] != "#":
                yield name, (r, c)

    def breadth_first(self, start, goal):
        queue, parent = deque([start]), {start: None}
        while queue:
            here = queue.popleft()
            self.explored += 1
            if here == goal:
                return self.walk_back(parent, goal)
            for _, there in self.open_cells_around(here):
                if there not in parent:
                    parent[there] = here
                    queue.append(there)
        return []

    def a_star(self, start, goal):
        guess = lambda cell: abs(cell[0] - goal[0]) + abs(cell[1] - goal[1])
        heap, parent, spent = [(guess(start), 0, start)], {start: None}, {start: 0}
        while heap:
            _, cost, here = heapq.heappop(heap)
            self.explored += 1
            if here == goal:
                return self.walk_back(parent, goal), cost
            for _, there in self.open_cells_around(here):
                if cost + 1 < spent.get(there, float("inf")):
                    spent[there], parent[there] = cost + 1, here
                    heapq.heappush(heap, (cost + 1 + guess(there), cost + 1, there))
        return [], float("inf")

    @staticmethod
    def walk_back(parent, cell):
        trail = []
        while cell is not None:
            trail.insert(0, cell)
            cell = parent[cell]
        return trail


if __name__ == "__main__":
    agent = MazeAgent(["S.#.....", ".##.###.", "......#.", ".####.#G"])
    route = agent.breadth_first((0, 0), (3, 7))
    best, cost = agent.a_star((0, 0), (3, 7))
    print(f"BFS: {route} ({len(route) - 1} steps), explored {agent.explored}")
    print(f"A*: {best} (cost {cost})")
"##;

const PROMPT: &str = "You are a careful, encouraging teaching assistant. Grade each \
criterion against the rubric only, quote the student's work when you explain a deduction, \
and keep feedback short and specific.";

/// A tiny deterministic generator, so the demo is the same every time.
struct Lcg(u64);

impl Lcg {
    const fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    /// `true` with probability `percent`/100.
    const fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

fn put(path: &Path, text: &str) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

fn lab_code(first: &str, extra: &str, heuristic_ok: bool, reports: bool, tidy: bool) -> String {
    let heuristic = if heuristic_ok {
        "abs(a[0] - b[0]) + abs(a[1] - b[1])  # Manhattan: never overestimates"
    } else {
        "2 * (abs(a[0] - b[0]) + abs(a[1] - b[1]))  # faster, I think"
    };
    let report = if reports {
        "    print(\"BFS path:\", bfs_path, \"cost:\", len(bfs_path) - 1)\n    print(\"A* path:\", astar_path, \"cost:\", cost)\n"
    } else {
        "    print(astar_path)\n"
    };
    let name = if tidy { "neighbors" } else { "f2" };
    format!(
        r##"# Lab 3: search agents ({first})
from collections import deque
import heapq

MAZE = [
    "S.#.....",
    ".##.###.",
    "......#.",
    ".####.#G",
]


def {name}(maze, cell):
    r, c = cell
    for dr, dc in ((1, 0), (-1, 0), (0, 1), (0, -1)):
        nr, nc = r + dr, c + dc
        if 0 <= nr < len(maze) and 0 <= nc < len(maze[0]) and maze[nr][nc] != "#":
            yield (nr, nc)


def bfs(maze, start, goal):
    frontier = deque([start])
    came_from = {{start: None}}
    while frontier:
        cell = frontier.popleft()
        if cell == goal:
            break
        for nxt in {name}(maze, cell):
            if nxt not in came_from:
                came_from[nxt] = cell
                frontier.append(nxt)
    return rebuild(came_from, goal)


def heuristic(a, b):
    return {heuristic}


def astar(maze, start, goal):
    frontier = [(0, start)]
    came_from, cost = {{start: None}}, {{start: 0}}
    while frontier:
        _, cell = heapq.heappop(frontier)
        if cell == goal:
            break
        for nxt in {name}(maze, cell):
            new_cost = cost[cell] + 1
            if nxt not in cost or new_cost < cost[nxt]:
                cost[nxt] = new_cost
                heapq.heappush(frontier, (new_cost + heuristic(nxt, goal), nxt))
                came_from[nxt] = cell
    return rebuild(came_from, goal), cost[goal]


{extra}

def rebuild(came_from, goal):
    path, cell = [], goal
    while cell is not None:
        path.append(cell)
        cell = came_from[cell]
    return path[::-1]


if __name__ == "__main__":
    bfs_path = bfs(MAZE, (0, 0), (3, 7))
    astar_path, cost = astar(MAZE, (0, 0), (3, 7))
{report}"##
    )
}

fn essay(first: &str, variant: u64) -> String {
    let rules = [
        "checking whether a password has at least 12 characters, a digit, and a symbol",
        "computing shipping fees from weight and distance tables",
        "routing support tickets by the product named in the subject line",
    ][usize::try_from(variant % 3).unwrap_or(0)];
    let learned = [
        "flagging fraudulent card transactions",
        "recognizing handwritten digits on forms",
        "recommending songs someone will enjoy",
    ][usize::try_from(variant % 3).unwrap_or(0)];
    format!(
        "# Reflection 2: rules vs. learning\n\n*{first}*\n\n\
         **Rules.** A good task for explicit rules is {rules}. The conditions are few, \
         stable, and easy to write down, so a rule is exact and easy to check.\n\n\
         **Learning.** A task that calls for learning from data is {learned}. There are \
         countless combinations of signals, and the patterns shift over time.\n\n\
         **Why rules fall short.** Writing a rule for every case would never end: new \
         cases keep appearing, and the signals interact in ways that are hard to put \
         into words. A model trained on many labeled examples can pick up those \
         patterns and be retrained as they change.\n"
    )
}

/// Feedback per criterion slug and rating, as a model might write it.
fn feedback(slug: &str, rating: &str) -> &'static str {
    match (slug, rating) {
        (_, "correct") => "Meets the criterion. Nicely done.",
        ("a_with_an_admissible_heuristic", _) => {
            "Your heuristic doubles the Manhattan distance, so it can overestimate the remaining \
             cost and A* may miss the cheapest path. Drop the factor of 2."
        }
        ("reports_path_and_cost", _) => {
            "Only the A* path is printed. Print the BFS path too, and both costs."
        }
        ("readable_code", _) => {
            "The search works, but `f2` does not say what it returns; `neighbors` would."
        }
        ("bfs_finds_the_goal", _) => "BFS does not reach the goal on the given maze.",
        ("why_rules_fall_short_there", _) => {
            "Tie the difficulty to your own example: which inputs would a rule miss?"
        }
        _ => "Give a concrete task and say why it fits.",
    }
}

/// One assignment's config, instructions, submissions, and v1 grades.
fn write_assignment(
    course: &Path,
    assignment: u64,
    rubric_file: &str,
    text: &str,
    rng: &mut Lcg,
) -> Result<(), Box<dyn Error>> {
    let dir = course.join(assignment.to_string());
    put(
        &dir.join("config.toml"),
        &format!(
            "[grading]\nrubric = \"{rubric_file}\"\nsystem_prompt = [\"prompt/system.md\"]\nprovider = \"ollama\"\nmax_parallel_tasks = 2\n"
        ),
    )?;
    put(&dir.join("assignment.md"), text)?;
    let rubric: Rubric = if assignment == LAB {
        LAB_RUBRIC.parse()?
    } else {
        ESSAY_RUBRIC.parse()?
    };
    for (i, (_, first)) in STUDENTS.iter().enumerate() {
        let student = 50001 + i as u64;
        // Two students never submitted the essay.
        if assignment == ESSAY && matches!(i, 7 | 19) {
            continue;
        }
        let mut ratings = Vec::new();
        for c in &rubric.criteria {
            let top = c.rating.levels().len() - 1;
            let level = if rng.chance(78) {
                top
            } else if top > 1 && rng.chance(80) {
                top - 1
            } else {
                0
            };
            ratings.push((c.slug()?, c.rating.levels()[level].label));
        }
        let late = rng.chance(8);
        let name = if late {
            format!("{student}_LATE_0")
        } else {
            student.to_string()
        };
        if assignment == LAB {
            // Students 4 and 11 hand in the same file.
            let source = if i == 10 { 3 } else { i };
            let ok = |slug: &str| ratings.iter().any(|(s, r)| s == slug && *r == "correct");
            let extra = own_helper(i);
            let code = if source == 3 {
                SHARED_PROGRAM.to_owned()
            } else {
                lab_code(
                    STUDENTS[source].1,
                    &extra,
                    ok("a_with_an_admissible_heuristic"),
                    ok("reports_path_and_cost"),
                    ok("readable_code"),
                )
            };
            put(&dir.join(format!("raw/{name}.py")), &code)?;
        } else {
            put(
                &dir.join(format!("raw/{name}.md")),
                &essay(first, rng.next()),
            )?;
        }
        let grade: serde_json::Map<String, serde_json::Value> = ratings
            .iter()
            .map(|(slug, rating)| {
                (
                    slug.clone(),
                    json!({
                        "rating": rating,
                        "feedback": feedback(slug, rating),
                        "chain_of_thought": "Compared the submission with the criterion and the reference behavior.",
                    }),
                )
            })
            .collect();
        put(
            &dir.join(format!("graded/{name}.json")),
            &serde_json::to_string_pretty(&grade)?,
        )?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let out = std::env::args()
        .nth(1)
        .ok_or("usage: demo_workspace <new workspace folder>")?;
    let out = Path::new(&out);
    if out.exists() {
        return Err(format!("{} already exists; pick a new folder", out.display()).into());
    }
    let v1 = std::env::temp_dir().join(format!("tata-demo-v1-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&v1);
    let mut rng = Lcg(5153);

    put(&v1.join("rubrics/search-lab.toml"), LAB_RUBRIC)?;
    put(&v1.join("rubrics/reflection.toml"), ESSAY_RUBRIC)?;
    put(&v1.join("prompt/system.md"), PROMPT)?;
    put(
        &v1.join("providers/ollama.toml"),
        "base_url = \"http://localhost:11434/v1\"\nmodel = \"qwen3:14b\"\nmode = \"json_schema\"\ntemperature = 0.0\n",
    )?;
    put(
        &v1.join("alias.toml"),
        &format!("[course]\n{COURSE} = \"202610-Spring 2026-CS-1010-001:CS-1010-002_Combined\"\n"),
    )?;
    let mut aliases = String::from("[assignment]\n");
    let _ = writeln!(aliases, "{ESSAY} = \"Reflection 2 · Rules vs. Learning\"");
    let _ = writeln!(aliases, "{LAB} = \"Lab 3 · Search Agents\"\n[student]");
    for (i, (last, first)) in STUDENTS.iter().enumerate() {
        let _ = writeln!(aliases, "{} = \"{last}, {first}\"", 50001 + i);
    }
    let course = v1.join(COURSE.to_string());
    put(&course.join("alias.toml"), &aliases)?;

    for (assignment, rubric_file, text) in [
        (
            LAB,
            "rubrics/search-lab.toml",
            "# Lab 3 · Search Agents\n\nImplement breadth-first search and A* on the maze \
             below, then print each path and its cost.",
        ),
        (
            ESSAY,
            "rubrics/reflection.toml",
            "# Reflection 2 · Rules vs. Learning\n\nDescribe one task suited to explicit \
             rules and one suited to learning from data, and explain why rules fall short \
             for the second.",
        ),
    ] {
        write_assignment(&course, assignment, rubric_file, text, &mut rng)?;
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let report = runtime.block_on(tata_migrate::migrate(&v1, out, false, &|line| {
        eprintln!("{line}");
    }))?;
    let _ = std::fs::remove_dir_all(&v1);
    eprintln!(
        "Demo workspace ready at {} ({} course).",
        out.display(),
        report.courses.len()
    );
    Ok(())
}
