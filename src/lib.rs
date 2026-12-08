mod dom;
mod nesting;
mod structs_enums;
mod utils;

#[cfg(test)]
mod tests;

#[cfg(not(feature = "worker"))]
pub use dom::start;

#[cfg(test)]
pub(crate) use nesting::{pack_rectangles_with_beam_width, pack_rectangles_with_limits};
pub use nesting::{pack_rectangles, prune_contained};
#[cfg(test)]
pub(crate) use utils::{MAX_CSV_DATA_RECORDS, MAX_CSV_FILE_SIZE_BYTES};
pub use structs_enums::{Item, NestingState, PackingResult, PlacedRect, SmartcutOrchestrator};
