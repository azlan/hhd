//! `hhd-core` -- the platform-agnostic backend of the HHD hex editor.
//!
//! Everything that does not draw pixels lives here: the piece-table document
//! model, search/replace, the data inspector, checksums/statistics and the
//! Intel HEX / S-Record / C importers and exporters. The frontend
//! (`hhd-app`) only renders `ByteInfo` rows and turns key/mouse events into
//! calls on [`HexDocument`]; a future Linux frontend (Wayland via winit)
//! reuses this crate unchanged.

pub mod checksum;
pub mod copyas;
pub mod document;
pub mod encoding;
pub mod encoding_tables;
pub mod filetools;
pub mod formats;
pub mod inspector;
pub mod search;

pub use checksum::{ChecksumAlgo};
pub use copyas::CopyAsFormat;
pub use search::FloatKind;
pub use document::{ByteInfo, DocError, HexDocument, Offset, OffsetBase};
pub use encoding::TextCharset;
pub use inspector::{Endian, InspectorRow, ValueKind};
