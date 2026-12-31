//! The board on each joint.

use chorus_bus_api::{Angle, JointTorque};
use wire_weaver::prelude::*;
use wire_weaver::{
    CallContext, EventQueue, NoopRawMutex, Peer, ReplyTo, WireWeaverAsyncApiBackend,
};

/// A joint board and what its handlers did.
pub struct JointBoard {
    staged: api_impl::StagedState,
    /// The torque the joint applies.
    pub torque: JointTorque,
    /// The highest torque it may apply.
    pub max: JointTorque,
    /// Where the joint is.
    pub angle: Angle,
    /// How often it was told to hold.
    pub freezes: u32,
    /// Who asked last.
    pub asked_by: Option<Peer>,
    /// The joint takes a while to stop: the call is answered once it did, with [JointBoard::stopped].
    pub slow: bool,
    /// Who waits for the joint to stop.
    pub stopping: Option<ReplyTo>,
}

#[cfg(not(feature = "chorus-lock"))]
// --8<-- [start:codegen]
/// The generated server.
pub mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: joint_board :: JointBoard for super::JointBoard,
        server = true, no_alloc = true, use_async = true,
        method_model = "joint.freeze=deferred, _=immediate",
        introspect = "no_docs",
        chorus = chorus_bus_api::Robot,
    );
}
// --8<-- [end:codegen]

/// The generated server of a board with a lock (CBUS-26).
#[cfg(feature = "chorus-lock")]
pub mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: joint_board :: JointBoard for super::JointBoard,
        server = true, no_alloc = true, use_async = true,
        method_model = "joint.freeze=deferred, _=immediate",
        lock = true,
        introspect = "no_docs",
        chorus = chorus_bus_api::Robot,
    );
}

/// The lock of the board, on a clock that the compiler can't see through.
#[cfg(feature = "chorus-lock")]
pub static LOCK: wire_weaver::lock::NodeLock = wire_weaver::lock::NodeLock::new(|| {
    wire_weaver::lifecycle::Instant::from_millis(core::hint::black_box(0))
});

impl JointBoard {
    /// At rest.
    pub const fn new() -> Self {
        JointBoard {
            staged: api_impl::StagedState::new(),
            torque: JointTorque::new(0),
            max: JointTorque::new(i16::MAX),
            angle: Angle::new(0),
            freezes: 0,
            asked_by: None,
            slow: false,
            stopping: None,
        }
    }

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
    }

    #[cfg(feature = "chorus-lock")]
    #[expect(
        dead_code,
        reason = "no item of this board is guarded, so its server never asks the lock"
    )]
    fn node_lock(&self) -> &wire_weaver::lock::NodeLock {
        &LOCK
    }

    async fn identify(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        Ready(())
    }

    async fn get_brake(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(self.freezes != 0)
    }

    async fn joint_freeze(&mut self, cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.asked_by = Some(cx.call().peer);
        self.freezes += 1;
        if self.slow {
            self.stopping = cx.reply_to();
            return Deferred;
        }
        Ready(())
    }

    /// Answers the call that waits for the joint to stop.
    pub async fn stopped(&mut self, out: &mut impl EventOut) {
        if let Some(reply_to) = self.stopping.take() {
            _ = Self::joint_freeze_send_return(out, reply_to, ()).await;
        }
    }

    async fn get_joint_angle(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Angle, CommonError<'_>> {
        self.asked_by = Some(cx.call().peer);
        Value(self.angle)
    }

    async fn get_joint_torque(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<JointTorque, CommonError<'_>> {
        Value(self.torque)
    }

    async fn set_joint_torque(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: JointTorque,
    ) -> SetResult<CommonError<'_>> {
        self.torque = value;
        Set
    }

    async fn get_joint_limits_max(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<JointTorque, CommonError<'_>> {
        Value(self.max)
    }

    async fn set_joint_limits_max(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: JointTorque,
    ) -> SetResult<CommonError<'_>> {
        self.max = value;
        Set
    }
}

impl WireWeaverAsyncApiBackend for JointBoard {
    type Medium = ();
    type Lock = NoopRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, NoopRawMutex>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        chorus_node_api::joint_board::JOINT_BOARD_FULL_GID
    }
}

impl Default for JointBoard {
    fn default() -> Self {
        Self::new()
    }
}
