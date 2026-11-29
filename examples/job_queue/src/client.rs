//! The generated client of the job queue.

use wire_weaver_client::{ClientConfig, Commander, WwClient};

/// A client of the job queue.
pub struct QueueClient {
    pub cmd: Commander,
}

impl WwClient for QueueClient {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        job_queue_api :: JobQueueApi for super::QueueClient,
        client = "std_client",
    );
}
