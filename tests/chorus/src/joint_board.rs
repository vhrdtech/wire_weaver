//! The board on each joint.

use chorus_bus_api::{Angle, JointTorque};
use wire_weaver::Peer;
use wire_weaver::prelude::*;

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
}

// --8<-- [start:codegen]
/// The generated server.
pub mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: joint_board :: JointBoard for super::JointBoard,
        server = true, no_alloc = true, use_async = true,
        chorus = chorus_bus_api::Robot,
    );
}
// --8<-- [end:codegen]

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
        }
    }

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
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
        Ready(())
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

impl Default for JointBoard {
    fn default() -> Self {
        Self::new()
    }
}
