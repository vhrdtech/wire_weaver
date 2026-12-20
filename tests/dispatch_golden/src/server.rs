//! The sync server (`use_async = false`): one handler per resource kind of `DispatchGoldenTest`, deterministic so
//! its reply bytes can be frozen. See [crate::async_server] for the `use_async = true` twin: both must answer the
//! same requests with the same bytes (TEST-31).

use dispatch_golden_api::GuardedError;
use wire_weaver::prelude::*;

#[derive(Default)]
pub struct Server {
    pub plain: u8,
    pub guarded: u8,
    pub channel_level: [u8; 2],
    pub info_name: String,
    /// Who to answer when `answer_deferred` runs, set by `deferred`.
    pub deferred_reply: Option<ReplyTo>,
}

impl Server {
    fn no_args(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        Ready(())
    }

    fn with_args(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        a: u8,
        b: u16,
    ) -> RpcResult<u32> {
        Ready(a as u32 + b as u32 * 1000)
    }

    fn absent(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        Unimplemented.into()
    }

    fn deferred(&mut self, cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<u8> {
        self.deferred_reply = cx.reply_to();
        Deferred
    }

    fn answer_deferred(
        &mut self,
        cx: &mut Context<'_, impl BlockingEventOut>,
        value: u8,
    ) -> RpcResult<()> {
        if let Some(reply_to) = self.deferred_reply.take() {
            Self::deferred_send_return_blocking(cx, reply_to, value).unwrap();
        }
        Ready(())
    }

    fn set_plain(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: u8,
    ) -> SetResult<CommonError<'_>> {
        if value == 255 {
            return SetError(CommonError::Refused {
                reason: Detail::text("255"),
            });
        }
        self.plain = value;
        Set
    }

    fn busy(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> RpcResult<Result<(), CommonError<'_>>> {
        Ready(Err(CommonError::Busy))
    }

    fn checked(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        pick: u8,
    ) -> RpcResult<Result<u8, wire_weaver::Error<'_, GuardedError>>> {
        Ready(match pick {
            0 => Ok(7),
            1 => Err(GuardedError::TooBig.into()),
            _ => Err(CommonError::InUse {
                by: Detail::text("test"),
            }
            .into()),
        })
    }

    fn get_plain(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<u8, CommonError<'_>> {
        Value(self.plain)
    }

    fn set_guarded(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: u8,
    ) -> SetResult<wire_weaver::Error<'_, GuardedError>> {
        if value > 100 {
            SetError(GuardedError::TooBig.into())
        } else {
            self.guarded = value;
            Set
        }
    }

    fn get_guarded(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<u8, wire_weaver::Error<'_, GuardedError>> {
        Value(self.guarded)
    }

    fn samples(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        Ready(())
    }

    fn close_samples(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}

    fn sideband_samples(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        None
    }

    fn sideband_commands(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        None
    }

    fn write_commands(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>, _value: u8) {}

    fn valid_indices_root_channel(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..2)
    }

    fn channel_pulse(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> RpcResult<u8> {
        Ready(index_chain[0].get().0 as u8)
    }

    fn set_channel_level(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        value: u8,
    ) -> SetResult<CommonError<'_>> {
        self.channel_level[index_chain[0].get().0 as usize] = value;
        Set
    }

    fn get_channel_level(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> GetResult<u8, CommonError<'_>> {
        Value(self.channel_level[index_chain[0].get().0 as usize])
    }

    fn set_info_name(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: MaxLen<&'_ str, 32>,
    ) -> SetResult<CommonError<'_>> {
        self.info_name = value.to_string();
        Set
    }

    fn get_info_name(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<MaxLen<&'_ str, 32>, CommonError<'_>> {
        Value(MaxLen::new_unchecked(&self.info_name))
    }
}

impl api_impl::DispatchGoldenTestConsts for Server {
    const LIMIT: u16 = 1000;
    const INFO_CAPABILITIES: u8 = 32;
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        dispatch_golden_api :: DispatchGoldenTest for super::Server,
        server = true, no_alloc = true, use_async = false, multi_req = true,
        method_model = "deferred=deferred, _=immediate",
        property_model = "_=get_set",
        introspect = "no_docs",
        // the device resolves global paths itself, by the traits' hashes (SRV-53), as without introspection
        global_paths = "full",
    );
}

impl tests_common::TestProcessEvents for Server {
    type Medium = ();

    fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl BlockingEventOut,
        medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, bytes, scratch, out, medium)
    }
}
