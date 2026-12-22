//! The board on each joint, in a firmware without an async runtime (CBUS-13).

use chorus_bus_api::{Angle, JointTorque};
use wire_weaver::prelude::*;
use ww_chorus::Table;

use crate::joint_board::JointBoard;

/// A joint board with blocking handlers.
pub trait BlockingBoard: WireWeaverApiBackend<Medium = ()> {
    /// What the board serves of the bus.
    const CHORUS: &'static Table;

    /// A board whose handlers work on `joint`.
    fn new(joint: JointBoard) -> Self;

    /// What the handlers read and write.
    fn joint(&mut self) -> &mut JointBoard;

    /// Answers the call that waits for the joint to stop.
    fn stopped(&mut self, out: &mut impl BlockingEventOut);
}

/// The boards differ in one argument of `ww_codegen!` only.
macro_rules! blocking_board {
    ($(#[$doc:meta])* $board:ident, $api:ident, no_alloc = $no_alloc:tt) => {
        $(#[$doc])*
        pub struct $board {
            staged: $api::StagedState,
            joint: JointBoard,
        }

        /// The generated server.
        pub mod $api {
            wire_weaver::ww_codegen!(
                chorus_node_api :: joint_board :: JointBoard for super::$board,
                server = true, no_alloc = $no_alloc, use_async = false,
                method_model = "joint.freeze=deferred, _=immediate",
                introspect = "no_docs",
                chorus = chorus_bus_api::Robot,
            );
        }

        impl $board {
            fn staged_state(&mut self) -> &mut $api::StagedState {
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

            fn joint_freeze(
                &mut self,
                cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                self.joint.asked_by = Some(cx.call().peer);
                self.joint.freezes += 1;
                if self.joint.slow {
                    self.joint.stopping = cx.reply_to();
                    return Deferred;
                }
                Ready(())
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

        impl WireWeaverApiBackend for $board {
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

        impl BlockingBoard for $board {
            const CHORUS: &'static Table = $board::CHORUS;

            fn new(joint: JointBoard) -> Self {
                $board {
                    staged: $api::StagedState::new(),
                    joint,
                }
            }

            fn joint(&mut self) -> &mut JointBoard {
                &mut self.joint
            }

            fn stopped(&mut self, out: &mut impl BlockingEventOut) {
                if let Some(reply_to) = self.joint.stopping.take() {
                    _ = Self::joint_freeze_send_return_blocking(out, reply_to, ());
                }
            }
        }
    };
}

blocking_board!(
    /// The board of a firmware without a heap.
    BlockingJointBoard,
    api_impl,
    no_alloc = true
);

blocking_board!(
    /// A board whose server has owned values, as one on a PC does (CBUS-14).
    OwnedJointBoard,
    owned_api_impl,
    no_alloc = false
);
