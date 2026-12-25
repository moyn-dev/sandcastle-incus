//! A Box for a link (#613, `docs/adr/0008-link-boxes.md`): the preview of an X post or an
//! article, with its
//! summary and the prompt the person edits before a Launch.

pub mod budget;
pub mod drafts;
pub mod key;
pub mod material;
pub mod prompt;
pub mod read;
pub mod repositories;
pub mod source;
pub mod summary;
pub mod web;
pub mod x;

pub use key::{XKey, XKeyUnreadable, XSource, x_key, x_source};
