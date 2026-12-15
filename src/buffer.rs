//! Text storage for every open editor tab.
//!
//! ## The problem
//! A typical editor reads the whole file, decodes it and builds a line
//! structure before showing anything. For a 2 GB server log that means
//! seconds of waiting and gigabytes of RAM. kernway wants the first screen
//! instantly, whatever the size, while still being a normal editor for normal
//! files.
//!
//! ## Two storage strategies ([`Storage`])
//! * **Rope** (files ≤ [`LARGE_FILE_BYTES`], 48 MB): the file is read fully
//!   into a `ropey::Rope`. Ropes are balanced trees of text chunks, so
//!   inserts/deletes anywhere are O(log n), line ↔ char conversions are cheap,
//!   and cloning shares structure — which makes every undo snapshot nearly
//!   free ([`Snapshot`]).
//! * **Memory map** (larger files, read-only): [`MappedText`] asks the OS to map
//!   the file into the address space. Nothing is read up front; the OS pages in
//!   only what is touched, so opening is O(1) (< 1 ms for 2 GB) and memory use
//!   is bounded by what the page cache decides to keep.
//!
//! ## The sparse line index
//! A mapped file has no notion of lines, so to jump to line N we need to know
//! where it starts. Storing every line offset would cost 8 bytes × tens of
//! millions of lines; instead a background `line-index` thread records only
//! every 64th line start (`CHECKPOINT`). Finding line N = look up checkpoint
//! N/64, then scan at most 63 newlines forward with SIMD `memchr` — a few
//! hundred bytes, invisible per frame. The index costs 1/64 of the dense one
//! and builds at memory bandwidth (~0.4 s for 2 GB). It is published chunk by
//! chunk, so the top of the file is navigable immediately and the line count
//! grows while the user is already reading.
//!
//! ## Search
//! [`find`] handles both storages: ropes are searched as a string; mapped files
//! use `memchr::memmem` (SIMD) directly on the bytes, with an ASCII
//! case-insensitive variant that lowercases fixed-size chunks into a scratch
//! buffer. [`find_mapped`] is safe to run on a background thread so the UI
//! stays responsive during a multi-GB scan.
//!
//! The editor widget (`editor.rs`) only talks to [`Document`] and never needs
//! to know which storage is behind it.

use anyhow::{Context, Result};
use memmap2::Mmap;
use ropey::Rope;
use std::borrow::Cow;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

// ---- Constants ----

/// Files bigger than this open in read-only "large file" mode.
pub const LARGE_FILE_BYTES: u64 = 48 * 1024 * 1024;
/// Lines longer than this are truncated for display (minified JSON, giant log lines…).
pub const MAX_DISPLAY_LINE: usize = 8_000;
/// One checkpoint every N lines in the sparse line index.
const CHECKPOINT: u64 = 64;

/// A document version no other document, and no other state of this one,
/// has had. Versions used to count from 0 per document, so a file reloaded
/// from disk (a new document, version 0) matched what caches keyed by version
/// had kept for the old text: the Markdown preview showed the file before it
/// was changed and refreshed.
fn next_version() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// ---- Storage kinds ----

/// Backing store of a [`Document`].
pub enum Storage {
    /// Editable in-memory text (files up to [`LARGE_FILE_BYTES`]).
    Rope(Rope),
    /// Read-only memory-mapped file (larger files).
    Mapped(Arc<MappedText>),
}

/// A memory-mapped file plus a sparse line index that a background thread
/// fills in. All counters are atomics so the UI can read them while indexing
/// is still running.
pub struct MappedText {
    /// The raw file bytes.
    pub mmap: Mmap,
    /// Byte offset of every CHECKPOINT-th line start.
    checkpoints: RwLock<Vec<u64>>,
    /// Number of '\n' found so far.
    newlines: AtomicU64,
    /// Bytes scanned so far.
    scanned: AtomicU64,
    /// Set once the whole file has been indexed.
    pub done: AtomicBool,
}

impl MappedText {
    /// Map `path` and start the `line-index` thread. `on_progress` is called
    /// after each indexed chunk (typically to request a UI repaint).
    pub fn open(path: &Path, on_progress: impl Fn() + Send + 'static) -> Result<Arc<Self>> {
        let f = File::open(path).with_context(|| format!("open {}", path.display()))?;
        // SAFETY: the file may change underneath us; we only ever read bytes and
        // tolerate garbage (lossy UTF-8), which is the standard trade-off for viewers.
        let mmap = unsafe { Mmap::map(&f)? };
        #[cfg(unix)]
        let _ = mmap.advise(memmap2::Advice::Sequential);
        let mt = Arc::new(MappedText {
            mmap,
            checkpoints: RwLock::new(vec![0]),
            newlines: AtomicU64::new(0),
            scanned: AtomicU64::new(0),
            done: AtomicBool::new(false),
        });
        let worker = mt.clone();
        std::thread::Builder::new().name("line-index".into()).spawn(move || {
            worker.index(on_progress);
        })?;
        Ok(mt)
    }

    /// Background worker: count newlines chunk by chunk with SIMD `memchr`,
    /// publishing checkpoints after every chunk so lines near the top of the
    /// file are addressable long before the scan finishes.
    fn index(&self, on_progress: impl Fn()) {
        const CHUNK: usize = 16 * 1024 * 1024;
        let data = &self.mmap[..];
        let mut nl = 0u64;
        let mut local: Vec<u64> = Vec::new();
        let mut pos = 0usize;
        while pos < data.len() {
            let end = (pos + CHUNK).min(data.len());
            for i in memchr::memchr_iter(b'\n', &data[pos..end]) {
                nl += 1;
                if nl.is_multiple_of(CHECKPOINT) {
                    local.push((pos + i + 1) as u64);
                }
            }
            pos = end;
            self.checkpoints.write().unwrap().append(&mut local);
            self.newlines.store(nl, Ordering::Release);
            self.scanned.store(pos as u64, Ordering::Release);
            on_progress();
        }
        self.done.store(true, Ordering::Release);
        on_progress();
    }

    /// File size in bytes.
    pub fn len(&self) -> u64 {
        self.mmap.len() as u64
    }

    /// Fraction of the file indexed (0..=1).
    pub fn progress(&self) -> f32 {
        if self.mmap.is_empty() {
            1.0
        } else {
            self.scanned.load(Ordering::Acquire) as f32 / self.mmap.len() as f32
        }
    }

    /// Number of lines known so far. While indexing, the partial last line is
    /// not counted yet; once done, the text after the last `\n` counts as a line.
    pub fn line_count(&self) -> usize {
        let n = self.newlines.load(Ordering::Acquire) as usize;
        if self.done.load(Ordering::Acquire) { n + 1 } else { n.max(1) }
    }

    /// Byte range of line `i` (without the trailing newline or `\r`).
    /// Jumps to the nearest checkpoint, then scans at most 63 newlines forward.
    /// Lines beyond the indexed region return an empty range at end of file.
    pub fn line_range(&self, i: usize) -> (usize, usize) {
        let data = &self.mmap[..];
        let cp = (i as u64 / CHECKPOINT) as usize;
        let mut start = {
            let cps = self.checkpoints.read().unwrap();
            match cps.get(cp) {
                Some(&o) => o as usize,
                None => return (data.len(), data.len()),
            }
        };
        let mut skip = i as u64 % CHECKPOINT;
        while skip > 0 {
            match memchr::memchr(b'\n', &data[start..]) {
                Some(p) => start += p + 1,
                None => return (data.len(), data.len()),
            }
            skip -= 1;
        }
        let end = memchr::memchr(b'\n', &data[start..]).map(|p| start + p).unwrap_or(data.len());
        let end = if end > start && data[end - 1] == b'\r' { end - 1 } else { end };
        (start, end)
    }

    /// Text of line `i`, lossily decoded. Very long lines are cut at roughly
    /// [`MAX_DISPLAY_LINE`] characters (4 bytes per char worst case).
    pub fn line(&self, i: usize) -> Cow<'_, str> {
        let (s, e) = self.line_range(i);
        let e = e.min(s + MAX_DISPLAY_LINE * 4);
        String::from_utf8_lossy(&self.mmap[s..e])
    }

    /// Line number containing byte offset `off`.
    pub fn line_of_offset(&self, off: usize) -> usize {
        let cps = self.checkpoints.read().unwrap();
        let idx = match cps.binary_search(&(off as u64)) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let base = cps[idx] as usize;
        drop(cps);
        idx * CHECKPOINT as usize + memchr::memchr_iter(b'\n', &self.mmap[base..off.min(self.mmap.len())]).count()
    }
}

// ---- Document: the editor-facing API ----

/// Snapshot used for undo/redo (Rope clones share structure, so this is cheap).
#[derive(Clone)]
pub struct Snapshot {
    pub rope: Rope,
    pub cursor: (usize, usize),
}

/// The content of one editor tab, independent of how it is stored.
pub struct Document {
    pub storage: Storage,
    /// Modified since the last load/save.
    pub dirty: bool,
    /// Bumped on every change; lets caches (e.g. highlighting) detect staleness.
    pub version: u64,
    pub undo: Vec<Snapshot>,
    pub redo: Vec<Snapshot>,
    /// The text as last opened or saved: undoing back to it is not a change
    /// (IntelliJ drops the `*` then). A rope clone shares its chunks.
    saved: Option<Rope>,
    /// Kind of the previous edit (0 = never merge); see [`Document::checkpoint`].
    pub last_edit_kind: u8,
    /// Time of the previous edit, in seconds (egui clock).
    pub last_edit_time: f64,
}

impl Document {
    /// A new, empty editable document.
    pub fn empty() -> Self {
        Self::from_rope(Rope::new())
    }

    /// An editable document holding `text` (tests, generated content).
    pub fn from_text(text: &str) -> Self {
        Self::from_rope(Rope::from_str(text))
    }

    fn from_rope(r: Rope) -> Self {
        Self {
            saved: Some(r.clone()),
            storage: Storage::Rope(r),
            dirty: false,
            version: next_version(),
            undo: vec![],
            redo: vec![],
            last_edit_kind: 0,
            last_edit_time: 0.0,
        }
    }

    /// Load `path`: into a rope if it is small enough, otherwise memory-mapped
    /// (read-only). Invalid UTF-8 is replaced rather than rejected.
    pub fn open(path: &Path, on_progress: impl Fn() + Send + 'static) -> Result<Self> {
        let size = std::fs::metadata(path)?.len();
        if size > LARGE_FILE_BYTES {
            let m = MappedText::open(path, on_progress)?;
            return Ok(Self { storage: Storage::Mapped(m), ..Self::empty() });
        }
        let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        };
        // Normalise CRLF so cursor math stays simple; saved back with LF.
        let text = if text.contains("\r\n") { text.replace("\r\n", "\n") } else { text };
        Ok(Self::from_rope(Rope::from_str(&text)))
    }

    /// Large (memory-mapped) files cannot be edited.
    pub fn is_read_only(&self) -> bool {
        matches!(self.storage, Storage::Mapped(_))
    }

    pub fn line_count(&self) -> usize {
        match &self.storage {
            Storage::Rope(r) => r.len_lines(),
            Storage::Mapped(m) => m.line_count(),
        }
    }

    /// Line text without the trailing newline.
    pub fn line(&self, i: usize) -> Cow<'_, str> {
        match &self.storage {
            Storage::Rope(r) => {
                if i >= r.len_lines() {
                    return Cow::Borrowed("");
                }
                let l = r.line(i);
                let mut s: Cow<str> = l.into();
                let t = s.trim_end_matches(['\n', '\r']).len();
                if t != s.len() {
                    s.to_mut().truncate(t);
                }
                s
            }
            Storage::Mapped(m) => m.line(i),
        }
    }

    /// Number of chars in line `i` (excluding newline).
    pub fn line_len(&self, i: usize) -> usize {
        match &self.storage {
            Storage::Rope(r) => {
                if i >= r.len_lines() {
                    return 0;
                }
                let l = r.line(i);
                let mut n = l.len_chars();
                while n > 0 && matches!(l.char(n - 1), '\n' | '\r') {
                    n -= 1;
                }
                n
            }
            Storage::Mapped(m) => m.line(i).chars().count(),
        }
    }

    /// The rope, if this document is editable.
    pub fn rope(&self) -> Option<&Rope> {
        match &self.storage {
            Storage::Rope(r) => Some(r),
            _ => None,
        }
    }

    /// Convert a (line, column) position to a rope char index, clamping both.
    /// Panics on a read-only document.
    pub fn char_idx(&self, line: usize, col: usize) -> usize {
        let r = self.rope().expect("editable");
        let line = line.min(r.len_lines().saturating_sub(1));
        r.line_to_char(line) + col.min(self.line_len(line))
    }

    /// Inverse of [`Document::char_idx`]. Panics on a read-only document.
    pub fn pos_of_char(&self, idx: usize) -> (usize, usize) {
        let r = self.rope().expect("editable");
        let idx = idx.min(r.len_chars());
        let line = r.char_to_line(idx);
        (line, idx - r.line_to_char(line))
    }

    /// Record an undo point. Consecutive edits of the same kind within 1s are
    /// merged (so typing a word is one undo step); `kind == 0` always records.
    /// History is capped at 500 snapshots.
    pub fn checkpoint(&mut self, kind: u8, now: f64, cursor: (usize, usize)) {
        let Some(r) = self.rope() else { return };
        if kind == 0 || kind != self.last_edit_kind || now - self.last_edit_time > 1.0 {
            let snap = Snapshot { rope: r.clone(), cursor };
            self.undo.push(snap);
            if self.undo.len() > 500 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit_kind = kind;
        self.last_edit_time = now;
    }

    /// Insert `s` at a char index (no-op on read-only documents).
    pub fn insert(&mut self, char_idx: usize, s: &str) {
        // An empty insert is not an edit (it must not mark the file modified).
        if s.is_empty() {
            return;
        }
        if let Storage::Rope(r) = &mut self.storage {
            r.insert(char_idx.min(r.len_chars()), s);
            self.touch();
        }
    }

    /// Remove the chars between `from` and `to` (either order, clamped).
    pub fn remove(&mut self, from: usize, to: usize) {
        if let Storage::Rope(r) = &mut self.storage {
            let (a, b) = (from.min(to).min(r.len_chars()), from.max(to).min(r.len_chars()));
            if a < b {
                r.remove(a..b);
                self.touch();
            }
        }
    }

    /// The text is what was last opened or saved.
    fn is_saved_text(&self) -> bool {
        match (&self.storage, &self.saved) {
            (Storage::Rope(r), Some(s)) => r.len_chars() == s.len_chars() && r == s,
            _ => false,
        }
    }

    fn touch(&mut self) {
        self.dirty = true;
        self.version = next_version();
    }

    /// Restore the previous snapshot; returns the cursor to restore.
    /// `cursor` is the current position, saved for redo.
    pub fn undo(&mut self, cursor: (usize, usize)) -> Option<(usize, usize)> {
        let snap = self.undo.pop()?;
        if let Storage::Rope(r) = &mut self.storage {
            self.redo.push(Snapshot { rope: r.clone(), cursor });
            *r = snap.rope;
        }
        self.last_edit_kind = 0;
        self.touch();
        self.dirty = !self.is_saved_text();
        Some(snap.cursor)
    }

    /// Re-apply an undone snapshot; returns the cursor to restore.
    pub fn redo(&mut self, cursor: (usize, usize)) -> Option<(usize, usize)> {
        let snap = self.redo.pop()?;
        if let Storage::Rope(r) = &mut self.storage {
            self.undo.push(Snapshot { rope: r.clone(), cursor });
            *r = snap.rope;
        }
        self.last_edit_kind = 0;
        self.touch();
        self.dirty = !self.is_saved_text();
        Some(snap.cursor)
    }

    /// Write the document to `path` atomically (temp file + rename), with LF
    /// line endings. Fails for read-only documents.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        let Storage::Rope(r) = &self.storage else {
            anyhow::bail!("large files are opened read-only");
        };
        let tmp = path.with_extension("kernway-tmp");
        {
            let mut f = std::io::BufWriter::new(File::create(&tmp)?);
            r.write_to(&mut f)?;
            use std::io::Write;
            f.flush()?;
        }
        std::fs::rename(&tmp, path)?;
        self.dirty = false;
        self.saved = Some(r.clone());
        Ok(())
    }

    /// Size of the text in bytes.
    pub fn len_bytes(&self) -> u64 {
        match &self.storage {
            Storage::Rope(r) => r.len_bytes() as u64,
            Storage::Mapped(m) => m.len(),
        }
    }
}

// ---- Search ----

/// Find the next occurrence of `needle` at or after (line, col); wraps around.
/// Returns (line, col_chars, len_chars).
pub fn find(doc: &Document, needle: &str, from: (usize, usize), case_sensitive: bool) -> Option<(usize, usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    match &doc.storage {
        Storage::Rope(r) => {
            let hay: String = r.to_string();
            let (hay, nd) = if case_sensitive {
                (Cow::Borrowed(hay.as_str()), Cow::Borrowed(needle))
            } else {
                (Cow::Owned(hay.to_lowercase()), Cow::Owned(needle.to_lowercase()))
            };
            // Byte offset of start position (lowercasing can shift bytes for exotic chars; acceptable).
            let start_char = doc.char_idx(from.0, from.1).min(r.len_chars());
            let start = r.char_to_byte(start_char).min(hay.len());
            let at = hay[start..]
                .find(nd.as_ref())
                .map(|p| p + start)
                .or_else(|| hay[..start].find(nd.as_ref()))?;
            let at = floor_char_boundary(&hay, at).min(r.len_bytes());
            let ci = r.byte_to_char(at);
            let (l, c) = doc.pos_of_char(ci);
            Some((l, c, needle.chars().count()))
        }
        Storage::Mapped(m) => find_mapped(m, needle, from, case_sensitive),
    }
}

/// Search a memory-mapped file. Safe to call from a background thread.
pub fn find_mapped(m: &MappedText, needle: &str, from: (usize, usize), case_sensitive: bool) -> Option<(usize, usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    let data = &m.mmap[..];
    let (s, _) = m.line_range(from.0);
    let line_text = m.line(from.0);
    let col_bytes: usize = line_text.chars().take(from.1).map(|c| c.len_utf8()).sum();
    let start = (s + col_bytes).min(data.len());
    let hit = if case_sensitive {
        let f = memchr::memmem::Finder::new(needle.as_bytes());
        f.find(&data[start..]).map(|p| p + start).or_else(|| f.find(&data[..start]))
    } else {
        find_ascii_ci(data, needle.as_bytes(), start)
    }?;
    let line = m.line_of_offset(hit);
    let (ls, _) = m.line_range(line);
    let col = String::from_utf8_lossy(&data[ls..hit]).chars().count();
    Some((line, col, needle.chars().count()))
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Case-insensitive (ASCII) search: lowercase fixed-size chunks into a scratch
/// buffer and run SIMD memmem on them — speed independent of letter frequency.
fn find_ascii_ci(data: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    const CHUNK: usize = 4 << 20;
    let lower = needle.to_ascii_lowercase();
    let finder = memchr::memmem::Finder::new(&lower);
    let overlap = lower.len().saturating_sub(1);
    let mut buf = Vec::with_capacity(CHUNK + overlap);
    let mut scan = |from: usize, to: usize| -> Option<usize> {
        let mut pos = from;
        while pos < to {
            let end = (pos + CHUNK + overlap).min(data.len());
            buf.clear();
            buf.extend(data[pos..end].iter().map(u8::to_ascii_lowercase));
            if let Some(i) = finder.find(&buf) {
                if pos + i < to {
                    return Some(pos + i);
                }
            }
            pos += CHUNK;
        }
        None
    };
    scan(start, data.len()).or_else(|| scan(0, start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn mapped_line_index() {
        let dir = std::env::temp_dir().join(format!("kernway-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.log");
        let mut f = File::create(&p).unwrap();
        for i in 0..1000 {
            writeln!(f, "line {i} INFO hello\r").unwrap();
        }
        write!(f, "tail-no-newline ERROR boom").unwrap();
        drop(f);
        let m = MappedText::open(&p, || {}).unwrap();
        while !m.done.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        assert_eq!(m.line_count(), 1001);
        assert_eq!(m.line(0), "line 0 INFO hello");
        assert_eq!(m.line(64), "line 64 INFO hello");
        assert_eq!(m.line(999), "line 999 INFO hello");
        assert_eq!(m.line(1000), "tail-no-newline ERROR boom");
        let (s, _) = m.line_range(777);
        assert_eq!(m.line_of_offset(s + 3), 777);

        let doc = Document { storage: Storage::Mapped(m), ..Document::empty() };
        assert_eq!(find(&doc, "error", (5, 0), false), Some((1000, 16, 5)));
        assert_eq!(find(&doc, "line 500 ", (0, 0), true), Some((500, 0, 9)));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rope_edit_undo_find() {
        let mut d = Document::from_rope(Rope::from_str("hello\nworld\n"));
        assert_eq!(d.line_count(), 3);
        assert_eq!(d.line(1), "world");
        d.checkpoint(1, 0.0, (0, 0));
        let i = d.char_idx(1, 5);
        d.insert(i, "!!");
        assert_eq!(d.line(1), "world!!");
        assert_eq!(find(&d, "WORLD", (0, 3), false), Some((1, 0, 5)));
        assert_eq!(d.undo((1, 7)), Some((0, 0)));
        assert_eq!(d.line(1), "world");
    }
}
