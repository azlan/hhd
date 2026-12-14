//! `hhd-core` -- the platform-agnostic backend of the HHD hex editor.
//!
//! Everything that does not draw pixels lives here: the piece-table document
//! model, search/replace, the data inspector, checksums/statistics and the
//! Intel HEX / S-Record / C importers and exporters. The frontends
//! (`hhd-win32`, `hhd-wayland`) only render `ByteInfo` rows and turn
//! key/mouse events into calls on [`HexDocument`].

pub mod checksum;
pub mod copyas;
pub mod document;
pub mod encoding;
pub mod encoding_tables;
pub mod expr;
pub mod filetools;
pub mod formats;
pub mod hexpat;
pub mod inspector;
pub mod ksy;
pub mod process;
pub mod search;
pub mod template;

pub use checksum::{ChecksumAlgo};
pub use copyas::CopyAsFormat;
pub use hexpat::{parse_hexpat, parse_hexpat_from_file};
pub use ksy::{parse_ksy, parse_ksy_from_file, parse_ksy_with_imports};
pub use search::FloatKind;
pub use template::{FieldNode, Template, TemplateError, TemplateTree, TemplateValue};
pub use document::{ByteInfo, DocError, HexDocument, Offset, OffsetBase};
pub use process::{list_processes, ProcessRegion, ProcessSource};
pub use encoding::TextCharset;
pub use inspector::{Endian, InspectorRow, ValueKind};
