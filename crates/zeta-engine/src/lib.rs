//! Offline lexical lookup and decoding.

mod asset;
mod compiler;
mod key;
mod model;
mod syllables;
mod view;

pub use asset::{AssetError, Bundle, TrieCursor, WordId};
pub use compiler::{BuildReport, Manifest, Rejection, SourceReport, compile};
pub use key::{KeyError, Lang, LexemeKey};
pub use model::Model;
pub use syllables::{SYLLABLES, SyllableId};
pub use view::{EmptyView, PersonalHit, PersonalView};
