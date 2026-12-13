//! Backend document model: a piece table over an on-disk (or in-memory) base
//! source plus append-only edit buffers.
//!
//! Opening a file only stats it -- no bytes are loaded -- so files larger
//! than RAM open instantly, mirroring HxD. Edits copy-on-write into edit
//! buffers; undo snapshots are just the (small) piece list, so undo depth is
//! unlimited. Nothing here depends on any GUI toolkit or on the OS windowing
//! system: this crate is the "backend" half of the frontend/backend split.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub type Offset = u64;

#[derive(Debug)]
pub enum DocError {
    Io(io::Error),
    NoPath,
    OutOfRange { offset: Offset, len: Offset },
    RangeTooLarge { len: u64 },
    /// Size-changing operation attempted on a fixed-size (RAM) document.
    FixedSize,
}

impl std::fmt::Display for DocError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DocError::Io(e) => write!(f, "{e}"),
            DocError::NoPath => write!(f, "no file path associated with this document"),
            DocError::OutOfRange { offset, len } => {
                write!(f, "offset {offset:#x} is outside the document (length {len:#x})")
            }
            DocError::RangeTooLarge { len } => write!(f, "range of {len} bytes is too large"),
        DocError::FixedSize => write!(f, "document size cannot be changed (RAM editor)"),
        }
    }
}
impl std::error::Error for DocError {}
impl From<io::Error> for DocError {
    fn from(e: io::Error) -> Self {
        DocError::Io(e)
    }
}
impl From<DocError> for io::Error {
    fn from(e: DocError) -> Self {
        match e {
            DocError::Io(inner) => inner,
            other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
        }
    }
}
pub type DocResult<T> = Result<T, DocError>;

/// A readable byte source behind buffer 0 (the "original" data).
pub trait ByteSource: Send + Sync {
    fn len(&self) -> u64;
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize>;
    /// Write-through for RAM-editor sources; read-only sources refuse.
    fn write_at(&self, _pos: u64, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "byte source is read-only",
        ))
    }
    /// Drop any cached snapshot (RAM refresh / F5); default no-op.
    fn refresh(&self) {}
    /// Process-source liveness; file sources never die.
    fn is_alive(&self) -> bool {
        true
    }
}

/// File-backed source. Reads are short seek+read calls, only for the bytes
/// actually requested (visible rows, one search chunk, ...), never the whole
/// file. On Windows the file is opened with full sharing so other programs
/// (and other editor tabs) may keep it open, like HxD's minimal locking.
pub struct FileSource {
    path: PathBuf,
    len: u64,
    file: Arc<Mutex<File>>,
}

impl FileSource {
    pub fn open(path: &Path) -> DocResult<Self> {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
            opts.share_mode(0x1 | 0x2 | 0x4);
        }
        let file = opts.open(path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            path: path.to_path_buf(),
            len,
            file: Arc::new(Mutex::new(file)),
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ByteSource for FileSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut f = self.file.lock().unwrap();
        f.seek(SeekFrom::Start(pos))?;
        let mut filled = 0;
        while filled < buf.len() {
            match f.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }
}

impl Clone for FileSource {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            len: self.len,
            file: Arc::clone(&self.file),
        }
    }
}

/// In-memory source (base of a new/empty document, and test fixtures).
#[derive(Clone)]
pub struct MemorySource {
    data: Arc<Vec<u8>>,
}
impl MemorySource {
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data: Arc::new(data),
        }
    }
    pub fn empty() -> Self {
        Self::new(Vec::new())
    }
}
impl ByteSource for MemorySource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        let start = pos as usize;
        if start >= self.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.data.len() - start);
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        Ok(n)
    }
}

const UNDEFINED_BUF: u32 = u32::MAX;

/// One piece of the piece table. `modified` marks bytes that differ from
/// the saved state (what the frontend paints red); `undefined` marks holes
/// (RAM-editor inaccessible regions, Intel-Hex gaps) that read as zero but
/// are not real data and are skipped by sparse exporters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub buf: u32,
    pub start: u64,
    pub len: u64,
    pub modified: bool,
    pub undefined: bool,
}

#[derive(Clone)]
enum Buffer {
    Base(Arc<dyn ByteSource>),
    Edit(Arc<Vec<u8>>),
}

/// Per-byte information used by the hex view renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteInfo {
    pub value: u8,
    pub modified: bool,
    pub undefined: bool,
}

pub struct HexDocument {
    buffers: Vec<Buffer>,
    pieces: Vec<Piece>,
    path: Option<PathBuf>,
    saved_pieces: Vec<Piece>,
    undo_stack: Vec<(Vec<Piece>, Option<(Offset, u8)>)>,
    redo_stack: Vec<(Vec<Piece>, Option<(Offset, u8)>)>,
    /// While a group is open, mutations do not push individual undo entries;
    /// end_group pushes the snapshot taken by begin_group as one entry.
    group_snapshot: Option<(Vec<Piece>, Option<(Offset, u8)>)>,
    /// Caret hint for the next undo entry: the frontend sets this before a
    /// mutation so undo/redo can restore the caret to the edit location
    /// (HxD behaviour). `(offset, nibble_pos)`.
    pending_hint: Option<(Offset, u8)>,
    /// `Some((pid, exe name))` for RAM-editor documents (fixed VA space).
    ram: Option<(u32, String)>,
    /// Region map captured at RAM open (sections picker source).
    ram_regions: Vec<crate::process::ProcessRegion>,
}

impl Clone for HexDocument {
    /// Clones share the (file/memory) base source and copy edit buffers
    /// (normally small). Undo history is not carried over. Used to hand a
    /// snapshot to a background checksum/statistics thread.
    fn clone(&self) -> Self {
        Self {
            buffers: self.buffers.clone(),
            pieces: self.pieces.clone(),
            path: self.path.clone(),
            saved_pieces: self.saved_pieces.clone(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            group_snapshot: None,
            pending_hint: None,
            ram: self.ram.clone(),
            ram_regions: self.ram_regions.clone(),
        }
    }
}

/// Piece layout for a RAM document: defined pieces for readable
/// regions (adjacent ones merged), undefined everywhere else.
/// `keep` optionally restricts defined pieces to regions whose
/// base is listed (section-selective mapping); excluded readable
/// regions become undefined like gaps.
fn ram_pieces(
    regions: &[crate::process::ProcessRegion],
    total: u64,
    keep: Option<&[u64]>,
) -> Vec<Piece> {
    fn undefined(start: u64, end: u64) -> Option<Piece> {
        if end > start {
            Some(Piece {
                buf: UNDEFINED_BUF,
                start: 0,
                len: end - start,
                modified: false,
                undefined: true,
            })
        } else {
            None
        }
    }
    let mut pieces: Vec<Piece> = Vec::new();
    let mut cursor: u64 = 0;
    for r in regions {
        let base = r.base.min(total);
        let end = r.end.min(total);
        if base > cursor {
            if let Some(p) = undefined(cursor, base) {
                pieces.push(p);
            }
            cursor = base;
        }
        if end <= cursor {
            continue;
        }
        let start = cursor.max(base);
        if r.readable && keep.map_or(true, |k| k.contains(&r.base)) {
            let merged = matches!(pieces.last(), Some(last)
                if last.buf == 0 && !last.undefined && last.start + last.len == start);
            if merged {
                pieces.last_mut().unwrap().len += end - start;
            } else {
                pieces.push(Piece {
                    buf: 0,
                    start,
                    len: end - start,
                    modified: false,
                    undefined: false,
                });
            }
        } else if let Some(p) = undefined(start, end) {
            pieces.push(p);
        }
        cursor = end;
    }
    if cursor < total {
        if let Some(p) = undefined(cursor, total) {
            pieces.push(p);
        }
    }
    pieces
}

impl HexDocument {
    // -- construction -----------------------------------------------------

    /// Open a file without reading its contents.
    pub fn open_path(path: impl AsRef<Path>) -> DocResult<Self> {
        let src = FileSource::open(path.as_ref())?;
        let len = src.len();
        let mut doc = Self {
            buffers: vec![Buffer::Base(Arc::new(src))],
            pieces: Vec::new(),
            path: Some(path.as_ref().to_path_buf()),
            saved_pieces: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            group_snapshot: None,
            pending_hint: None,
            ram: None,
            ram_regions: Vec::new(),
        };
        doc.pieces = if len == 0 {
            Vec::new()
        } else {
            vec![Piece {
                buf: 0,
                start: 0,
                len,
                modified: false,
                undefined: false,
            }]
        };
        doc.saved_pieces = doc.pieces.clone();
        Ok(doc)
    }

    /// New document owned entirely in memory (also used for test fixtures).
    pub fn from_memory(data: Vec<u8>) -> Self {
        let len = data.len() as u64;
        let mut doc = Self {
            buffers: vec![Buffer::Base(Arc::new(MemorySource::new(data)))],
            pieces: Vec::new(),
            path: None,
            saved_pieces: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            group_snapshot: None,
            pending_hint: None,
            ram: None,
            ram_regions: Vec::new(),
        };
        if len > 0 {
            doc.pieces = vec![Piece {
                buf: 0,
                start: 0,
                len,
                modified: false,
                undefined: false,
            }];
        }
        doc.saved_pieces = doc.pieces.clone();
        doc
    }

    pub fn new_empty() -> Self {
        Self::from_memory(Vec::new())
    }

    /// RAM-editor document over a process's virtual address space:
    /// offsets are VAs, readable regions are base pieces, everything
    /// else (gaps, unreadable regions) is undefined. Fixed size:
    /// size-changing edits are refused (see `FixedSize`).
    pub fn open_ram(pid: u32, name: String) -> DocResult<Self> {
        Self::open_ram_ex(pid, name, None)
    }

    /// RAM document restricted to the readable regions whose
    /// bases are in `keep` (section-selective mapping; `None`
    /// keeps every readable region, as `open_ram`).
    pub fn open_ram_ex(pid: u32, name: String, keep: Option<Vec<u64>>) -> DocResult<Self> {
        let src = crate::process::ProcessSource::open(pid, name.clone())?;
        let regions = src.regions().to_vec();
        let pieces = ram_pieces(&regions, crate::process::USER_VA_LEN, keep.as_deref());
        // The stored region map holds only included (readable +
        // kept) regions, so the Memory sections picker lists
        // exactly what the document maps.
        let regions: Vec<_> = regions
            .into_iter()
            .filter(|r| r.readable && keep.as_ref().map_or(true, |k| k.contains(&r.base)))
            .collect();
        let mut doc = Self {
            buffers: vec![Buffer::Base(Arc::new(src))],
            pieces,
            path: None,
            saved_pieces: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            group_snapshot: None,
            pending_hint: None,
            ram: Some((pid, name)),
            ram_regions: regions,
        };
        doc.saved_pieces = doc.pieces.clone();
        Ok(doc)
    }

    pub fn is_ram(&self) -> bool {
        self.ram.is_some()
    }

    /// `(pid, exe name)` for RAM documents.
    pub fn ram_info(&self) -> Option<&(u32, String)> {
        self.ram.as_ref()
    }

    /// Region map captured at RAM open (empty for file documents).
    pub fn ram_regions(&self) -> &[crate::process::ProcessRegion] {
        &self.ram_regions
    }

    /// Build a sparse document from `(address, data)` segments, with
    /// undefined holes between them (Intel Hex / S-Record import).
    /// Overlapping segments: later segments win for the overlapping part.
    pub fn from_sparse(mut segments: Vec<(Offset, Vec<u8>)>) -> Self {
        segments.sort_by_key(|(addr, _)| *addr);
        let mut doc = Self {
            buffers: vec![Buffer::Base(Arc::new(MemorySource::empty()))],
            pieces: Vec::new(),
            path: None,
            saved_pieces: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            group_snapshot: None,
            pending_hint: None,
            ram: None,
            ram_regions: Vec::new(),
        };
        let mut cursor: Offset = 0;
        for (addr, data) in segments {
            if data.is_empty() {
                continue;
            }
            let skip = if addr < cursor {
                (cursor - addr) as usize
            } else {
                0
            };
            if addr > cursor {
                doc.push_piece(Piece {
                    buf: UNDEFINED_BUF,
                    start: 0,
                    len: addr - cursor,
                    modified: false,
                    undefined: true,
                });
                cursor = addr;
            }
            let slice = &data[skip..];
            if !slice.is_empty() {
                let piece = doc.edit_piece(slice.to_vec(), false);
                doc.push_piece(piece);
                cursor += slice.len() as u64;
            }
        }
        doc.normalize();
        // Sparse imports are by definition not yet saved to a plain binary.
        doc.saved_pieces = vec![Piece {
            buf: 0,
            start: 0,
            len: 0,
            modified: false,
            undefined: false,
        }];
        doc
    }

    fn push_piece(&mut self, p: Piece) {
        if p.len > 0 {
            self.pieces.push(p);
        }
    }

    fn edit_piece(&mut self, data: Vec<u8>, modified: bool) -> Piece {
        let len = data.len() as u64;
        self.buffers.push(Buffer::Edit(Arc::new(data)));
        Piece {
            buf: (self.buffers.len() - 1) as u32,
            start: 0,
            len,
            modified,
            undefined: false,
        }
    }

    // -- basic accessors --------------------------------------------------

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
    pub fn len(&self) -> u64 {
        self.pieces.iter().map(|p| p.len).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn is_modified(&self) -> bool {
        self.pieces != self.saved_pieces
    }
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Pieces intersecting `[start, start+len)`, with their logical offsets.
    pub fn pieces_in_range(&self, start: Offset, len: u64) -> Vec<(Offset, Piece)> {
        let end = start.saturating_add(len);
        let mut out = Vec::new();
        let mut pos: Offset = 0;
        for p in &self.pieces {
            let p_end = pos + p.len;
            if p_end > start && pos < end {
                let lo = pos.max(start);
                let hi = p_end.min(end);
                if hi > lo {
                    let skip = lo - pos;
                    out.push((
                        lo,
                        Piece {
                            buf: p.buf,
                            start: p.start + skip,
                            len: hi - lo,
                            modified: p.modified,
                            undefined: p.undefined,
                        },
                    ));
                }
            }
            pos = p_end;
        }
        out
    }

    /// Read up to `buf.len()` bytes at `pos`; returns bytes read (short at EOF).
    pub fn read_at(&self, pos: Offset, buf: &mut [u8]) -> DocResult<usize> {
        let mut written = 0usize;
        for (_off, piece) in self.pieces_in_range(pos, buf.len() as u64) {
            let want = piece.len as usize;
            let slot = &mut buf[written..written + want];
            let n = self.read_piece(&piece, slot)?;
            if !piece.undefined {
                written += n;
            } else {
                for b in &mut slot[..n] {
                    *b = 0;
                }
                written += n;
            }
        }
        Ok(written)
    }

    fn read_piece(&self, piece: &Piece, buf: &mut [u8]) -> DocResult<usize> {
        if piece.undefined || piece.buf == UNDEFINED_BUF {
            for b in buf.iter_mut() {
                *b = 0;
            }
            return Ok(buf.len());
        }
        match &self.buffers[piece.buf as usize] {
            Buffer::Base(src) => Ok(src.read_at(piece.start, buf)?),
            Buffer::Edit(data) => {
                let s = piece.start as usize;
                if s >= data.len() {
                    return Ok(0);
                }
                let n = buf.len().min(data.len() - s).min(piece.len as usize);
                buf[..n].copy_from_slice(&data[s..s + n]);
                Ok(n)
            }
        }
    }

    pub fn read_range(&self, pos: Offset, len: u64) -> DocResult<Vec<u8>> {
        let avail = len.min(self.len().saturating_sub(pos));
        let mut v = vec![0u8; avail as usize];
        self.read_at(pos, &mut v)?;
        Ok(v)
    }

    pub fn byte_at(&self, pos: Offset) -> DocResult<Option<u8>> {
        if pos >= self.len() {
            return Ok(None);
        }
        let mut b = [0u8; 1];
        self.read_at(pos, &mut b)?;
        Ok(Some(b[0]))
    }

    /// Read a range with per-byte modified/undefined flags (hex view data).
    pub fn read_range_info(&self, pos: Offset, len: u64) -> DocResult<Vec<ByteInfo>> {
        let mut out = Vec::new();
        for (off, piece) in self.pieces_in_range(pos, len) {
            let mut buf = vec![0u8; piece.len as usize];
            self.read_piece(&piece, &mut buf)?;
            for (i, value) in buf.into_iter().enumerate() {
                let _ = off + i as u64;
                out.push(ByteInfo {
                    value,
                    modified: piece.modified,
                    undefined: piece.undefined,
                });
            }
        }
        Ok(out)
    }

    /// Offset of the first defined (non-undefined) piece — the first
    /// readable byte. RAM documents open scrolled here (HxD folds the
    /// leading unreadable range away; we have no folding yet).
    pub fn first_defined_offset(&self) -> Option<Offset> {
        let mut cur: u64 = 0;
        for p in &self.pieces {
            if !p.undefined {
                return Some(cur);
            }
            cur += p.len;
        }
        None
    }

    /// Merged `[start, len)` ranges of defined (non-undefined) pieces,
    /// in document order. Search and RAM-view folding work per range.
    pub fn defined_ranges(&self) -> Vec<(Offset, u64)> {
        let mut out: Vec<(Offset, u64)> = Vec::new();
        let mut cur: u64 = 0;
        for p in &self.pieces {
            if !p.undefined && p.len > 0 {
                match out.last_mut() {
                    Some(last) if last.0 + last.1 == cur => last.1 += p.len,
                    _ => out.push((cur, p.len)),
                }
            }
            cur += p.len;
        }
        out
    }

    /// Pieces merged into alternating defined/undefined runs:
    /// `(start, len, defined)`. Basis of the display-row mapping.
    fn display_runs(&self) -> Vec<(Offset, u64, bool)> {
        let mut runs: Vec<(Offset, u64, bool)> = Vec::new();
        let mut cur: u64 = 0;
        for p in &self.pieces {
            if p.len == 0 {
                continue;
            }
            let defined = !p.undefined;
            match runs.last_mut() {
                Some(last) if last.2 == defined && last.0 + last.1 == cur => last.1 += p.len,
                _ => runs.push((cur, p.len, defined)),
            }
            cur += p.len;
        }
        runs
    }

    /// Display rows contributed by one run: undefined runs never
    /// appear (0 rows — the RAM view shows mapped sections only);
    /// a defined run contributes one header row plus, unless
    /// collapsed, its VA-aligned data rows.
    fn run_display_rows(s: Offset, l: u64, def: bool, bpr: u64, collapsed: &[Offset]) -> u64 {
        if !def {
            0
        } else if collapsed.contains(&s) {
            1
        } else {
            1 + ((s + l - 1) / bpr - s / bpr + 1)
        }
    }

    /// Number of display rows in the mapped-sections-only RAM
    /// view: per defined run, one header row plus its VA data
    /// rows (header only when the run's start is in `collapsed`).
    pub fn display_row_count(&self, bpr: u64) -> u64 {
        self.display_row_count_exp(bpr, &[])
    }

    pub fn display_row_count_exp(&self, bpr: u64, collapsed: &[Offset]) -> u64 {
        let bpr = bpr.max(1);
        self.display_runs()
            .iter()
            .map(|(s, l, def)| Self::run_display_rows(*s, *l, *def, bpr, collapsed))
            .sum()
    }

    /// VA start of display row `disp_row` (see `display_row_count`);
    /// section header rows map to their defined range's start.
    pub fn display_row_offset(&self, bpr: u64, disp_row: u64) -> Option<Offset> {
        self.display_row_offset_exp(bpr, disp_row, &[])
    }

    pub fn display_row_offset_exp(
        &self,
        bpr: u64,
        disp_row: u64,
        collapsed: &[Offset],
    ) -> Option<Offset> {
        let bpr = bpr.max(1);
        let mut acc: u64 = 0;
        for (s, l, def) in self.display_runs() {
            let rows = Self::run_display_rows(s, l, def, bpr, collapsed);
            if disp_row < acc + rows {
                if disp_row == acc {
                    return Some(s); // section header row
                }
                return Some((s / bpr + (disp_row - acc - 1)) * bpr);
            }
            acc += rows;
        }
        None
    }

    /// True when display row `disp_row` is a mapped section's
    /// header row (the row carrying its fold button).
    pub fn display_row_is_header_exp(
        &self,
        bpr: u64,
        disp_row: u64,
        collapsed: &[Offset],
    ) -> bool {
        let bpr = bpr.max(1);
        let mut acc: u64 = 0;
        for (s, l, def) in self.display_runs() {
            let rows = Self::run_display_rows(s, l, def, bpr, collapsed);
            if disp_row < acc + rows {
                return def && disp_row == acc;
            }
            acc += rows;
        }
        false
    }

    /// Display row containing `offset`: inside an expanded section
    /// its VA data row, inside a collapsed section its header row,
    /// inside an undefined gap the next section's header row.
    pub fn offset_display_row(&self, bpr: u64, offset: Offset) -> u64 {
        self.offset_display_row_exp(bpr, offset, &[])
    }

    pub fn offset_display_row_exp(
        &self,
        bpr: u64,
        offset: Offset,
        collapsed: &[Offset],
    ) -> u64 {
        let bpr = bpr.max(1);
        let mut acc: u64 = 0;
        for (s, l, def) in self.display_runs() {
            let e = s + l;
            if offset < e {
                if def && offset >= s {
                    if collapsed.contains(&s) {
                        return acc;
                    }
                    return acc + 1 + (offset / bpr - s / bpr);
                }
                return acc;
            }
            acc += Self::run_display_rows(s, l, def, bpr, collapsed);
        }
        acc.saturating_sub(1)
    }

    /// The defined run containing `pos`, as `(start, len)`.
    pub fn defined_range_at(&self, pos: Offset) -> Option<(Offset, u64)> {
        self.display_runs()
            .into_iter()
            .find(|(s, l, def)| *def && pos >= *s && pos < s + l)
            .map(|(s, l, _)| (s, l))
    }

    /// The undefined run containing `pos`, as `(start, len)`.
    pub fn undefined_range_at(&self, pos: Offset) -> Option<(Offset, u64)> {
        self.display_runs()
            .into_iter()
            .find(|(s, l, def)| !*def && pos >= *s && pos < s + l)
            .map(|(s, l, _)| (s, l))
    }

    pub fn is_undefined(&self, pos: Offset) -> bool {
        let mut cur = 0u64;
        for p in &self.pieces {
            if pos < cur + p.len {
                return p.undefined;
            }
            cur += p.len;
        }
        false
    }

    // -- editing ----------------------------------------------------------

    fn snapshot(&mut self) {
        if self.group_snapshot.is_none() {
            self.undo_stack.push((self.pieces.clone(), self.pending_hint.take()));
            self.redo_stack.clear();
        }
    }

    /// Record where the caret should return to when the next edit is undone.
    /// Call before mutating (before `begin_group` for grouped edits).
    pub fn set_edit_hint(&mut self, pos: Offset, nibble_pos: u8) {
        self.pending_hint = Some((pos, nibble_pos));
    }

    pub fn clear_edit_hint(&mut self) {
        self.pending_hint = None;
    }

    /// Group several mutations into a single undo step (replace-all, paste).
    pub fn begin_group(&mut self) {
        if self.group_snapshot.is_none() {
            self.group_snapshot = Some((self.pieces.clone(), self.pending_hint.take()));
        }
    }
    pub fn end_group(&mut self) {
        if let Some((snap, hint)) = self.group_snapshot.take() {
            if snap != self.pieces {
                let hint = hint.or_else(|| self.pending_hint.take());
                self.undo_stack.push((snap, hint));
                self.redo_stack.clear();
            }
        }
    }

    /// Index of the piece starting at logical `pos` (splitting if needed).
    /// Returns pieces.len() if pos == len.
    fn split_at(&mut self, pos: Offset) -> usize {
        let mut cur = 0u64;
        for i in 0..self.pieces.len() {
            let plen = self.pieces[i].len;
            if pos == cur {
                return i;
            }
            if pos > cur && pos < cur + plen {
                let right = Piece {
                    buf: self.pieces[i].buf,
                    start: self.pieces[i].start + (pos - cur),
                    len: cur + plen - pos,
                    modified: self.pieces[i].modified,
                    undefined: self.pieces[i].undefined,
                };
                self.pieces[i].len = pos - cur;
                self.pieces.insert(i + 1, right);
                return i + 1;
            }
            cur += plen;
        }
        self.pieces.len()
    }

    fn normalize(&mut self) {
        let mut out: Vec<Piece> = Vec::with_capacity(self.pieces.len());
        for p in self.pieces.drain(..) {
            if p.len == 0 {
                continue;
            }
            if let Some(last) = out.last_mut() {
                let last: &mut Piece = last;
                if last.buf == p.buf
                    && last.modified == p.modified
                    && last.undefined == p.undefined
                    && last.start + last.len == p.start
                {
                    last.len += p.len;
                    continue;
                }
            }
            out.push(p);
        }
        self.pieces = out;
    }

    /// Overwrite bytes at `pos` (clipped at EOF). No-op if already equal.
    /// Returns the number of bytes actually overwritten.
    pub fn overwrite(&mut self, pos: Offset, data: &[u8]) -> DocResult<usize> {
        if data.is_empty() || pos >= self.len() {
            return Ok(0);
        }
        let n = (data.len() as u64).min(self.len() - pos) as usize;
        let data = &data[..n];
        if self.read_range(pos, n as u64)? == data {
            return Ok(0);
        }
        self.snapshot();
        let start_idx = self.split_at(pos);
        let end_idx = self.split_at(pos + n as u64);
        let piece = self.edit_piece(data.to_vec(), true);
        self.pieces.splice(start_idx..end_idx, std::iter::once(piece));
        self.normalize();
        Ok(n)
    }

    /// Insert bytes at `pos` (pos == len appends).
    pub fn insert(&mut self, pos: Offset, data: &[u8]) -> DocResult<()> {
        if data.is_empty() {
            return Ok(());
        }
        if self.ram.is_some() {
            return Err(DocError::FixedSize);
        }
        if pos > self.len() {
            return Err(DocError::OutOfRange {
                offset: pos,
                len: self.len(),
            });
        }
        self.snapshot();
        let idx = self.split_at(pos);
        let piece = self.edit_piece(data.to_vec(), true);
        self.pieces.insert(idx, piece);
        self.normalize();
        Ok(())
    }

    /// Delete `[start, start+len)`.
    pub fn delete(&mut self, start: Offset, len: u64) -> DocResult<()> {
        if len == 0 || start >= self.len() {
            return Ok(());
        }
        if self.ram.is_some() {
            return Err(DocError::FixedSize);
        }
        let n = len.min(self.len() - start);
        self.snapshot();
        let s = self.split_at(start);
        let e = self.split_at(start + n);
        self.pieces.drain(s..e);
        self.normalize();
        Ok(())
    }

    /// Replace `[pos, pos+old_len)` with `data` as one edit.
    pub fn replace(&mut self, pos: Offset, old_len: u64, data: &[u8]) -> DocResult<()> {
        if self.ram.is_some() {
            let replaced = old_len.min(self.len().saturating_sub(pos));
            if data.len() as u64 != replaced {
                return Err(DocError::FixedSize);
            }
        }
        self.snapshot();
        let cur_len = self.len().min(pos.saturating_add(old_len)).saturating_sub(pos);
        let _ = cur_len;
        let s = self.split_at(pos);
        let e = self.split_at(pos + old_len.min(self.len().saturating_sub(pos)));
        if data.is_empty() {
            self.pieces.drain(s..e);
        } else {
            let piece = self.edit_piece(data.to_vec(), true);
            self.pieces.splice(s..e, std::iter::once(piece));
        }
        self.normalize();
        Ok(())
    }

    /// Fill `[pos, pos+len)` with `pattern` repeated.
    pub fn fill(&mut self, pos: Offset, len: u64, pattern: &[u8]) -> DocResult<()> {
        if pattern.is_empty() || len == 0 {
            return Ok(());
        }
        if len > 256 * 1024 * 1024 {
            return Err(DocError::RangeTooLarge { len });
        }
        let mut data = Vec::with_capacity(len as usize);
        while (data.len() as u64) < len {
            let take = (pattern.len() as u64).min(len - data.len() as u64) as usize;
            data.extend_from_slice(&pattern[..take]);
        }
        self.overwrite(pos, &data)?;
        Ok(())
    }

    /// Undo the last edit. Returns `None` if there is nothing to undo,
    /// otherwise the caret hint recorded for that edit (if any).
    pub fn undo(&mut self) -> Option<Option<(Offset, u8)>> {
        match self.undo_stack.pop() {
            Some((prev, hint)) => {
                self.redo_stack.push((self.pieces.clone(), hint));
                self.pieces = prev;
                Some(hint)
            }
            None => None,
        }
    }
    pub fn redo(&mut self) -> Option<Option<(Offset, u8)>> {
        match self.redo_stack.pop() {
            Some((next, hint)) => {
                self.undo_stack.push((self.pieces.clone(), hint));
                self.pieces = next;
                Some(hint)
            }
            None => None,
        }
    }

    // -- persistence ------------------------------------------------------

    /// Stream the whole document (all pieces, in order) to a writer.
    pub fn write_to<W: Write>(&self, w: &mut W) -> DocResult<()> {
        self.write_range(0, self.len(), w)
    }

    /// Stream `[start, start+len)` (clipped to the document) to a writer.
    /// Undefined pieces are written as zero bytes.
    pub fn write_range<W: Write>(&self, start: Offset, len: u64, w: &mut W) -> DocResult<()> {
        let mut buf = vec![0u8; 64 * 1024];
        for (_off, piece) in self.pieces_in_range(start, len) {
            let mut remaining = piece.len;
            let mut off = piece.start;
            while remaining > 0 {
                let chunk = (remaining as usize).min(buf.len());
                let one = Piece {
                    start: off,
                    len: chunk as u64,
                    ..piece.clone()
                };
                let n = self.read_piece(&one, &mut buf[..chunk])?;
                if n == 0 {
                    break;
                }
                w.write_all(&buf[..n])?;
                remaining -= n as u64;
                off += n as u64;
            }
        }
        Ok(())
    }

    fn adopt_file(&mut self, path: PathBuf) -> DocResult<()> {
        let src = FileSource::open(&path)?;
        let len = src.len();
        self.buffers = vec![Buffer::Base(Arc::new(src))];
        self.pieces = if len == 0 {
            Vec::new()
        } else {
            vec![Piece {
                buf: 0,
                start: 0,
                len,
                modified: false,
                undefined: false,
            }]
        };
        self.path = Some(path);
        self.saved_pieces = self.pieces.clone();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.group_snapshot = None;
        self.pending_hint = None;
        Ok(())
    }

    /// RAM save: write every modified piece's bytes back to the target
    /// process at its VA (= document offset). On success the edits are
    /// rebased (modified flags cleared, undo history dropped — the
    /// writes are direct, there is no backup). Stops at the first
    /// unwritable range and leaves the document modified.
    pub fn flush_ram(&mut self) -> DocResult<()> {
        if self.ram.is_none() {
            return Err(DocError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a RAM document",
            )));
        }
        let src = match &self.buffers[0] {
            Buffer::Base(s) => Arc::clone(s),
            Buffer::Edit(_) => {
                return Err(DocError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "RAM document has no base source",
                )))
            }
        };
        let mut runs: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut off: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        for piece in &self.pieces {
            if piece.modified && !piece.undefined {
                let mut remaining = piece.len;
                let mut poff = piece.start;
                while remaining > 0 {
                    let chunk = (remaining as usize).min(buf.len());
                    let one = Piece {
                        start: poff,
                        len: chunk as u64,
                        ..piece.clone()
                    };
                    let n = self.read_piece(&one, &mut buf[..chunk])?;
                    if n == 0 {
                        break;
                    }
                    runs.push((off + (piece.len - remaining), buf[..n].to_vec()));
                    remaining -= n as u64;
                    poff += n as u64;
                }
            }
            off += piece.len;
        }
        for (pos, data) in &runs {
            src.write_at(*pos, data)?;
        }
        for p in &mut self.pieces {
            p.modified = false;
        }
        self.saved_pieces = self.pieces.clone();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.group_snapshot = None;
        self.pending_hint = None;
        Ok(())
    }

    /// RAM refresh (F5): drop the source's page cache so external
    /// changes become visible. If the process has exited, the whole
    /// mapping collapses to one undefined range (HxD behaviour).
    pub fn refresh_ram(&mut self) {
        if self.ram.is_none() {
            return;
        }
        let src = match &self.buffers[0] {
            Buffer::Base(s) => Arc::clone(s),
            Buffer::Edit(_) => return,
        };
        src.refresh();
        if !src.is_alive() {
            let total = self.len();
            self.pieces = vec![Piece {
                buf: UNDEFINED_BUF,
                start: 0,
                len: total,
                modified: false,
                undefined: true,
            }];
            self.saved_pieces = self.pieces.clone();
            self.undo_stack.clear();
            self.redo_stack.clear();
            self.group_snapshot = None;
            self.pending_hint = None;
        }
    }

    /// Write to `path` and adopt it as this document's file (Save As).
    /// Undo history is preserved across the save (buffers/pieces stay
    /// valid; only the saved-state snapshot and path move).
    pub fn save_as(&mut self, path: impl AsRef<Path>) -> DocResult<()> {
        if self.ram.is_some() {
            return Err(DocError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "RAM documents are saved to the process, not to a file",
            )));
        }
        let path = path.as_ref().to_path_buf();
        if self.path.as_deref() == Some(path.as_path()) {
            return self.save();
        }
        {
            let mut f = File::create(&path)?;
            self.write_to(&mut f)?;
            f.flush()?;
        }
        self.path = Some(path);
        self.saved_pieces = self.pieces.clone();
        Ok(())
    }

    /// Save over the associated path, via a temp file + rename so a crash
    /// mid-save cannot truncate the original. Undo history survives the
    /// save (like HxD): pieces/buffers are kept, so base-piece reads keep
    /// hitting the pre-save file handle (opened with FILE_SHARE_DELETE,
    /// which also permits the rename over it). If the rename still fails,
    /// fall back to re-basing on whatever is at dest (undo cleared).
    pub fn save(&mut self) -> DocResult<()> {
        if self.ram.is_some() {
            return self.flush_ram();
        }
        let dest = self.path.clone().ok_or(DocError::NoPath)?;
        let mut tmp_name = dest.clone().into_os_string();
        tmp_name.push(".hhd-tmp");
        let tmp = PathBuf::from(tmp_name);
        {
            let mut f = File::create(&tmp)?;
            self.write_to(&mut f)?;
            f.flush()?;
        }
        match std::fs::rename(&tmp, &dest) {
            Ok(()) => {
                self.saved_pieces = self.pieces.clone();
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                // Re-open whatever is currently at dest so the doc stays usable.
                self.buffers = vec![Buffer::Base(Arc::new(MemorySource::empty()))];
                self.pieces = Vec::new();
                let _ = self.adopt_file(dest.clone());
                Err(DocError::Io(e))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetBase {
    Hex,
    Decimal,
    Octal,
}

/// Parse a "goto offset" expression like HxD's: absolute values in the
/// chosen base (`1F4`, `0x1F4`, `1F4h`, `500`), or relative `+10` / `-20`
/// (also in the chosen base) added to `current`.
///
pub fn parse_offset_expr(
    input: &str,
    current: Offset,
    len: Offset,
    base: OffsetBase,
) -> Result<Offset, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("empty offset".into());
    }
    let (relative, sign, digits) = if let Some(rest) = s.strip_prefix('+') {
        (true, 1i128, rest.trim())
    } else if let Some(rest) = s.strip_prefix('-') {
        (true, -1i128, rest.trim())
    } else {
        (false, 1i128, s)
    };
    let (digits, radix) = match base {
        OffsetBase::Hex => {
            let d = digits
                .strip_prefix("0x")
                .or_else(|| digits.strip_prefix("0X"))
                .unwrap_or(digits);
            let d = d.strip_suffix('h').or_else(|| d.strip_suffix('H')).unwrap_or(d);
            (d, 16)
        }
        OffsetBase::Decimal => (digits, 10),
        OffsetBase::Octal => (digits, 8),
    };
    if digits.is_empty() {
        return Err("empty offset".into());
    }
    let mag = u64::from_str_radix(digits, radix)
        .map_err(|_| format!("invalid {base:?} number: {digits}"))? as i128;
    let value: i128 = if relative {
        current as i128 + sign * mag
    } else {
        mag
    };
    if value < 0 {
        return Err(format!(
            "offset {value} is before the start of the data (0x{len:X} bytes)"
        ));
    }
    let value = value as u64;
    if value > len {
        return Err(format!(
            "offset 0x{value:X} is past the end (length 0x{len:X})"
        ));
    }
    Ok(value)
}

/// Format an offset in a display base (HxD error-message style:
/// uppercase hex without prefix, plain decimal/octal digits).
pub fn fmt_offset_base(v: Offset, base: OffsetBase) -> String {
    match base {
        OffsetBase::Hex => format!("{v:X}"),
        OffsetBase::Decimal => format!("{v}"),
        OffsetBase::Octal => format!("{v:o}"),
    }
}

/// Parse an unsigned magnitude in the given base with HxD's error
/// texts. Leading `+`/`-` characters are ignored (HxD's number
/// parser discards signs; the mode supplies the direction).
pub fn parse_number_hxd(input: &str, base: OffsetBase) -> Result<u64, String> {
    let t = input.trim().trim_start_matches(['+', '-']).trim();
    if t.is_empty() {
        return Err("The entered number is only made of whitespace.".into());
    }
    let (digits, radix) = match base {
        OffsetBase::Hex => {
            let d = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
            let d = d.strip_suffix('h').or_else(|| d.strip_suffix('H')).unwrap_or(d);
            (d, 16)
        }
        OffsetBase::Decimal => (t, 10),
        OffsetBase::Octal => (t, 8),
    };
    if digits.is_empty() {
        return Err("The entered number is only made of whitespace.".into());
    }
    u64::from_str_radix(digits, radix).map_err(|_| "The entered number contains an invalid digit.".to_string())
}

/// How a Go-to offset is resolved (HxD "Offset relative to" radios).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GotoMode {
    Begin,
    Current,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GotoOutcome {
    Target(Offset),
    /// Out-of-range End magnitude: HxD closes the dialog silently
    /// without moving the caret.
    SilentCancel,
}

/// Resolve a Go-to dialog entry the way HxD does (probed live):
/// the magnitude's sign is ignored; Begin = absolute (EOF == len
/// accepted), Current = caret + magnitude, End = (len - 1) -
/// magnitude with overflow silently cancelling. Past-end targets
/// error with "The file does not contain the offset {target}."
pub fn parse_goto(input: &str, caret: Offset, len: Offset, base: OffsetBase, mode: GotoMode) -> Result<GotoOutcome, String> {
    let mag = parse_number_hxd(input, base)? as u128;
    let target: u128 = match mode {
        GotoMode::Begin => mag,
        GotoMode::Current => caret as u128 + mag,
        GotoMode::End => {
            if len == 0 || mag > (len - 1) as u128 {
                return Ok(GotoOutcome::SilentCancel);
            }
            (len - 1) as u128 - mag
        }
    };
    if target > len as u128 {
        return Err(format!(
            "The file does not contain the offset {}.",
            fmt_offset_base(target as u64, base)
        ));
    }
    Ok(GotoOutcome::Target(target as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn doc() -> HexDocument {
        HexDocument::from_memory(b"Hello, World!".to_vec())
    }

    #[test]
    fn read_and_overwrite() {
        let mut d = doc();
        assert_eq!(d.read_range(0, 5).unwrap(), b"Hello");
        assert_eq!(d.read_range(7, 5).unwrap(), b"World");
        assert_eq!(d.read_range(12, 5).unwrap(), b"!"); // clipped at EOF
        d.overwrite(7, b"Rust").unwrap();
        assert_eq!(d.read_range(0, 13).unwrap(), b"Hello, Rustd!");
        assert!(d.is_modified());
        let info = d.read_range_info(7, 4).unwrap();
        assert!(info.iter().all(|i| i.modified));
        // overwriting with identical bytes is a no-op (not modified)
        let mut d2 = doc();
        d2.overwrite(0, b"Hello").unwrap();
        assert!(!d2.is_modified());
    }

    #[test]
    fn ram_pieces_layout() {
        use crate::process::ProcessRegion;
        let regions = vec![
            ProcessRegion { base: 0x10000, end: 0x11000, readable: true, writable: true, committed: true },
            ProcessRegion { base: 0x11000, end: 0x12000, readable: true, writable: false, committed: true },
            ProcessRegion { base: 0x20000, end: 0x21000, readable: false, writable: false, committed: true },
        ];
        let pieces = ram_pieces(&regions, 0x30000, None);
        // gap(0..0x10000 undef) + merged readable(0x10000..0x12000, buf0)
        // + gap(0x12000..0x20000 undef) + unreadable(0x20000..0x21000 undef)
        // + tail(0x21000..0x30000 undef)
        assert_eq!(pieces.len(), 5);
        assert!(pieces[0].undefined && pieces[0].len == 0x10000);
        assert!(!pieces[1].undefined && pieces[1].buf == 0 && pieces[1].start == 0x10000 && pieces[1].len == 0x2000);
        assert!(pieces[2].undefined && pieces[2].len == 0xE000);
        assert!(pieces[3].undefined && pieces[3].len == 0x1000);
        assert!(pieces[4].undefined && pieces[4].len == 0xF000);
        assert_eq!(pieces.iter().map(|p| p.len).sum::<u64>(), 0x30000);
        // Selective: keep only the second readable region; the
        // first becomes its own undefined piece (no merging).
        let pieces = ram_pieces(&regions, 0x30000, Some(&[0x11000]));
        assert_eq!(pieces.len(), 6);
        assert!(pieces[0].undefined && pieces[0].len == 0x10000);
        assert!(pieces[1].undefined && pieces[1].len == 0x1000);
        assert!(!pieces[2].undefined && pieces[2].buf == 0 && pieces[2].start == 0x11000 && pieces[2].len == 0x1000);
        assert!(pieces[3].undefined && pieces[3].len == 0xE000);
        assert_eq!(pieces.iter().map(|p| p.len).sum::<u64>(), 0x30000);
    }

    #[test]
    fn ram_fixed_size_guards() {
        let mut d = doc();
        d.ram = Some((4242, "fake.exe".into()));
        assert!(d.is_ram());
        // Size-changing ops refused; same-size overwrite allowed.
        assert!(matches!(d.insert(0, b"X"), Err(DocError::FixedSize)));
        assert!(matches!(d.delete(0, 1), Err(DocError::FixedSize)));
        assert!(matches!(d.replace(0, 1, b"XY"), Err(DocError::FixedSize)));
        assert!(matches!(d.replace(0, 2, b"X"), Err(DocError::FixedSize)));
        d.replace(0, 1, b"J").unwrap();
        assert_eq!(d.read_range(0, 5).unwrap(), b"Jello");
        d.overwrite(0, b"Hello").unwrap();
        assert_eq!(d.read_range(0, 5).unwrap(), b"Hello");
        // Flush against a read-only base fails cleanly, doc stays put.
        assert!(d.flush_ram().is_err());
    }

    #[test]
    fn display_row_mapping() {
        let d = HexDocument::from_sparse(vec![
            (0, b"AB".to_vec()),
            (0x100, b"CD".to_vec()),
        ]);
        assert_eq!(d.defined_ranges(), vec![(0, 2), (0x100, 2)]);
        // Mapped-sections-only view: header + data row per defined
        // run; the undefined gap @2 contributes NO rows.
        assert_eq!(d.display_row_count(16), 4);
        assert!(d.display_row_is_header_exp(16, 0, &[]));
        assert!(!d.display_row_is_header_exp(16, 1, &[]));
        assert!(d.display_row_is_header_exp(16, 2, &[]));
        assert_eq!(d.display_row_offset(16, 0), Some(0)); // header @0
        assert_eq!(d.display_row_offset(16, 1), Some(0)); // data @0
        assert_eq!(d.display_row_offset(16, 2), Some(0x100)); // header
        assert_eq!(d.display_row_offset(16, 3), Some(0x100)); // data
        assert_eq!(d.display_row_offset(16, 4), None);
        assert_eq!(d.offset_display_row(16, 0), 1); // data row (expanded)
        assert_eq!(d.offset_display_row(16, 0x50), 2); // gap -> next header
        assert_eq!(d.offset_display_row(16, 0x105), 3);
        assert_eq!(d.offset_display_row(16, 0x9999), 3); // past end -> last row
        assert_eq!(d.undefined_range_at(0x50), Some((2, 0xFE)));
        assert_eq!(d.defined_range_at(0x101), Some((0x100, 2)));
        assert_eq!(d.defined_range_at(0x50), None);
        // Collapsing section @0 leaves only its header row.
        let col = [0u64];
        assert_eq!(d.display_row_count_exp(16, &col), 3);
        assert_eq!(d.offset_display_row_exp(16, 0, &col), 0); // header
        assert_eq!(d.offset_display_row_exp(16, 0x105, &col), 2);
    }

    #[test]
    fn display_row_mapping_collapsed_aligned() {
        let d = HexDocument::from_sparse(vec![
            (0, vec![0xAA; 16]),
            (0x100, b"CD".to_vec()),
        ]);
        let col = [0u64];
        // Collapsed section @0: header only. Expanded @0x100:
        // header + data. Gap @0x10..0x100 never shown.
        assert_eq!(d.display_row_count_exp(16, &col), 3);
        assert_eq!(d.display_row_offset_exp(16, 0, &col), Some(0));
        assert_eq!(d.display_row_offset_exp(16, 1, &col), Some(0x100));
        assert_eq!(d.display_row_offset_exp(16, 2, &col), Some(0x100));
        assert_eq!(d.display_row_offset_exp(16, 3, &col), None);
        assert!(d.display_row_is_header_exp(16, 0, &col));
        assert!(d.display_row_is_header_exp(16, 1, &col));
        assert!(!d.display_row_is_header_exp(16, 2, &col));
        assert_eq!(d.offset_display_row_exp(16, 0x05, &col), 0); // collapsed -> header
        assert_eq!(d.offset_display_row_exp(16, 0x50, &col), 1); // gap -> next header
        assert_eq!(d.offset_display_row_exp(16, 0x105, &col), 2);
        assert_eq!(d.defined_range_at(0x05), Some((0, 16)));
        assert_eq!(d.undefined_range_at(0x50), Some((0x10, 0xF0)));
    }

    #[test]
    fn insert_delete_undo_redo() {
        let mut d = doc();
        d.insert(5, b"!!!").unwrap();
        assert_eq!(d.read_range(0, 16).unwrap(), b"Hello!!!, World!");
        d.delete(0, 7).unwrap();
        assert_eq!(d.read_range(0, 9).unwrap(), b"!, World!");
        assert!(d.undo().is_some());
        assert_eq!(d.read_range(0, 16).unwrap(), b"Hello!!!, World!");
        assert!(d.undo().is_some());
        assert_eq!(d.read_range(0, 13).unwrap(), b"Hello, World!");
        assert!(!d.is_modified());
        assert!(d.redo().is_some());
        assert_eq!(d.read_range(5, 3).unwrap(), b"!!!");
    }

    #[test]
    fn group_is_one_undo_step() {
        let mut d = doc();
        d.begin_group();
        d.overwrite(0, b"J").unwrap();
        d.overwrite(1, b"a").unwrap();
        d.end_group();
        assert_eq!(d.read_range(0, 2).unwrap(), b"Ja");
        let _ = d.undo();
        assert_eq!(d.read_range(0, 13).unwrap(), b"Hello, World!");
    }

    #[test]
    fn undo_hint_restores_caret_location() {
        let mut d = doc();
        d.set_edit_hint(7, 1);
        d.overwrite(7, b"Rust").unwrap();
        assert_eq!(d.undo(), Some(Some((7, 1))));
        assert_eq!(d.redo(), Some(Some((7, 1))));
        // grouped edit: hint set before begin_group is carried by the group
        let mut d2 = doc();
        d2.set_edit_hint(0, 1);
        d2.begin_group();
        d2.overwrite(0, b"J").unwrap();
        d2.overwrite(1, b"a").unwrap();
        d2.end_group();
        assert_eq!(d2.undo(), Some(Some((0, 1))));
    }

    #[test]
    fn fill_and_append() {
        let mut d = HexDocument::from_memory(vec![0u8, 0, 0, 0]);
        d.fill(1, 2, &[0xAB]).unwrap();
        assert_eq!(d.read_range(0, 4).unwrap(), vec![0, 0xAB, 0xAB, 0]);
        d.insert(d.len(), &[1, 2]).unwrap();
        assert_eq!(d.len(), 6);
    }

    #[test]
    fn sparse_document_has_undefined_holes() {
        let d = HexDocument::from_sparse(vec![(0, vec![1, 2]), (4, vec![5])]);
        assert_eq!(d.len(), 5);
        assert_eq!(d.read_range(0, 5).unwrap(), vec![1, 2, 0, 0, 5]);
        assert!(d.is_undefined(2));
        assert!(!d.is_undefined(4));
        let info = d.read_range_info(0, 5).unwrap();
        assert!(info[2].undefined && !info[0].undefined);
    }

    #[test]
    fn save_roundtrip_through_file() {
        let dir = std::env::temp_dir().join("hhd-core-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("roundtrip.bin");
        let _ = std::fs::remove_file(&path); // idempotent across test runs
        let mut d = HexDocument::open_path(&path).unwrap_or_else(|_| {
            let mut x = HexDocument::new_empty();
            x.save_as(&path).unwrap();
            x
        });
        d.insert(0, b"abc").unwrap();
        // also exercise save() over an existing file (rename-over path)
        d.save().unwrap();
        assert!(!d.is_modified());
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        let mut d2 = HexDocument::open_path(&path).unwrap();
        d2.overwrite(1, b"Z").unwrap();
        d2.save().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"aZc");
        // streaming write_to agrees
        let mut buf = Vec::new();
        d2.write_to(&mut Cursor::new(&mut buf)).unwrap();
        assert_eq!(buf, b"aZc");
    }

    #[test]
    fn save_preserves_undo_history() {
        let dir = std::env::temp_dir().join("hhd-core-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("undo-save.bin");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, b"abc").unwrap();
        let mut d = HexDocument::open_path(&path).unwrap();
        d.overwrite(1, b"Z").unwrap();
        assert!(d.is_modified());
        d.save().unwrap();
        assert!(!d.is_modified());
        assert_eq!(std::fs::read(&path).unwrap(), b"aZc");
        // Undo after save: back to pre-edit bytes, modified again.
        assert!(d.undo().is_some());
        assert_eq!(d.read_range(0, 3).unwrap(), b"abc");
        assert!(d.is_modified());
        // Redo returns to the saved state (unmodified again).
        assert!(d.redo().is_some());
        assert_eq!(d.read_range(0, 3).unwrap(), b"aZc");
        assert!(!d.is_modified());
        // Save As to a new path also preserves undo.
        let path2 = dir.join("undo-save-as.bin");
        let _ = std::fs::remove_file(&path2);
        d.overwrite(0, b"Y").unwrap();
        d.save_as(&path2).unwrap();
        assert_eq!(std::fs::read(&path2).unwrap(), b"YZc");
        assert!(d.undo().is_some());
        assert_eq!(d.read_range(0, 3).unwrap(), b"aZc");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&path2);
    }

    #[test]
    fn write_range_partial() {
        let mut d = doc();
        d.overwrite(7, b"Rust").unwrap();
        let mut buf = Vec::new();
        d.write_range(7, 4, &mut std::io::Cursor::new(&mut buf)).unwrap();
        assert_eq!(buf, b"Rust");
        let mut buf2 = Vec::new();
        d.write_range(11, 100, &mut std::io::Cursor::new(&mut buf2)).unwrap();
        assert_eq!(buf2, b"d!");
    }

    #[test]
    fn goto_expressions() {
        use OffsetBase::*;
        assert_eq!(parse_offset_expr("100", 0, 0x1000, Hex).unwrap(), 0x100);
        assert_eq!(parse_offset_expr("0x1F4h", 0, 0x1000, Hex).unwrap(), 0x1F4);
        assert_eq!(parse_offset_expr("500", 0, 0x1000, Decimal).unwrap(), 500);
        assert_eq!(parse_offset_expr("+10", 0x100, 0x1000, Hex).unwrap(), 0x110);
        assert_eq!(parse_offset_expr("-20", 0x100, 0x1000, Hex).unwrap(), 0xE0);
        assert!(parse_offset_expr("-9999", 0, 0x1000, Hex).is_err());
        assert!(parse_offset_expr("99999", 0, 0x1000, Hex).is_err());
        assert!(parse_offset_expr("xyz", 0, 0x1000, Decimal).is_err());
    }

    #[test]
    fn goto_hxd_semantics() {
        use GotoOutcome::*;
        use OffsetBase::*;
        // Begin: signs ignored (magnitude absolute), EOF accepted.
        assert_eq!(parse_goto("-5", 0x50, 0x100, Hex, GotoMode::Begin), Ok(Target(5)));
        assert_eq!(parse_goto("+5", 0x50, 0x100, Hex, GotoMode::Begin), Ok(Target(5)));
        assert_eq!(parse_goto("100", 0, 0x100, Hex, GotoMode::Begin), Ok(Target(0x100)));
        // Current: sign ignored, caret + magnitude.
        assert_eq!(parse_goto("-10", 0x50, 0x100, Hex, GotoMode::Current), Ok(Target(0x60)));
        assert_eq!(parse_goto("10", 0x50, 0x100, Hex, GotoMode::Current), Ok(Target(0x60)));
        // End: (len - 1) - magnitude; overflow silently cancels.
        assert_eq!(parse_goto("0", 0, 0x100, Hex, GotoMode::End), Ok(Target(0xFF)));
        assert_eq!(parse_goto("10", 0, 0x100, Hex, GotoMode::End), Ok(Target(0xEF)));
        assert_eq!(parse_goto("100", 0, 0x100, Hex, GotoMode::End), Ok(SilentCancel));
        // Error texts (HxD): past-end shows the target in the base.
        assert_eq!(
            parse_goto("3F", 0, 0x3E, Hex, GotoMode::Begin),
            Err("The file does not contain the offset 3F.".into())
        );
        assert_eq!(
            parse_goto("63", 0, 62, Decimal, GotoMode::Begin),
            Err("The file does not contain the offset 63.".into())
        );
        assert_eq!(
            parse_goto("100", 0x25, 0x3E, Hex, GotoMode::Current),
            Err("The file does not contain the offset 125.".into())
        );
        assert_eq!(
            parse_goto("  ", 0, 0x100, Hex, GotoMode::Begin),
            Err("The entered number is only made of whitespace.".into())
        );
        assert_eq!(
            parse_goto("ZZ", 0, 0x100, Hex, GotoMode::Begin),
            Err("The entered number contains an invalid digit.".into())
        );
    }
}
