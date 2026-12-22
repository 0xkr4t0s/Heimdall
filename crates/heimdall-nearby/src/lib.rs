//! What else was at a place in a window of time (GEO-030, ADR-0057): what Heimdall holds, one job that
//! asks the outside sources, and who stayed near whom. The README has the rules and what each answer says.

pub mod answer;
pub mod ask;
mod held;
pub mod hit;
mod movers;
pub mod place;
pub mod question;
pub mod routes;

pub use answer::Answer;
pub use held::held;
pub use question::Question;
pub use routes::{NearbyState, router};
