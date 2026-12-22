//! Dossiers (CORE-017, ADR-0061): documents of a case made of text and live blocks.
//!
//! - [`block`]: what a block says it shows.
//! - [`live`]: what that is today.
//! - [`change`]: what is different since the block was put in.
//! - [`store`]: how it is kept, in `core.dossier`.
//! - [`freeze`]: what an export of it holds.
//! - [`map`]: a map block as SVG.
//! - [`routes`]: `/cases/{case_id}/dossiers` and `/dossiers/{dossier_id}`.

pub mod block;
pub mod change;
pub mod freeze;
pub mod live;
pub mod map;
pub mod routes;
pub mod store;

pub use block::{Block, Show};
pub use live::{Now, Reader};
