//! Offline lexical lookup and decoding.

mod asset;
mod compiler;
mod correction;
mod decoder;
mod graph;
mod incremental;
mod key;
mod lattice;
mod mixed;
mod model;
mod syllables;
mod view;

pub use asset::{AssetError, Bundle, TrieCursor, WordId};
pub use compiler::{BuildReport, Manifest, Rejection, SourceReport, compile};
pub use correction::Correction;
pub use decoder::{DecodeInput, Decoder, FixedSpan, PathCandidate, PathSegment, SegmentSource};
pub use key::{KeyError, Lang, LexemeKey};
pub use mixed::LiteralSpan;
pub use model::Model;
pub use syllables::{SYLLABLES, SyllableId};
pub use view::{EmptyView, PersonalHit, PersonalView, SnapshotId};
