//! The server of `encoded_api::Board` that the book shows (`docs/api/constants.md`).

use crate::answers;
use encoded_api::{Capabilities, Rating};
use wire_weaver::prelude::*;

pub struct Server;

// --8<-- [start:serve]
impl Server {
    fn capabilities(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> RpcResult<Encoded<Capabilities<'static>>> {
        Ready(answers::CAPABILITIES)
    }
}

impl api_impl::BoardConsts for Server {
    const RATING: Encoded<Rating> = answers::RATING;
}

mod api_impl {
    wire_weaver::ww_codegen!(
        encoded_api :: Board for super::Server,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        const_model = "RATING=encoded",
    );
}
// --8<-- [end:serve]
