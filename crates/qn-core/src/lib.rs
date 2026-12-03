//! Pure document logic for QNotes 2.0.
//!
//! Nothing here may depend on a UI toolkit or an OS API. Modules are ported
//! from the legacy egui app with their original tests, then typed step by step.

pub mod connector;
pub mod edit_geometry;
pub mod geom;
pub mod handwriting_layout;
pub mod ids;
pub mod item_delta;
pub mod laser;
pub mod model;
pub mod page_pull;
pub mod page_view;
pub mod rich_text;
pub mod word_split;
