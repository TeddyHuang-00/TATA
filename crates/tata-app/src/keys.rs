//! Keyboard shortcuts, close to the v1 terminal app's. Letter keys work
//! only while no text field has focus, so typing never triggers them.
//! [`SHORTCUTS`] lists them for the `?` overlay.

// The macro derives `PartialEq` only.
#![allow(clippy::derive_partial_eq_without_eq)]

use gpui_kit::{App, KeyBinding, actions};

actions!(
    tata,
    [
        Back,
        Reload,
        Import,
        Rename,
        OpenSettings,
        OpenLibrary,
        ShowShortcuts,
        OpenPalette,
        ToggleSidebar,
        NextAssignment,
        PreviousAssignment,
        RunAll,
        Fetch,
        Convert,
        Grade,
        Score,
        CancelRun,
        StudentsTab,
        SimilarityTab,
        PublishTab,
        SettingsTab,
        NextStudent,
        PreviousStudent,
        FindStudent,
        MarkReviewed,
    ]
);

/// The shell's key context.
pub const CONTEXT: &str = "Tata";
/// A focused text field's context.
pub const FIELD: &str = "ElyInput";
/// Outside text fields.
const BARE: &str = "Tata && !ElyInput";
/// Cmd on macOS, Ctrl elsewhere (`KeyBinding::new` has no `secondary-`).
#[cfg(target_os = "macos")]
macro_rules! sec {
    ($key:literal) => {
        concat!("cmd-", $key)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! sec {
    ($key:literal) => {
        concat!("ctrl-", $key)
    };
}

/// Groups of (keys, what they do), as the overlay shows them.
pub const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Anywhere",
        &[
            ("?", "Show these shortcuts"),
            ("Ctrl+K", "Find any command"),
            ("Esc / Backspace", "Back up one level"),
            (",", "Settings"),
            ("L", "Library"),
            ("C", "Import assignments from Canvas"),
            ("R", "Reload the workspace"),
            ("A / F2", "Rename the open course or assignment"),
            ("J / K, Alt+↓ / Alt+↑", "Next or previous assignment"),
            ("Ctrl+B", "Show or hide the sidebar"),
        ],
    ),
    (
        "Assignment",
        &[
            ("Ctrl+Enter", "Run all stages"),
            ("F / P / G / S", "Fetch, convert, grade, or score"),
            ("X", "Cancel the run"),
            ("/", "Find a student"),
            ("1 – 4", "Students, similarity, publish, settings"),
            ("1 – 3 (course page)", "Assignments, integrity, settings"),
        ],
    ),
    (
        "Reviewing a student",
        &[
            ("→ / ], ← / [", "Next or previous student"),
            ("M", "Mark as reviewed, or not"),
        ],
    ),
];

pub fn bind(cx: &mut App) {
    let bare = Some(BARE);
    let any = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("?", ShowShortcuts, bare),
        KeyBinding::new(sec!("k"), OpenPalette, any),
        KeyBinding::new("shift-/", ShowShortcuts, bare),
        KeyBinding::new("escape", Back, any),
        KeyBinding::new("backspace", Back, bare),
        KeyBinding::new(",", OpenSettings, bare),
        KeyBinding::new(sec!(","), OpenSettings, any),
        KeyBinding::new("l", OpenLibrary, bare),
        KeyBinding::new("c", Import, bare),
        KeyBinding::new("r", Reload, bare),
        KeyBinding::new("a", Rename, bare),
        KeyBinding::new("f2", Rename, any),
        KeyBinding::new("j", NextAssignment, bare),
        KeyBinding::new("k", PreviousAssignment, bare),
        KeyBinding::new("alt-down", NextAssignment, any),
        KeyBinding::new("alt-up", PreviousAssignment, any),
        KeyBinding::new(sec!("b"), ToggleSidebar, any),
        KeyBinding::new(sec!("enter"), RunAll, any),
        KeyBinding::new("f", Fetch, bare),
        KeyBinding::new("p", Convert, bare),
        KeyBinding::new("g", Grade, bare),
        KeyBinding::new("s", Score, bare),
        KeyBinding::new("x", CancelRun, bare),
        KeyBinding::new("m", MarkReviewed, bare),
        KeyBinding::new("/", FindStudent, bare),
        KeyBinding::new("1", StudentsTab, bare),
        KeyBinding::new("2", SimilarityTab, bare),
        KeyBinding::new("3", PublishTab, bare),
        KeyBinding::new("4", SettingsTab, bare),
        KeyBinding::new("right", NextStudent, bare),
        KeyBinding::new("]", NextStudent, bare),
        KeyBinding::new("left", PreviousStudent, bare),
        KeyBinding::new("[", PreviousStudent, bare),
    ]);
}

/// Every command the palette offers: (value, label, keys in gpui syntax,
/// group). The value names the action [`palette_action`] dispatches.
pub const COMMANDS: &[(&str, &str, &str, &str)] = &[
    ("run-all", "Run all stages", sec!("enter"), "Assignment"),
    ("fetch", "Fetch from Canvas", "f", "Assignment"),
    ("convert", "Convert submissions", "p", "Assignment"),
    ("grade", "Grade", "g", "Assignment"),
    ("score", "Score", "s", "Assignment"),
    ("cancel", "Stop the run", "x", "Assignment"),
    ("find", "Find a student", "/", "Assignment"),
    ("students", "Students tab", "1", "Assignment"),
    ("similarity", "Similarity tab", "2", "Assignment"),
    ("publish", "Publish tab", "3", "Assignment"),
    (
        "assignment-settings",
        "Assignment settings tab",
        "4",
        "Assignment",
    ),
    ("next-student", "Next student", "right", "Reviewing"),
    ("previous-student", "Previous student", "left", "Reviewing"),
    ("mark-reviewed", "Mark reviewed, or not", "m", "Reviewing"),
    ("next-assignment", "Next assignment", "j", "Go to"),
    ("previous-assignment", "Previous assignment", "k", "Go to"),
    ("import", "Import assignments from Canvas", "c", "Go to"),
    ("library", "Library: rubrics, prompts, models", "l", "Go to"),
    ("settings", "Settings", ",", "Go to"),
    ("back", "Back", "escape", "Go to"),
    ("reload", "Reload the workspace", "r", "Workspace"),
    (
        "rename",
        "Rename the open course or assignment",
        "f2",
        "Workspace",
    ),
    (
        "sidebar",
        "Show or hide the sidebar",
        sec!("b"),
        "Workspace",
    ),
    ("shortcuts", "Keyboard shortcuts", "?", "Workspace"),
];

/// The action a palette command runs.
pub fn palette_action(value: &str) -> Option<Box<dyn gpui_kit::Action>> {
    Some(match value {
        "run-all" => Box::new(RunAll),
        "fetch" => Box::new(Fetch),
        "convert" => Box::new(Convert),
        "grade" => Box::new(Grade),
        "score" => Box::new(Score),
        "cancel" => Box::new(CancelRun),
        "find" => Box::new(FindStudent),
        "students" => Box::new(StudentsTab),
        "similarity" => Box::new(SimilarityTab),
        "publish" => Box::new(PublishTab),
        "assignment-settings" => Box::new(SettingsTab),
        "next-student" => Box::new(NextStudent),
        "previous-student" => Box::new(PreviousStudent),
        "mark-reviewed" => Box::new(MarkReviewed),
        "next-assignment" => Box::new(NextAssignment),
        "previous-assignment" => Box::new(PreviousAssignment),
        "import" => Box::new(Import),
        "library" => Box::new(OpenLibrary),
        "settings" => Box::new(OpenSettings),
        "back" => Box::new(Back),
        "reload" => Box::new(Reload),
        "rename" => Box::new(Rename),
        "sidebar" => Box::new(ToggleSidebar),
        "shortcuts" => Box::new(ShowShortcuts),
        _ => return None,
    })
}

#[cfg(test)]
mod palette_tests {
    #[test]
    fn every_palette_command_runs_an_action() {
        for (value, ..) in super::COMMANDS {
            assert!(super::palette_action(value).is_some(), "{value}");
        }
    }
}
