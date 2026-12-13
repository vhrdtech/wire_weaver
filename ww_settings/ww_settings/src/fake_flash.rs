//! [FakeFlash]: NOR flash in RAM for tests, with power cuts at any word write or erased byte, ECC words, and a
//! hard error on a second write to a word.
//!
//! A power cut is armed with [cut_after](FakeFlash::cut_after)`(steps)`: one step is one word written or one byte
//! erased. The step that runs out is left half done, every operation after it fails with
//! [FakeError::PowerCut] until [power_on](FakeFlash::power_on), which keeps the contents, as a reboot does.
//! [cut_between](FakeFlash::cut_between)`(steps)` cuts after that step is done and before the next one starts:
//! between two words, or between two erases.
//!
//! - A cut word write clears a random part of the bits it was going to clear (programming only turns 1s into 0s).
//! - A cut erase leaves the bytes before the cut erased, the byte at the cut a random mix of old bits and 1s, and
//!   the rest untouched, in the [EraseOrder] chosen (real flash doesn't promise any order).
//! - With [ecc](FakeFlash::ecc) on (STM32G0: 8-byte words, STM32H7: 32-byte words), a word a cut left half
//!   written or half erased reads as all zeros: what an ECC-aware flash driver returns for a word with an
//!   uncorrectable error, instead of a fault (see the docs page). Off: the half-done bits read as they are.
//! - A cut erase leaves a word that reads all `0xff` erased (an erase of erased cells stays erased).
//! - With `ecc`, a write to a word that isn't erased, written or not, is [FakeError::NotErased]: the STM32G0/H7
//!   flash controllers refuse it (G0 `PROGERR`), and a second write would corrupt the ECC. Without `ecc` such a
//!   write clears bits, as on the STM32F4, and is counted in [Stats::rewrites].

use embedded_storage_async::nor_flash::{
    ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

/// Order in which an erase clears a page's bytes, which matters only for a cut erase.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EraseOrder {
    /// First byte first.
    Forward,
    /// Last byte first.
    Backward,
    /// All bytes at once, as a real sector erase: at a cut after `k` of `n` steps, each byte is erased with
    /// probability `k / n`, else left as it was.
    Random,
}

/// Errors of [FakeFlash].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FakeError {
    /// The power is off since a cut.
    PowerCut,
    /// A word was written that isn't erased (written before, or left half done by a cut).
    NotErased(u32),
    /// Address or length not aligned to the word / page.
    NotAligned,
    /// Outside the flash.
    OutOfBounds,
}

impl NorFlashError for FakeError {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            FakeError::NotAligned => NorFlashErrorKind::NotAligned,
            FakeError::OutOfBounds => NorFlashErrorKind::OutOfBounds,
            _ => NorFlashErrorKind::Other,
        }
    }
}

/// What a [FakeFlash] did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub word_writes: u64,
    pub page_erases: u64,
    /// Words written again without an erase in between (only accepted without [ecc](FakeFlash::ecc), and only
    /// when the write clears bits: what non-ECC flash such as the STM32F4's does).
    pub rewrites: u64,
    /// Steps taken: words written and bytes erased.
    pub steps: u64,
}

/// NOR flash in RAM: `WORD` bytes written at once (the write and ECC unit), `PAGE` bytes erased at once,
/// addresses from `base`.
#[derive(Clone)]
pub struct FakeFlash<const WORD: usize, const PAGE: usize> {
    base: u32,
    data: Vec<u8>,
    /// per word: written since its erase, or left half done (can't be written)
    used: Vec<bool>,
    /// per word: ECC broken by a cut
    broken: Vec<bool>,
    /// Broken words read as zeros (ECC flash with an ECC-aware driver).
    pub ecc: bool,
    pub erase_order: EraseOrder,
    budget: Option<u64>,
    /// The step that runs out is done, not left half done
    clean_cut: bool,
    off: bool,
    stats: Stats,
    rng: u64,
    ops: Option<Vec<FlashOp>>,
}

/// How far a step got.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Step {
    Done,
    /// The power was cut during it.
    Half,
    /// The power was off before it.
    NotStarted,
}

/// One operation a [FakeFlash] was asked to do, see [FakeFlash::record_ops].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlashOp {
    /// Erase the pages in `from..to`.
    Erase { from: u32, to: u32 },
    /// Program `bytes` at `offset`.
    Write { offset: u32, bytes: Vec<u8> },
}

impl<const WORD: usize, const PAGE: usize> FakeFlash<WORD, PAGE> {
    /// `pages` erased pages at `base`.
    pub fn new(base: u32, pages: usize) -> Self {
        assert!(PAGE.is_multiple_of(WORD));
        let len = pages * PAGE;
        FakeFlash {
            base,
            data: vec![0xff; len],
            used: vec![false; len / WORD],
            broken: vec![false; len / WORD],
            ecc: WORD >= 8,
            erase_order: EraseOrder::Forward,
            budget: None,
            clean_cut: false,
            off: false,
            stats: Stats::default(),
            rng: 0x2545_f491_4f6c_dd1d,
            ops: None,
        }
    }

    /// Keep every write and erase asked for from now on, in order, for [take_ops](Self::take_ops): what a host that
    /// changed a store in a dump replays on the real flash, so a cut there leaves what a power cut on the device
    /// would.
    pub fn record_ops(&mut self) {
        self.ops = Some(Vec::new());
    }

    /// The operations kept since [record_ops](Self::record_ops) (or the last call), and go on keeping.
    pub fn take_ops(&mut self) -> Vec<FlashOp> {
        self.ops.as_mut().map(core::mem::take).unwrap_or_default()
    }

    /// Cut the power once `steps` more steps (words written, bytes erased) are taken: the last one is left half
    /// done.
    pub fn cut_after(&mut self, steps: u64) {
        self.budget = Some(steps);
        self.clean_cut = false;
    }

    /// Cut the power once `steps` more steps (words written, bytes erased) are taken: the last one is done, the
    /// next one isn't started.
    pub fn cut_between(&mut self, steps: u64) {
        self.budget = Some(steps);
        self.clean_cut = true;
        self.off = steps == 0;
    }

    /// Seed for the bits a cut leaves.
    pub fn seed(&mut self, seed: u64) {
        self.rng = seed.max(1);
    }

    /// The power was cut.
    pub fn is_off(&self) -> bool {
        self.off
    }

    /// Power back on with the contents as they are: a reboot.
    pub fn power_on(&mut self) {
        self.off = false;
        self.budget = None;
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The raw contents, as a dump of the flash would show them.
    pub fn image(&self) -> &[u8] {
        &self.data
    }

    /// A flash with these contents (from [image](Self::image) or a dump), nothing half done.
    pub fn from_image(base: u32, image: &[u8]) -> Self {
        let mut f = Self::new(base, image.len() / PAGE);
        f.data.copy_from_slice(image);
        for (w, chunk) in image.chunks(WORD).enumerate() {
            f.used[w] = chunk.iter().any(|b| *b != 0xff);
        }
        f
    }

    fn rand(&mut self) -> u8 {
        // xorshift64
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 24) as u8
    }

    /// Take a step, or cut the power at it.
    fn step(&mut self) -> Step {
        if self.off {
            return Step::NotStarted;
        }
        self.stats.steps += 1;
        let Some(n) = self.budget.as_mut() else {
            return Step::Done;
        };
        *n = n.saturating_sub(1);
        if *n > 0 {
            return Step::Done;
        }
        self.off = true;
        if self.clean_cut {
            Step::Done
        } else {
            Step::Half
        }
    }

    fn range(&self, offset: u32, len: usize) -> Result<core::ops::Range<usize>, FakeError> {
        let start = offset
            .checked_sub(self.base)
            .ok_or(FakeError::OutOfBounds)? as usize;
        let end = start.checked_add(len).ok_or(FakeError::OutOfBounds)?;
        if end > self.data.len() {
            return Err(FakeError::OutOfBounds);
        }
        Ok(start..end)
    }
}

impl<const WORD: usize, const PAGE: usize> ErrorType for FakeFlash<WORD, PAGE> {
    type Error = FakeError;
}

impl<const WORD: usize, const PAGE: usize> ReadNorFlash for FakeFlash<WORD, PAGE> {
    const READ_SIZE: usize = 1;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        if self.off {
            return Err(FakeError::PowerCut);
        }
        let r = self.range(offset, bytes.len())?;
        for (i, b) in r.clone().zip(bytes.iter_mut()) {
            *b = if self.ecc && self.broken[i / WORD] {
                0
            } else {
                self.data[i]
            };
        }
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.data.len()
    }
}

impl<const WORD: usize, const PAGE: usize> NorFlash for FakeFlash<WORD, PAGE> {
    const WRITE_SIZE: usize = WORD;
    const ERASE_SIZE: usize = PAGE;

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        if self.off {
            return Err(FakeError::PowerCut);
        }
        if !(offset as usize).is_multiple_of(WORD) || !bytes.len().is_multiple_of(WORD) {
            return Err(FakeError::NotAligned);
        }
        let r = self.range(offset, bytes.len())?;
        if let Some(ops) = self.ops.as_mut() {
            ops.push(FlashOp::Write {
                offset,
                bytes: bytes.to_vec(),
            });
        }
        for (k, chunk) in bytes.chunks(WORD).enumerate() {
            let start = r.start + k * WORD;
            let w = start / WORD;
            if self.used[w] || self.data[start..start + WORD].iter().any(|b| *b != 0xff) {
                if self.ecc {
                    return Err(FakeError::NotErased(self.base + start as u32));
                }
                self.stats.rewrites += 1;
            }
            let step = self.step();
            if step == Step::NotStarted {
                return Err(FakeError::PowerCut);
            }
            self.used[w] = true;
            self.stats.word_writes += 1;
            if step == Step::Done {
                for (i, b) in chunk.iter().enumerate() {
                    self.data[start + i] &= *b;
                }
            } else {
                // half programmed: a random part of the bits to clear is cleared
                for (i, b) in chunk.iter().enumerate() {
                    let mask = self.rand();
                    self.data[start + i] &= *b | mask;
                }
                self.broken[w] = true;
                return Err(FakeError::PowerCut);
            }
        }
        Ok(())
    }

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        if self.off {
            return Err(FakeError::PowerCut);
        }
        if !(from as usize).is_multiple_of(PAGE) || !(to as usize).is_multiple_of(PAGE) || to < from
        {
            return Err(FakeError::NotAligned);
        }
        let r = self.range(from, (to - from) as usize)?;
        if let Some(ops) = self.ops.as_mut() {
            ops.push(FlashOp::Erase { from, to });
        }
        for page in r.step_by(PAGE) {
            if self.off {
                return Err(FakeError::PowerCut);
            }
            self.stats.page_erases += 1;
            for k in 0..PAGE {
                let i = match self.erase_order {
                    EraseOrder::Forward | EraseOrder::Random => page + k,
                    EraseOrder::Backward => page + PAGE - 1 - k,
                };
                let step = self.step();
                if self.erase_order == EraseOrder::Random {
                    if step == Step::Done {
                        continue;
                    }
                    self.cut_random_erase(page, k);
                    return Err(FakeError::PowerCut);
                }
                if step == Step::Done {
                    self.data[i] = 0xff;
                    continue;
                }
                let w = i / WORD;
                if step == Step::Half {
                    let mask = self.rand();
                    self.data[i] |= mask;
                }
                // the word the cut is in is half erased, unless it reads erased (it was erased already, or the cut
                // happened to finish it); words done before it are clean
                if step == Step::Half || !k.is_multiple_of(WORD) {
                    let erased = self.data[w * WORD..(w + 1) * WORD]
                        .iter()
                        .all(|b| *b == 0xff);
                    self.broken[w] = !erased;
                    self.used[w] = !erased;
                }
                self.mark_erased_words(page, k, i);
                return Err(FakeError::PowerCut);
            }
            if self.erase_order == EraseOrder::Random {
                self.data[page..page + PAGE].fill(0xff);
            }
            self.mark_erased_words(page, PAGE, usize::MAX);
        }
        Ok(())
    }
}

impl<const WORD: usize, const PAGE: usize> FakeFlash<WORD, PAGE> {
    /// A cut [EraseOrder::Random] erase after `done` of `PAGE` steps.
    fn cut_random_erase(&mut self, page: usize, done: usize) {
        for w in page / WORD..(page + PAGE) / WORD {
            for i in w * WORD..(w + 1) * WORD {
                // erased with probability done / PAGE
                let r = (self.rand() as usize) << 8 | self.rand() as usize;
                if r % PAGE < done {
                    self.data[i] = 0xff;
                }
            }
            let erased = self.data[w * WORD..(w + 1) * WORD]
                .iter()
                .all(|b| *b == 0xff);
            // a word that was erased stays clean, one caught in between is broken (ECC)
            self.broken[w] = !erased;
            self.used[w] = !erased;
        }
    }

    /// After `done` bytes of the page at `page` were erased (the byte at `cut` half): every word whose bytes are
    /// all erased is clean again.
    fn mark_erased_words(&mut self, page: usize, done: usize, cut: usize) {
        let (lo, hi) = match self.erase_order {
            EraseOrder::Forward | EraseOrder::Random => (page, page + done),
            EraseOrder::Backward => (page + PAGE - done, page + PAGE),
        };
        let first = lo.div_ceil(WORD);
        let last = hi / WORD;
        for w in first..last {
            if cut / WORD != w {
                self.used[w] = false;
                self.broken[w] = false;
            }
        }
    }
}
