//! The device: [Controller] and [Motor] behind the generated `MotorDemo` server, run on simulated time over the
//! in-process transport or UDP, in a thread of its own ([spawn]) or on the caller's runtime ([Bound::serve]).
//!
//! The device's clock is simulated time, one PWM period (40 µs) per step. Each step the controller runs, the values
//! that changed are marked (`mark_changed_<name>()`, so `on_change` observers get them), and `poll_properties` sends
//! what is due. Simulated time follows real time times `sim.time_scale`; when a step can't keep up the simulation
//! falls behind instead of catching up later, `telemetry.real_time_factor` says how fast it really runs. On tokio's
//! paused clock simulated time follows the clock, so a run is the same on every PC.
//!
//! The controller and simulator work in `f32` of SI units (and erpm, Ah, Wh, degrees, as VESC does); the getters
//! turn them into `ww_si` quantities at the prefix and storage the API's docs give each property, and setters take
//! whatever prefix and storage the host sends. A value is marked changed when its quantity changed, so noise below
//! the property's resolution sends nothing.
//!
//! Every sample of the `+batched` properties goes to the batches a host observing in `Samples` mode gets (API-39):
//! `foc` through observe cells (API-50, a ring of atomics written value by value, as a FOC interrupt would), `control`
//! through its sampler (`sample(t, ControlSamples { .. })`), so the demo runs both paths with the same wire.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use motor_demo_api::{ControlMode, InjectFault, Load, Preset, Profile, Sector, SensorMode};
use tokio::net::UdpSocket;
use tokio::sync::oneshot;
use tokio::time::Instant;
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use wire_weaver_client::in_process::{self, TokioClock};
use ww_device::udp::{DatagramSocket, UdpBuffers, udp_server};
use ww_device::{LinkConfig, MessageRx, MessageTx, SessionKey};
use ww_stream::observe::ObserveLimits;

use crate::controller::{
    Config, ControlValues, Controller, FocValues, PWM_HZ, Ran, TelemetryValues,
};
use crate::plant::{self, Faults, Motor, MotorParams, presets};
use crate::units::{SECONDS_PER_HOUR, Same, rad_per_s, rpm};
use ww_si::prefix::One;
use ww_si::ww_numeric::NumericBaseType;
use ww_si::{
    Ampere, AngularVelocity, Coulomb, Degree, Fixed, Joule, Prefix, Quantity, Radian, Ratio,
    Second, Torque, Volt, Watt, Weber,
};

/// One PWM period, simulated µs.
pub(crate) const STEP_US: u64 = 1_000_000 / PWM_HZ as u64;
/// Longest message the device takes or sends: room for an update of the whole `foc` level batched (a `Series` of 32
/// values of each of its 21 properties is about 1.3 kB).
pub const MAX_MESSAGE_LEN: usize = 4096;

/// Where `poll_properties` rebuilds one batch of `+batched` samples while it encodes or counts it (API-39): as big
/// as the biggest batch. `Quantity<U>`'s size doesn't depend on `U`, so any property's `Timed<..>` does.
const SCRATCH_BYTES: usize =
    ww_stream::batch::scratch_bytes::<ww_stream::batch::Timed<Ampere>>(api_impl::OBSERVE_BATCH);

/// Rows of the `foc` level's observe cells: `poll_properties` runs after every step, so one batch is plenty.
const FOC_RING: usize = api_impl::OBSERVE_BATCH;

/// Observe limits of the demo, in simulated time: one PWM period is the shortest period, so the 25 kHz tier can be
/// observed at its full rate (when the link keeps up), 20 kB/s per level when the host doesn't ask for a budget.
// --8<-- [start:limits]
pub const LIMITS: ObserveLimits = ObserveLimits {
    min_period_us: STEP_US as u32,
    default_budget: 20_000,
    max_level_budget: 4_000_000,
    total_budget: 8_000_000,
    timestamps: true,
    samples_max_age_us: ObserveLimits::DEFAULT.samples_max_age_us,
    samples_min_every_us: ObserveLimits::DEFAULT.samples_min_every_us,
};
// --8<-- [end:limits]

/// q current limit for each motor, A.
/// A setter's refusal of its one argument.
fn invalid_argument(reason: &'static str) -> CommonError<'static> {
    CommonError::InvalidArgument {
        arg: ww_si::Index::new(0),
        reason: Detail::text(reason),
    }
}

fn motor(preset: Preset) -> (MotorParams, f32) {
    match preset {
        Preset::IndustrialSpm => (presets::industrial_spm(), 10.0),
        Preset::Ipm => (presets::ipm(), 40.0),
        Preset::VescOutrunner | Preset::Unknown(_) => (presets::vesc_outrunner(), 60.0),
    }
}

fn sim_load(load: Load) -> plant::Load {
    match load {
        Load::None | Load::Unknown(_) => plant::Load::None,
        Load::Viscous { b } => plant::Load::Viscous(b.to_f32()),
        Load::Fan { k } => plant::Load::Fan(k.to_f32()),
        Load::Constant { torque } => plant::Load::Constant(torque.to_f32()),
        Load::Locked => plant::Load::Locked,
    }
}

/// Speed steps of [Profile::SpeedSteps], electrical rpm, half a second each.
const PROFILE_ERPM: [f32; 4] = [2_000.0, 8_000.0, -4_000.0, 12_000.0];

/// How the device starts.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub time_scale: f32,
    pub preset: Preset,
    pub load: Load,
    pub profile: Profile,
    /// Random seed of the simulator's noise.
    pub seed: u64,
}

impl Default for Options {
    /// Real time, VESC outrunner with a propeller, speed steps on.
    fn default() -> Self {
        Options {
            time_scale: 1.0,
            preset: Preset::VescOutrunner,
            load: Load::Fan {
                k: Quantity::from_f32(2e-7),
            },
            profile: Profile::SpeedSteps,
            seed: 1,
        }
    }
}

/// The server: simulator, controller and the observe state.
pub struct Device {
    pub motor: Motor,
    pub ctl: Controller,
    preset: Preset,
    load: Load,
    profile: Profile,
    /// Simulated µs the profile started at.
    profile_start_us: u64,
    time_scale: f32,
    real_time_factor: f32,
    seed: u64,
    /// PWM periods since the device started, never reset: the device's clock.
    steps: u64,
    /// Each tier's values as quantities, from its last run.
    foc: FocQuantities,
    control: ControlQuantities,
    telemetry: TelemetryQuantities,
    prev_real_time_factor: f32,
    /// The `foc` level's observe cells (API-50): written each step, read by `poll_properties` through the reader
    /// `observe` holds.
    foc_cells: Arc<api_impl::RootFocCells<FOC_RING>>,
    pub observe: api_impl::ObserveState<api_impl::ObserveBatches<'static>>,
}

impl Device {
    pub fn new(opts: Options) -> Self {
        let (params, current_max) = motor(opts.preset);
        let foc_cells = Arc::new(api_impl::RootFocCells::new());
        let foc_reader =
            ww_stream::batch::CellsReader::shared(foc_cells.clone()).expect("a new reader");
        let mut d = Device {
            motor: Motor::new(params, opts.seed),
            ctl: Controller::new(Config::from_params(&params, current_max)),
            preset: opts.preset,
            load: opts.load,
            profile: opts.profile,
            profile_start_us: 0,
            time_scale: opts.time_scale,
            real_time_factor: 0.0,
            seed: opts.seed,
            steps: 0,
            foc: FocQuantities::new(&FocValues::default()),
            control: ControlQuantities::new(&ControlValues::default()),
            telemetry: TelemetryQuantities::new(&TelemetryValues::default()),
            prev_real_time_factor: 0.0,
            foc_cells,
            observe: api_impl::ObserveState::new(
                LIMITS,
                api_impl::ObserveBatches::new(ww_stream::batch::DEFAULT_POLICY, foc_reader),
            ),
        };
        d.motor.set_load(sim_load(opts.load));
        d
    }

    /// Device time, simulated µs.
    pub fn now_us(&self) -> u64 {
        self.steps * STEP_US
    }

    pub fn time_scale(&self) -> f32 {
        self.time_scale
    }

    /// One PWM period.
    pub fn step(&mut self) {
        self.run_profile();
        let (drive, ran) = self.ctl.pwm_step(self.motor.sensors(), self.motor.truth());
        self.motor.step(&drive, 1.0 / PWM_HZ as f32);
        self.steps += 1;
        self.mark_changes(ran);
    }

    fn run_profile(&mut self) {
        if self.profile != Profile::SpeedSteps || self.ctl.calibrating() {
            return;
        }
        let half_seconds = (self.now_us() - self.profile_start_us) / 500_000;
        let erpm = PROFILE_ERPM[half_seconds as usize % PROFILE_ERPM.len()];
        if self.ctl.set.mode != ControlMode::Speed {
            self.ctl.set.mode = ControlMode::Speed;
            self.ctl.clear_fault();
            self.mark_changed_control_mode();
        }
        if self.ctl.set.erpm != erpm {
            self.ctl.set.erpm = erpm;
            self.mark_changed_control_speed_target();
        }
    }

    // --8<-- [start:mark]
    fn mark_changes(&mut self, ran: Ran) {
        self.mark_foc();
        if ran.control {
            self.mark_control();
        }
        if ran.telemetry {
            self.mark_telemetry();
            if self.real_time_factor != self.prev_real_time_factor {
                self.prev_real_time_factor = self.real_time_factor;
                self.mark_changed_telemetry_real_time_factor();
            }
        }
    }

    // --8<-- [end:mark]

    /// Back to rest with the current motor and settings; the device clock goes on.
    fn restart(&mut self) {
        let (params, current_max) = motor(self.preset);
        let set = self.ctl.set;
        let faults = *self.motor.faults();
        self.motor = Motor::new(params, self.seed);
        self.motor.set_load(sim_load(self.load));
        *self.motor.faults_mut() = faults;
        self.ctl = Controller::new(Config::from_params(&params, current_max));
        self.ctl.set = set;
        self.profile_start_us = self.now_us();
    }

    /// A host took over the setpoints: the profile stops.
    fn manual(&mut self) {
        self.profile = Profile::Off;
    }
}

/// The values of one tier as quantities: converted from the tier's `f32` values after each run of the tier, the
/// ones that differ from the previous run ([Same]) marked changed, and kept for the getters. Shared by [tier]'s
/// arms (without and with `sample(..)` or `cells(..)`): a macro can't nest a field's own repetition inside an optional one for a
/// variable (`sample`'s) that isn't repeated the same number of times.
macro_rules! tier_common {
    ($values:ident: $Values:ty => $Quantities:ident;
        $($name:ident: $ty:ty = |$v:ident| $conv:expr, $get:ident, $changed:ident;)*) => {
        #[derive(Clone, Copy, Debug)]
        struct $Quantities {
            $($name: $ty,)*
        }

        impl $Quantities {
            fn new(values: &$Values) -> Self {
                $Quantities {
                    $($name: { let $v = values; $conv },)*
                }
            }
        }

        impl Device {
            $(
                async fn $get(&mut self, _cx: &mut Context<'_, impl EventOut>) -> GetResult<$ty, CommonError<'_>> {
                    GetResult::Value(self.$values.$name)
                }
            )*
        }
    };
}

macro_rules! tier {
    ($values:ident: $Values:ty => $Quantities:ident, $mark:ident;
        $($name:ident: $ty:ty = |$v:ident| $conv:expr, $get:ident, $changed:ident;)*) => {
        tier_common!($values: $Values => $Quantities;
            $($name: $ty = |$v| $conv, $get, $changed;)*);

        impl Device {
            fn $mark(&mut self) {
                let now = $Quantities::new(&self.ctl.$values);
                $(
                    if !now.$name.same(&self.$values.$name) {
                        self.$changed();
                    }
                )*
                self.$values = now;
            }
        }
    };
    ($values:ident: $Values:ty => $Quantities:ident, $mark:ident, sample($sampler:ident, $Samples:ident);
        $($name:ident: $ty:ty = |$v:ident| $conv:expr, $get:ident, $changed:ident;)*) => {
        tier_common!($values: $Values => $Quantities;
            $($name: $ty = |$v| $conv, $get, $changed;)*);

        impl Device {
            fn $mark(&mut self) {
                let now = $Quantities::new(&self.ctl.$values);
                $(
                    if !now.$name.same(&self.$values.$name) {
                        self.$changed();
                    }
                )*
                self.$values = now;
                // Every sample reaches the batcher (API-39), whatever `+observe` modes are granted: the sampler
                // itself decides what a host's `Samples` request keeps (`every_us`, budget).
                let t = Second::micro(self.now_us() as u32);
                self.observe.samplers().$sampler.sample(
                    t,
                    api_impl::$Samples { $($name: now.$name,)* },
                );
            }
        }
    };
    ($values:ident: $Values:ty => $Quantities:ident, $mark:ident, cells($cells:ident);
        $($name:ident: $ty:ty = |$v:ident| $conv:expr, $get:ident, $changed:ident;)*) => {
        tier_common!($values: $Values => $Quantities;
            $($name: $ty = |$v| $conv, $get, $changed;)*);

        impl Device {
            fn $mark(&mut self) {
                let now = $Quantities::new(&self.ctl.$values);
                $(
                    if !now.$name.same(&self.$values.$name) {
                        self.$changed();
                    }
                )*
                self.$values = now;
                // Every sample into the level's observe cells (API-50), value by value, then the row committed:
                // the gate in `commit` decides what a host's `Samples` request keeps. A firmware keeps the writer
                // in its interrupt; the simulator steps from the event loop, so it takes it for the row.
                let mut w = self.$cells.writer().expect("one writer: only the step writes");
                $(w.$name(now.$name);)*
                w.commit(Second::micro(self.now_us() as u32));
            }
        }
    };
}

tier!(foc: FocValues => FocQuantities, mark_foc, cells(foc_cells);
    i_a: Ampere = |v| Ampere::quantize(v.i_a, Prefix::Milli, NumericBaseType::I32),
        get_foc_i_a, mark_changed_foc_i_a;
    i_b: Ampere = |v| Ampere::quantize(v.i_b, Prefix::Milli, NumericBaseType::I32),
        get_foc_i_b, mark_changed_foc_i_b;
    i_c: Ampere = |v| Ampere::quantize(v.i_c, Prefix::Milli, NumericBaseType::I32),
        get_foc_i_c, mark_changed_foc_i_c;
    i_alpha: Ampere = |v| Ampere::quantize(v.i_alpha, Prefix::Milli, NumericBaseType::I32),
        get_foc_i_alpha, mark_changed_foc_i_alpha;
    i_beta: Ampere = |v| Ampere::quantize(v.i_beta, Prefix::Milli, NumericBaseType::I32),
        get_foc_i_beta, mark_changed_foc_i_beta;
    i_d: Ampere = |v| Ampere::quantize(v.i_d, Prefix::Milli, NumericBaseType::I32),
        get_foc_i_d, mark_changed_foc_i_d;
    i_q: Ampere = |v| Ampere::quantize(v.i_q, Prefix::Milli, NumericBaseType::I32),
        get_foc_i_q, mark_changed_foc_i_q;
    v_d: Volt = |v| Volt::quantize(v.v_d, Prefix::Milli, NumericBaseType::I32),
        get_foc_v_d, mark_changed_foc_v_d;
    v_q: Volt = |v| Volt::quantize(v.v_q, Prefix::Milli, NumericBaseType::I32),
        get_foc_v_q, mark_changed_foc_v_q;
    v_alpha: Volt = |v| Volt::quantize(v.v_alpha, Prefix::Milli, NumericBaseType::I32),
        get_foc_v_alpha, mark_changed_foc_v_alpha;
    v_beta: Volt = |v| Volt::quantize(v.v_beta, Prefix::Milli, NumericBaseType::I32),
        get_foc_v_beta, mark_changed_foc_v_beta;
    duty_a: Ratio = |v| Ratio::quantize(v.duty_a, Prefix::Micro, NumericBaseType::I32),
        get_foc_duty_a, mark_changed_foc_duty_a;
    duty_b: Ratio = |v| Ratio::quantize(v.duty_b, Prefix::Micro, NumericBaseType::I32),
        get_foc_duty_b, mark_changed_foc_duty_b;
    duty_c: Ratio = |v| Ratio::quantize(v.duty_c, Prefix::Micro, NumericBaseType::I32),
        get_foc_duty_c, mark_changed_foc_duty_c;
    phase: Radian = |v| Radian::quantize(v.phase, Prefix::Micro, NumericBaseType::I32),
        get_foc_phase, mark_changed_foc_phase;
    phase_observer: Radian = |v| Radian::quantize(v.phase_observer, Prefix::Micro, NumericBaseType::I32),
        get_foc_phase_observer, mark_changed_foc_phase_observer;
    phase_encoder: Radian = |v| Radian::quantize(v.phase_encoder, Prefix::Micro, NumericBaseType::I32),
        get_foc_phase_encoder, mark_changed_foc_phase_encoder;
    observer_x1: Weber = |v| Weber::quantize(v.observer_x1, Prefix::Nano, NumericBaseType::I32),
        get_foc_observer_x1, mark_changed_foc_observer_x1;
    observer_x2: Weber = |v| Weber::quantize(v.observer_x2, Prefix::Nano, NumericBaseType::I32),
        get_foc_observer_x2, mark_changed_foc_observer_x2;
    v_bus: Volt = |v| Volt::quantize(v.v_bus, Prefix::Milli, NumericBaseType::I32),
        get_foc_v_bus, mark_changed_foc_v_bus;
    phase_true: Radian = |v| Radian::quantize(v.phase_true, Prefix::Micro, NumericBaseType::I32),
        get_foc_phase_true, mark_changed_foc_phase_true;
);

tier!(control: ControlValues => ControlQuantities, mark_control, sample(root_control, ControlSamples);
    speed_electrical: AngularVelocity = |v| AngularVelocity::quantize(rad_per_s(v.erpm), Prefix::Milli, NumericBaseType::I32),
        get_control_speed_electrical, mark_changed_control_speed_electrical;
    speed: AngularVelocity = |v| AngularVelocity::quantize(rad_per_s(v.rpm), Prefix::Milli, NumericBaseType::I32),
        get_control_speed, mark_changed_control_speed;
    id_set: Ampere = |v| Ampere::quantize(v.id_set, Prefix::Milli, NumericBaseType::I32),
        get_control_id_set, mark_changed_control_id_set;
    iq_set: Ampere = |v| Ampere::quantize(v.iq_set, Prefix::Milli, NumericBaseType::I32),
        get_control_iq_set, mark_changed_control_iq_set;
    id_filtered: Ampere = |v| Ampere::quantize(v.id_filtered, Prefix::Milli, NumericBaseType::I32),
        get_control_id_filtered, mark_changed_control_id_filtered;
    iq_filtered: Ampere = |v| Ampere::quantize(v.iq_filtered, Prefix::Milli, NumericBaseType::I32),
        get_control_iq_filtered, mark_changed_control_iq_filtered;
    i_motor: Ampere = |v| Ampere::quantize(v.i_motor, Prefix::Milli, NumericBaseType::I32),
        get_control_i_motor, mark_changed_control_i_motor;
    i_input: Ampere = |v| Ampere::quantize(v.i_input, Prefix::Milli, NumericBaseType::I32),
        get_control_i_input, mark_changed_control_i_input;
    duty_now: Ratio = |v| Ratio::quantize(v.duty_now, Prefix::Micro, NumericBaseType::I32),
        get_control_duty_now, mark_changed_control_duty_now;
    torque: Torque = |v| Torque::quantize(v.torque, Prefix::Milli, NumericBaseType::I32),
        get_control_torque, mark_changed_control_torque;
    position: Degree = |v| Degree::quantize(v.position_deg, Prefix::Milli, NumericBaseType::I32),
        get_control_position, mark_changed_control_position;
    observer_error: Degree = |v| Degree::quantize(v.observer_error_deg, Prefix::Milli, NumericBaseType::I32),
        get_control_observer_error, mark_changed_control_observer_error;
    speed_true: AngularVelocity = |v| AngularVelocity::quantize(rad_per_s(v.rpm_true), Prefix::Milli, NumericBaseType::I32),
        get_control_speed_true, mark_changed_control_speed_true;
);

tier!(telemetry: TelemetryValues => TelemetryQuantities, mark_telemetry;
    time: Second = |v| Second::quantize(v.time_s, Prefix::Milli, NumericBaseType::U32),
        get_telemetry_time, mark_changed_telemetry_time;
    charge_drawn: Coulomb = |v| Coulomb::quantize(v.amp_hours * SECONDS_PER_HOUR, Prefix::Unit, NumericBaseType::U32),
        get_telemetry_charge_drawn, mark_changed_telemetry_charge_drawn;
    charge_returned: Coulomb = |v| Coulomb::quantize(v.amp_hours_charged * SECONDS_PER_HOUR, Prefix::Unit, NumericBaseType::U32),
        get_telemetry_charge_returned, mark_changed_telemetry_charge_returned;
    energy_drawn: Joule = |v| Joule::quantize(v.watt_hours * SECONDS_PER_HOUR, Prefix::Unit, NumericBaseType::U32),
        get_telemetry_energy_drawn, mark_changed_telemetry_energy_drawn;
    energy_returned: Joule = |v| Joule::quantize(v.watt_hours_charged * SECONDS_PER_HOUR, Prefix::Unit, NumericBaseType::U32),
        get_telemetry_energy_returned, mark_changed_telemetry_energy_returned;
    tachometer: Fixed<Sector, One, i32> = |v| Fixed::new(v.tachometer),
        get_telemetry_tachometer, mark_changed_telemetry_tachometer;
    tachometer_abs: Fixed<Sector, One, u32> = |v| Fixed::new(v.tachometer_abs),
        get_telemetry_tachometer_abs, mark_changed_telemetry_tachometer_abs;
    v_in: Volt = |v| Volt::quantize(v.v_in, Prefix::Milli, NumericBaseType::I32),
        get_telemetry_v_in, mark_changed_telemetry_v_in;
    power_in: Watt = |v| Watt::quantize(v.power_in, Prefix::Centi, NumericBaseType::I32),
        get_telemetry_power_in, mark_changed_telemetry_power_in;
    avg_motor_current: Ampere = |v| Ampere::quantize(v.avg_motor_current, Prefix::Milli, NumericBaseType::I32),
        get_telemetry_avg_motor_current, mark_changed_telemetry_avg_motor_current;
    avg_input_current: Ampere = |v| Ampere::quantize(v.avg_input_current, Prefix::Milli, NumericBaseType::I32),
        get_telemetry_avg_input_current, mark_changed_telemetry_avg_input_current;
    fault: motor_demo_api::Fault = |v| v.fault,
        get_telemetry_fault, mark_changed_telemetry_fault;
);

/// Setpoints, sim settings and methods
impl Device {
    // --8<-- [start:observe_state]
    fn observe_state(&mut self) -> &mut api_impl::ObserveState<api_impl::ObserveBatches<'static>> {
        &mut self.observe
    }
    // --8<-- [end:observe_state]

    async fn get_telemetry_real_time_factor(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Ratio, CommonError<'_>> {
        GetResult::Value(Ratio::from_f32(self.real_time_factor))
    }

    async fn set_control_mode(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: ControlMode,
    ) -> SetResult<CommonError<'_>> {
        if matches!(value, ControlMode::Unknown(_)) {
            return SetResult::SetError(CommonError::Unsupported);
        }
        self.manual();
        self.ctl.set.mode = value;
        self.ctl.clear_fault();
        self.mark_changed_control_mode();
        SetResult::Set
    }

    async fn get_control_mode(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<ControlMode, CommonError<'_>> {
        GetResult::Value(self.ctl.set.mode)
    }

    async fn set_control_sensor_mode(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: SensorMode,
    ) -> SetResult<CommonError<'_>> {
        if matches!(value, SensorMode::Unknown(_)) {
            return SetResult::SetError(CommonError::Unsupported);
        }
        self.ctl.set.sensor_mode = value;
        self.mark_changed_control_sensor_mode();
        SetResult::Set
    }

    async fn get_control_sensor_mode(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<SensorMode, CommonError<'_>> {
        GetResult::Value(self.ctl.set.sensor_mode)
    }

    async fn set_control_duty_target(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Ratio,
    ) -> SetResult<CommonError<'_>> {
        let value = value.to_f32();
        if !(-0.95..=0.95).contains(&value) {
            return SetResult::SetError(invalid_argument("out of range"));
        }
        self.manual();
        self.ctl.set.duty = value;
        self.mark_changed_control_duty_target();
        SetResult::Set
    }

    async fn get_control_duty_target(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Ratio, CommonError<'_>> {
        GetResult::Value(Ratio::quantize(
            self.ctl.set.duty,
            Prefix::Micro,
            NumericBaseType::I32,
        ))
    }

    async fn set_control_current_target(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Ampere,
    ) -> SetResult<CommonError<'_>> {
        let value = value.to_f32();
        if !value.is_finite() {
            return SetResult::SetError(invalid_argument("not finite"));
        }
        self.manual();
        self.ctl.set.current = value;
        self.mark_changed_control_current_target();
        SetResult::Set
    }

    async fn get_control_current_target(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Ampere, CommonError<'_>> {
        GetResult::Value(Ampere::quantize(
            self.ctl.set.current,
            Prefix::Milli,
            NumericBaseType::I32,
        ))
    }

    async fn set_control_speed_target(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: AngularVelocity,
    ) -> SetResult<CommonError<'_>> {
        let erpm = rpm(value.to_f32());
        if !erpm.is_finite() {
            return SetResult::SetError(invalid_argument("not finite"));
        }
        self.manual();
        self.ctl.set.erpm = erpm;
        self.mark_changed_control_speed_target();
        SetResult::Set
    }

    async fn get_control_speed_target(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<AngularVelocity, CommonError<'_>> {
        GetResult::Value(AngularVelocity::quantize(
            rad_per_s(self.ctl.set.erpm),
            Prefix::Milli,
            NumericBaseType::I32,
        ))
    }

    async fn set_sim_time_scale(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Ratio,
    ) -> SetResult<CommonError<'_>> {
        let value = value.to_f32();
        if !(1e-4..=1e3).contains(&value) {
            return SetResult::SetError(invalid_argument("out of range"));
        }
        self.time_scale = value;
        SetResult::Set
    }

    async fn get_sim_time_scale(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Ratio, CommonError<'_>> {
        GetResult::Value(Ratio::from_f32(self.time_scale))
    }

    async fn set_sim_load(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Load,
    ) -> SetResult<CommonError<'_>> {
        if matches!(value, Load::Unknown(_)) {
            return SetResult::SetError(CommonError::Unsupported);
        }
        self.load = value;
        self.motor.set_load(sim_load(value));
        SetResult::Set
    }

    async fn get_sim_load(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Load, CommonError<'_>> {
        GetResult::Value(self.load)
    }

    async fn set_sim_motor(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Preset,
    ) -> SetResult<CommonError<'_>> {
        if matches!(value, Preset::Unknown(_)) {
            return SetResult::SetError(CommonError::Unsupported);
        }
        self.preset = value;
        self.restart();
        SetResult::Set
    }

    async fn get_sim_motor(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Preset, CommonError<'_>> {
        GetResult::Value(self.preset)
    }

    async fn set_sim_profile(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Profile,
    ) -> SetResult<CommonError<'_>> {
        if matches!(value, Profile::Unknown(_)) {
            return SetResult::SetError(CommonError::Unsupported);
        }
        if value != self.profile {
            self.profile_start_us = self.now_us();
        }
        self.profile = value;
        SetResult::Set
    }

    async fn get_sim_profile(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Profile, CommonError<'_>> {
        GetResult::Value(self.profile)
    }

    async fn sim_inject(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        fault: InjectFault,
    ) -> RpcResult<()> {
        let f = self.motor.faults_mut();
        match fault {
            InjectFault::Clear | InjectFault::Unknown(_) => *f = Faults::default(),
            InjectFault::CurrentOffset { phase, offset } => {
                // the index's bounds keep it within the three phases
                f.current_offset_a[usize::from(phase.get())] = offset.to_f32();
            }
            InjectFault::EncoderMissedCounts { probability } => {
                f.encoder_missed_probability = probability.to_f32().clamp(0.0, 1.0)
            }
            InjectFault::MissedPulses { probability } => {
                f.missed_pulse_probability = probability.to_f32().clamp(0.0, 1.0)
            }
            InjectFault::BusVoltageOffset { offset } => f.vdc_offset_v = offset.to_f32(),
        }
        RpcResult::Ready(())
    }

    async fn sim_reset(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.restart();
        RpcResult::Ready(())
    }
}

// --8<-- [start:server]
pub mod api_impl {
    wire_weaver::ww_codegen!(
        motor_demo_api :: MotorDemo for super::Device,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        observe_cells = "root_foc",
    );
}
// --8<-- [end:server]

impl WireWeaverAsyncApiBackend for Device {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> wire_weaver::ww_version::FullVersion<'_> {
        motor_demo_api::MOTOR_DEMO_FULL_GID
    }
}

/// Where the device is reachable.
#[derive(Clone, Debug)]
pub enum Medium {
    /// In this process, under a path: `ClientConfig::in_process_path(path)`.
    InProcess(String),
    /// A UDP socket bound to this address: `ClientConfig::udp_addr(addr)`.
    Udp(SocketAddr),
    /// Simulated UDP datagrams in this process, under a path: `ClientConfig::in_process_path(path)`.
    SimulatedUdp(String),
}

/// A device registered or bound to its medium, so a host can connect, and not yet serving.
pub struct Bound(BoundMedium);

enum BoundMedium {
    InProcess(in_process::DeviceTx, in_process::DeviceRx),
    Udp(std::net::UdpSocket),
    SimulatedUdp(in_process::UdpPort),
}

/// Binds a device to `medium`.
pub fn bind(medium: &Medium) -> anyhow::Result<Bound> {
    Ok(Bound(match medium {
        Medium::Udp(addr) => {
            let socket = std::net::UdpSocket::bind(addr)?;
            socket.set_nonblocking(true)?;
            BoundMedium::Udp(socket)
        }
        Medium::InProcess(path) => {
            let (tx, rx) = in_process::device(path, MAX_MESSAGE_LEN);
            BoundMedium::InProcess(tx, rx)
        }
        Medium::SimulatedUdp(path) => BoundMedium::SimulatedUdp(in_process::udp_device(path)),
    }))
}

impl Bound {
    /// Address of the UDP socket, with the port the system picked for port 0.
    pub fn udp_addr(&self) -> Option<SocketAddr> {
        match &self.0 {
            BoundMedium::Udp(socket) => socket.local_addr().ok(),
            BoundMedium::InProcess(..) | BoundMedium::SimulatedUdp(_) => None,
        }
    }

    /// Runs the device until the future is dropped. The future is not `Send`: await it on a current-thread runtime
    /// or spawn it in a `LocalSet`.
    pub async fn serve(self, opts: Options) -> anyhow::Result<()> {
        let mut device = Device::new(opts);
        match self.0 {
            BoundMedium::Udp(socket) => {
                serve_udp(Socket(UdpSocket::from_std(socket)?), &mut device).await
            }
            BoundMedium::SimulatedUdp(socket) => serve_udp(socket, &mut device).await,
            BoundMedium::InProcess(tx, rx) => serve_in_process(tx, rx, &mut device).await,
        }
        Ok(())
    }
}

/// A device running in its own thread, stopped when dropped.
pub struct DeviceThread {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
    /// Address of the UDP socket, with the port the system picked for port 0.
    pub udp_addr: Option<SocketAddr>,
}

impl DeviceThread {
    /// Run until the device fails (e.g., its socket does).
    pub fn join(mut self) -> anyhow::Result<()> {
        // kept until the thread ends: dropping it would stop the device
        let _stop = self.stop.take();
        self.wait()
    }

    fn wait(&mut self) -> anyhow::Result<()> {
        match self.thread.take() {
            Some(t) => t
                .join()
                .map_err(|e| anyhow::anyhow!("device thread panicked: {e:?}"))?,
            None => Ok(()),
        }
    }
}

impl Drop for DeviceThread {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            // the thread may have ended already
            _ = stop.send(());
        }
        if let Err(e) = self.wait() {
            tracing::error!("motor_demo device: {e:#}");
        }
    }
}

/// Start a device on `medium` in a thread of its own.
pub fn spawn(medium: &Medium, opts: Options) -> anyhow::Result<DeviceThread> {
    // ww_device futures are not Send: the device gets a thread and a runtime of its own
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // bound or registered before the thread starts, so a host can connect as soon as this returns
    let bound = bind(medium)?;
    let udp_addr = bound.udp_addr();
    let (stop, stopped) = oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("motor_demo device".into())
        .spawn(move || {
            rt.block_on(async move {
                tokio::select! {
                    _ = stopped => Ok(()),
                    served = bound.serve(opts) => served,
                }
            })
        })?;
    Ok(DeviceThread {
        stop: Some(stop),
        thread: Some(thread),
        udp_addr,
    })
}

fn link_config() -> LinkConfig<'static> {
    LinkConfig::new(
        motor_demo_api::MOTOR_DEMO_FULL_GID,
        motor_demo_api::MOTOR_DEMO_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

async fn serve_in_process(tx: in_process::DeviceTx, rx: in_process::DeviceRx, device: &mut Device) {
    let mut scratch = [0u8; MAX_MESSAGE_LEN];
    let mut event_scratch = [0u8; MAX_MESSAGE_LEN];
    let server = ww_device::Server::new(
        link_config(),
        tx,
        rx,
        TokioClock::new(),
        &mut scratch,
        &mut event_scratch,
    );
    run(server, device).await;
}

/// ww_device's UDP medium on a tokio socket
struct Socket(UdpSocket);

impl DatagramSocket for Socket {
    type Addr = SocketAddr;
    type RecvError = std::io::Error;
    type SendError = std::io::Error;

    async fn recv_from(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        self.0.recv_from(buf).await
    }

    async fn send_to(&self, datagram: &[u8], addr: SocketAddr) -> std::io::Result<()> {
        self.0.send_to(datagram, addr).await.map(|_| ())
    }
}

async fn serve_udp<S: DatagramSocket<Addr: SessionKey>>(socket: S, device: &mut Device) {
    let mut buffers = Box::new(UdpBuffers::<MAX_MESSAGE_LEN>::new());
    let server = udp_server(link_config(), &socket, TokioClock::new(), &mut buffers);
    run(server, device).await;
}

/// Simulated time against real time.
struct Pace {
    /// Real time and device steps at the last change of pace.
    anchor: (Instant, u64),
    scale: f32,
    /// Real time and steps at the start of the current real time factor window.
    window: (Instant, u64),
}

impl Pace {
    fn new(now: Instant, steps: u64, scale: f32) -> Self {
        Pace {
            anchor: (now, steps),
            scale,
            window: (now, steps),
        }
    }

    /// Steps the device should have done by `now`.
    fn target(&self, now: Instant) -> u64 {
        let real = now.duration_since(self.anchor.0).as_secs_f64();
        self.anchor.1 + (real * self.scale as f64 * PWM_HZ as f64) as u64
    }
}

/// Real time a tick may spend stepping before the simulation falls behind.
const TICK_BUDGET: Duration = Duration::from_millis(4);

async fn run<Tx: MessageTx<Key = Rx::Key>, Rx: MessageRx<Key: SessionKey>, const N: usize>(
    mut server: ww_device::Server<'_, Tx, Rx, TokioClock, (), N>,
    device: &mut Device,
) {
    let mut buf = [0u8; MAX_MESSAGE_LEN];
    let mut scratch = ww_stream::batch::Scratch::<SCRATCH_BYTES>::new();
    let mut tick = tokio::time::interval(Duration::from_millis(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pace = Pace::new(Instant::now(), device.steps, device.time_scale);
    loop {
        tokio::select! {
            // requests first, in a fixed order: a run on the paused clock repeats itself
            biased;
            ready = server.wait() => {
                _ = server.handle(ready, device).await;
            }
            _ = tick.tick() => {
                let now = Instant::now();
                if device.time_scale != pace.scale {
                    pace = Pace::new(now, device.steps, device.time_scale);
                }
                let target = pace.target(now);
                let mut n = 0u32;
                while device.steps < target {
                    // --8<-- [start:poll]
                    device.step();
                    if server.is_up() {
                        _ = device
                            .poll_properties(&mut server.sink(), (), device.now_us(), &mut buf, &mut scratch)
                            .await;
                    }
                    // --8<-- [end:poll]
                    n += 1;
                    if n.is_multiple_of(64) && now.elapsed() > TICK_BUDGET {
                        // can't keep up: fall behind for good rather than catch up in a burst later
                        pace.anchor = (Instant::now(), device.steps);
                        break;
                    }
                }
                let window = now.duration_since(pace.window.0);
                if window >= Duration::from_millis(500) {
                    let sim = (device.steps - pace.window.1) as f64 / PWM_HZ as f64;
                    device.real_time_factor = (sim / window.as_secs_f64()) as f32;
                    pace.window = (now, device.steps);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Device time runs at `time_scale` times real time from the last change of pace: 5 × 10 ms of real time is
    /// 50 ms of device time, 1250 PWM periods.
    #[test]
    fn pace_follows_the_time_scale() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let fast = Pace::new(t0, 1_000, 5.0);
        assert_eq!(fast.target(ms(10)), 1_000 + 1_250);
        assert_eq!(fast.target(ms(1_000)), 1_000 + 5 * PWM_HZ as u64);
        let slow = Pace::new(t0, 0, 0.1);
        assert_eq!(slow.target(ms(1_000)), PWM_HZ as u64 / 10);
    }
}
