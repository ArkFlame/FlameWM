//! Renderer-neutral layout direction for the UI component layer.
//!
//! The stack/grid solver that used to live here (`solve_stack`, `solve_grid`,
//! `LayoutItem` and their measure types) had no production caller and was
//! removed as dead code.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StackDirection {
    #[default]
    Vertical,
    Horizontal,
}
