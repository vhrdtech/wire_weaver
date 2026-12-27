//! Constant answers made by the build script (SRV-121) against the ordinary encoder: the servers here serve one API
//! with the same handlers, from values or from ready bytes.

pub mod board;
pub mod values;

// --8<-- [start:include]
/// The answers of `build.rs`: `CAPABILITIES`, `CHANNELS`, `RATING` and `NAME`.
pub mod answers {
    use encoded_api::{Capabilities, ChannelCapability, Rating};
    include!(concat!(env!("OUT_DIR"), "/answers.rs"));
}
// --8<-- [end:include]

/// A server of `Converter`: more arguments of `ww_codegen!`, then each answer's type and value.
macro_rules! server {
    (
        $module:ident, out = $out:ident, const_model = $consts:literal, [$($args:tt)*],
        capabilities: $cap:ty = $cap_value:expr,
        channel: $channel:ty = |$index:ident| $channel_value:expr,
        name: $name:ty = $name_value:expr,
        rating: $rating:ty = $rating_value:expr,
    ) => {
        pub mod $module {
            use crate::{answers, values};
            use encoded_api::{Capabilities, ChannelCapability, ConverterError, Rating};
            use wire_weaver::prelude::*;
            use wire_weaver::shrink_wrap;
            use ww_client_server::ResourceIndex;

            pub struct Server;

            impl Server {
                fn capabilities(&mut self, _cx: &mut Context<'_, impl $out>) -> RpcResult<$cap> {
                    Ready($cap_value)
                }

                fn capabilities_of(
                    &mut self,
                    _cx: &mut Context<'_, impl $out>,
                    pick: u8,
                ) -> RpcResult<Result<$cap, wire_weaver::Error<'_, ConverterError>>> {
                    Ready(match pick {
                        1 => Err(wire_weaver::Error::Api(ConverterError::NotFitted)),
                        2 => Err(CommonError::Busy.into()),
                        _ => Ok($cap_value),
                    })
                }

                fn name(&mut self, _cx: &mut Context<'_, impl $out>) -> RpcResult<$name> {
                    Ready($name_value)
                }

                fn get_limits(
                    &mut self,
                    _cx: &mut Context<'_, impl $out>,
                ) -> GetResult<$cap, CommonError<'_>> {
                    Value($cap_value)
                }

                fn get_label(
                    &mut self,
                    _cx: &mut Context<'_, impl $out>,
                ) -> GetResult<$name, CommonError<'_>> {
                    Value($name_value)
                }

                fn valid_indices_root_channel(&mut self) -> ValidIndices<'_> {
                    ValidIndices::range_u32(0..3)
                }

                fn channel_capability(
                    &mut self,
                    _cx: &mut Context<'_, impl $out>,
                    index_chain: [ResourceIndex; 1],
                ) -> RpcResult<$channel> {
                    let $index = index_chain[0].get().0 as usize;
                    Ready($channel_value)
                }
            }

            impl api_impl::ConverterConsts for Server {
                const RATING: $rating = $rating_value;
                const MODEL: $name = $name_value;
            }

            #[allow(unused_imports, reason = "one server uses the values, the other the answers")]
            use {answers as _, shrink_wrap as _, values as _};

            pub mod api_impl {
                wire_weaver::ww_codegen!(
                    encoded_api :: Converter for super::Server,
                    server = true, no_alloc = true,
                    method_model = "_=immediate",
                    property_model = "_=get_set",
                    const_model = $consts,
                    $($args)*
                );
            }
        }
    };
}

server!(
    ordinary, out = BlockingEventOut, const_model = "_=const", [use_async = false],
    capabilities: Capabilities<'static> = values::CAPABILITIES,
    channel: ChannelCapability<'static> = |i| values::CHANNELS[i].clone(),
    name: &'static str = values::NAME,
    rating: Rating = values::RATING,
);

server!(
    ready, out = BlockingEventOut, const_model = "_=encoded", [use_async = false],
    capabilities: Encoded<Capabilities<'static>> = answers::CAPABILITIES,
    channel: Encoded<ChannelCapability<'static>> = |i| answers::CHANNELS[i],
    name: Encoded<&'static str> = answers::NAME,
    rating: Encoded<Rating> = answers::RATING,
);

server!(
    ordinary_multi, out = BlockingEventOut, const_model = "_=const", [use_async = false, multi_req = true],
    capabilities: Capabilities<'static> = values::CAPABILITIES,
    channel: ChannelCapability<'static> = |i| values::CHANNELS[i].clone(),
    name: &'static str = values::NAME,
    rating: Rating = values::RATING,
);

// a server with multi requests takes ready bytes only of types with a length: not of `NAME`, nor of `RATING`
server!(
    ready_multi, out = BlockingEventOut, const_model = "_=const", [use_async = false, multi_req = true],
    capabilities: Encoded<Capabilities<'static>> = answers::CAPABILITIES,
    channel: Encoded<ChannelCapability<'static>> = |i| answers::CHANNELS[i],
    name: &'static str = values::NAME,
    rating: Rating = values::RATING,
);

server!(
    ready_async, out = EventOut, const_model = "_=encoded", [use_async = true, handler_model = "_=sync"],
    capabilities: Encoded<Capabilities<'static>> = answers::CAPABILITIES,
    channel: Encoded<ChannelCapability<'static>> = |i| answers::CHANNELS[i],
    name: Encoded<&'static str> = answers::NAME,
    rating: Encoded<Rating> = answers::RATING,
);
