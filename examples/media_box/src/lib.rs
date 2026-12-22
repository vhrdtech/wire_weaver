//! The media box example: a TV box whose `hub` slot is served by the hub's own process, reached over a local socket.
//!
//! - [hub] serves `media_hub_api` on a local socket: the `media_hub` example runs it.
//! - [tv] serves `media_box_api`. Its mount table holds the hub and the apps, and each client connection forwards
//!   what crosses a slot to the slot's backend: the `media_box` example runs it on a WebSocket.
//! - The `media_box_client` example reaches the hub's lamp through the box.

pub mod hub;
pub mod tv;

/// The longest message the box and the hub take, in bytes.
pub const MESSAGE_LEN_MAX: usize = 4096;

/// Where the hub listens unless told otherwise: `hub.sock` in the user's runtime directory.
///
/// # Errors
///
/// The runtime directory can't be found or made.
pub fn default_hub_socket() -> std::io::Result<std::path::PathBuf> {
    Ok(ww_local_socket::runtime_dir()?.join("media_hub.sock"))
}

/// The two traits a host server calls, forwarded to the functions `ww_codegen!` generated for `$server`, whose API
/// is `$gid`.
macro_rules! host_entries {
    ($server:ty, $gid:expr) => {
        impl wire_weaver::WireWeaverAsyncApiBackend for $server {
            type Medium = ();
            type Lock = wire_weaver::CriticalSectionRawMutex;

            async fn process_bytes<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
                medium: (),
                data: &[u8],
                scratch: &'a mut [u8],
            ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
                self.process_request_from(origin, data, scratch, out, medium)
                    .await
            }

            fn version(&self) -> wire_weaver::ww_version::FullVersion<'_> {
                $gid
            }
        }

        impl wire_weaver::WireWeaverSharedApiBackend for $server {
            async fn process_exclusive_bytes<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                out: &mut wire_weaver::EventWriter<'_, impl wire_weaver::MessageSink>,
                medium: (),
                data: &[u8],
                scratch: &'a mut [u8],
            ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
                self.process_request_from(origin, data, scratch, out, medium)
                    .await
            }

            fn is_shared(data: &[u8]) -> bool {
                <$server>::is_shared(data)
            }

            fn reply_room(data: &[u8], limit: usize) -> usize {
                <$server>::reply_room(data, limit)
            }

            async fn process_shared_bytes<'a>(
                &self,
                origin: &wire_weaver::CallContext,
                out: &mut wire_weaver::EventWriter<'_, impl wire_weaver::MessageSink>,
                medium: (),
                data: &[u8],
                scratch: &'a mut [u8],
            ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
                self.process_shared_from(origin, data, scratch, out, medium)
                    .await
            }
        }
    };
}
pub(crate) use host_entries;

pub mod client;
