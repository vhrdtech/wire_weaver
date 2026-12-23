//! The main board: a generated server that hands out one image.

use boot_api::{CHUNK_LEN_MAX, Chunk, ImageCrc, ImageInfo, ReadError};
use wire_weaver::prelude::*;
use wire_weaver::{BlockingEventQueue, CallContext, WireWeaverApiBackend};
use ww_si::Bytes;

pub struct MainBoard {
    image: Vec<u8>,
    crc: ImageCrc,
}

impl MainBoard {
    pub fn new(image: Vec<u8>) -> Self {
        let crc = ImageCrc(ww_crc::CRC32_ISO_HDLC.checksum(&image));
        Self { image, crc }
    }

    /// One byte of the image changes after its CRC was taken.
    pub fn damage(&mut self) {
        self.image[4_000] ^= 1;
    }

    fn info(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<ImageInfo<'_>> {
        Ready(ImageInfo {
            version: MaxLen::new_unchecked("1.2.0"),
            size: Bytes::new(self.image.len() as u32),
            crc: self.crc,
        })
    }

    fn read(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        offset: Bytes<u32>,
        len: Bytes<u32>,
    ) -> RpcResult<Result<Chunk<'_>, wire_weaver::Error<'_, ReadError>>> {
        let rest = self.image.get(offset.get() as usize..).unwrap_or(&[]);
        if rest.is_empty() {
            return Ready(Err(ReadError::OutOfRange.into()));
        }
        let len = rest.len().min(len.get() as usize).min(CHUNK_LEN_MAX);
        Ready(Ok(Chunk {
            data: MaxLen::new_unchecked(RefVec::new_bytes(&rest[..len])),
        }))
    }
}

mod api_impl {
    wire_weaver::ww_codegen!(
        boot_api :: Images for super::MainBoard,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
    );
}

impl WireWeaverApiBackend for MainBoard {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        boot_api::IMAGES_FULL_GID
    }
}

/// What the main board says of itself in link setup.
pub fn link_config() -> ww_device::LinkConfig<'static> {
    ww_device::LinkConfig::new(
        boot_api::IMAGES_FULL_GID,
        boot_api::IMAGES_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}
