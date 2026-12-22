//! The board on each joint, in a firmware without an async runtime (CBUS-13).

use chorus_bus_api::{Angle, JointTorque};
use wire_weaver::prelude::*;

use crate::joint_board::JointBoard;

/// [JointBoard] with blocking handlers.
pub struct BlockingJointBoard {
    staged: api_impl::StagedState,
    /// What the handlers read and write.
    pub joint: JointBoard,
}

/// The generated server.
pub mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: joint_board :: JointBoard for super::BlockingJointBoard,
        server = true, no_alloc = true, use_async = false,
        method_model = "joint.freeze=deferred, _=immediate",
        introspect = "no_docs",
        chorus = chorus_bus_api::Robot,
    );
}

impl BlockingJointBoard {
    /// A board whose handlers work on `joint`.
    pub const fn new(joint: JointBoard) -> Self {
        BlockingJointBoard {
            staged: api_impl::StagedState::new(),
            joint,
        }
    }

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
    }

    fn identify(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        Ready(())
    }

    fn get_brake(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(self.joint.freezes != 0)
    }

    fn joint_freeze(&mut self, cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        self.joint.asked_by = Some(cx.call().peer);
        self.joint.freezes += 1;
        if self.joint.slow {
            self.joint.stopping = cx.reply_to();
            return Deferred;
        }
        Ready(())
    }

    /// Answers the call that waits for the joint to stop.
    pub fn stopped(&mut self, out: &mut impl BlockingEventOut) {
        if let Some(reply_to) = self.joint.stopping.take() {
            _ = Self::joint_freeze_send_return_blocking(out, reply_to, ());
        }
    }

    fn get_joint_angle(
        &mut self,
        cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Angle, CommonError<'_>> {
        self.joint.asked_by = Some(cx.call().peer);
        Value(self.joint.angle)
    }

    fn get_joint_torque(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<JointTorque, CommonError<'_>> {
        Value(self.joint.torque)
    }

    fn set_joint_torque(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: JointTorque,
    ) -> SetResult<CommonError<'_>> {
        self.joint.torque = value;
        Set
    }

    fn get_joint_limits_max(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<JointTorque, CommonError<'_>> {
        Value(self.joint.max)
    }

    fn set_joint_limits_max(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: JointTorque,
    ) -> SetResult<CommonError<'_>> {
        self.joint.max = value;
        Set
    }
}

impl WireWeaverApiBackend for BlockingJointBoard {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        chorus_node_api::joint_board::JOINT_BOARD_FULL_GID
    }
}
