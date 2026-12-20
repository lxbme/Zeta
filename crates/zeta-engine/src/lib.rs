//! Offline lexical lookup and decoding.

mod key;
mod syllables;
mod view;

pub use key::{KeyError, Lang, LexemeKey};
pub use syllables::{SYLLABLES, SyllableId};
pub use view::{EmptyView, PersonalHit, PersonalView};
