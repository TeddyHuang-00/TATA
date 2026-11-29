//! Window-width breakpoints shared by the views.

use gpui_kit::Window;

/// How much room the window has.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Width {
    /// Under 900 px: one column; the sidebar folds to a rail.
    Compact,
    /// 900–1200 px: side panels stack under their content.
    Medium,
    /// 1200 px and up: everything side by side.
    Wide,
}

impl Width {
    pub fn of(window: &Window) -> Self {
        Self::from_px(window.viewport_size().width.as_f32())
    }

    pub fn from_px(px: f32) -> Self {
        if px < 900.0 {
            Self::Compact
        } else if px < 1200.0 {
            Self::Medium
        } else {
            Self::Wide
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Width;

    #[test]
    fn breakpoints() {
        assert_eq!(Width::from_px(640.0), Width::Compact);
        assert_eq!(Width::from_px(900.0), Width::Medium);
        assert_eq!(Width::from_px(1280.0), Width::Wide);
    }
}
