//! Finds duplicate files, and folders that are copies of other folders. Only ever reads.
pub mod compare;
pub mod disk;
pub mod files;
#[cfg(feature = "gui")]
pub mod gui;
pub mod history;
pub mod same;
pub mod text;
pub mod tree;
