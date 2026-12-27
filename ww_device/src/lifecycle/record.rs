//! The answers of [ww_client_server::hold] that carry failed writes, as a device writes them: with each error as its
//! bytes, so that no decoder of every [ErrorKind](ww_client_server::ErrorKind) is linked. The same fields in the same
//! order as there; a test compares the bytes.

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::{BufWriter, UVlq32};
use ww_client_server::ResourceIndex;
use ww_client_server::hold::{HoldEvent, HoldProgress, HoldTerms, ItemCount, Millis, SafeWrite};
use ww_client_server::util::ErrorBytes;

/// An [Error](ww_client_server::Error) as its bytes.
#[derive(Clone, Copy, Debug)]
pub(super) struct RawError<'i>(pub(super) ErrorBytes<'i>);

impl SerializeShrinkWrap for RawError<'_> {
    const ELEMENT_SIZE: ElementSize = ElementSize::UnsizedFinalStructure;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter<'_>) -> Result<(), ShrinkWrapError> {
        self.0.write(wr)
    }
}

impl<'i> DeserializeShrinkWrap<'i> for RawError<'i> {
    const ELEMENT_SIZE: ElementSize = ElementSize::UnsizedFinalStructure;

    fn des_shrink_wrap<'di>(rd: &'di mut BufReader<'i>) -> Result<Self, ShrinkWrapError> {
        ErrorBytes::read(rd).map(RawError)
    }
}

/// A list of the report, always empty without one (`REPORT` 0): nothing that writes its items is linked then.
#[derive(Clone, Debug)]
pub(super) struct Listed<L, const REPORT: usize>(pub(super) L);

impl<L: SerializeShrinkWrap, const REPORT: usize> SerializeShrinkWrap for Listed<L, REPORT> {
    const ELEMENT_SIZE: ElementSize = L::ELEMENT_SIZE;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter<'_>) -> Result<(), ShrinkWrapError> {
        if REPORT == 0 {
            return wr.write_rev_len(0).map(drop);
        }
        self.0.ser_shrink_wrap(wr)
    }
}

impl<'i, L: DeserializeShrinkWrap<'i>, const REPORT: usize> DeserializeShrinkWrap<'i>
    for Listed<L, REPORT>
{
    const ELEMENT_SIZE: ElementSize = L::ELEMENT_SIZE;

    fn des_shrink_wrap<'di>(rd: &'di mut BufReader<'i>) -> Result<Self, ShrinkWrapError> {
        L::des_shrink_wrap(rd).map(Listed)
    }
}

/// [FailedWrite](ww_client_server::hold::FailedWrite)
#[derive_shrink_wrap(derive(Debug, Clone))]
pub(super) struct FailedWrite<'i> {
    pub(super) path: RefVec<'i, ResourceIndex>,
    pub(super) declared: bool,
    pub(super) error: RawError<'i>,
}

/// [HoldRecord](ww_client_server::hold::HoldRecord)
#[derive_shrink_wrap(derive(Debug, Clone))]
pub(super) struct HoldRecord<'i, const REPORT: usize> {
    pub(super) event: HoldEvent,
    pub(super) who: &'i str,
    pub(super) ago: Millis<UVlq32>,
    pub(super) progress: HoldProgress,
    pub(super) failed: Listed<RefVec<'i, FailedWrite<'i>>, REPORT>,
    pub(super) more: ItemCount,
}

/// [HoldState](ww_client_server::hold::HoldState)
#[derive_shrink_wrap(derive(Debug, Clone), ww_repr = nib)]
pub(super) enum HoldState<'i, const REPORT: usize> {
    Held,
    Ended { record: HoldRecord<'i, REPORT> },
    NotHeld,
}

/// [HoldDescription](ww_client_server::hold::HoldDescription)
#[derive_shrink_wrap(derive(Debug, Clone))]
pub(super) struct HoldDescription<'i, const REPORT: usize> {
    pub(super) terms: Option<HoldTerms>,
    pub(super) holder: Option<&'i str>,
    pub(super) last: Option<HoldRecord<'i, REPORT>>,
    pub(super) values: Listed<RefVec<'i, SafeWrite<'i>>, REPORT>,
}
