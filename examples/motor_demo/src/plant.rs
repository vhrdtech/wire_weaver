//! The motor the controller drives: a permanent magnet synchronous motor in the rotor (dq) frame, an average
//! inverter, one rotating mass with a load, and sensors with offsets, noise and quantisation.
//!
//! Each [Motor::step] holds the leg duties for one PWM period and integrates it in 10 µs pieces. With the inverter
//! off the phase currents are zero. The same parameters, seed and inputs give the same run on every PC: the
//! trigonometry comes from `libm` and the noise from a seeded generator.
//!
//! All values are `f32` in SI units; the device turns them into the quantities of its API.

use core::f32::consts::TAU;

/// Pieces one step is integrated in.
const SUBSTEPS: u32 = 4;
const SQRT3_BY_2: f32 = 0.866_025_4;
const ONE_BY_SQRT3: f32 = 0.577_350_26;

/// A motor, its inverter and its sensors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotorParams {
    /// Pole pairs
    pub pole_pairs: u32,
    /// Phase resistance, Ω
    pub rs_ohm: f32,
    /// d axis inductance, H
    pub ld_h: f32,
    /// q axis inductance, H
    pub lq_h: f32,
    /// Flux linkage of the magnets, Wb
    pub flux_wb: f32,
    /// Inertia of the rotor, kg·m²
    pub inertia_kgm2: f32,
    /// Viscous friction, N·m·s/rad
    pub viscous_nms: f32,
    /// Dry friction, N·m
    pub coulomb_nm: f32,
    /// DC link voltage, V
    pub vdc_v: f32,
    /// Phase current readings span this much either way, A, in 12 bits
    pub current_full_scale_a: f32,
    /// Noise of a phase current reading, A rms
    pub current_noise_a: f32,
    /// Offsets of the three current readings, A, for the controller to calibrate out
    pub current_offset_a: [f32; 3],
    /// DC link voltage readings span 0 to this, V, in 12 bits
    pub vdc_full_scale_v: f32,
    /// Noise of the DC link voltage reading, V rms
    pub vdc_noise_v: f32,
    /// Encoder counts per mechanical turn
    pub encoder_cpr: u32,
}

/// Ready-made motors.
pub mod presets {
    use super::MotorParams;

    /// The hobby outrunner the VESC firmware assumes before motor detection: 14 poles on a 3 cell battery.
    pub fn vesc_outrunner() -> MotorParams {
        MotorParams {
            pole_pairs: 7,
            rs_ohm: 0.015,
            ld_h: 7e-6,
            lq_h: 7e-6,
            flux_wb: 0.00245,
            inertia_kgm2: 5e-5,
            viscous_nms: 2e-6,
            coulomb_nm: 0.002,
            vdc_v: 11.1,
            current_full_scale_a: 165.0,
            current_noise_a: 0.1,
            current_offset_a: [0.3, -0.2, 0.1],
            vdc_full_scale_v: 61.8,
            vdc_noise_v: 0.02,
            encoder_cpr: 8192,
        }
    }

    /// A small 48 V industrial servo with surface magnets.
    pub fn industrial_spm() -> MotorParams {
        MotorParams {
            pole_pairs: 4,
            rs_ohm: 0.3,
            ld_h: 0.6e-3,
            lq_h: 0.6e-3,
            flux_wb: 0.0167,
            inertia_kgm2: 4e-5,
            viscous_nms: 1e-5,
            coulomb_nm: 0.01,
            vdc_v: 48.0,
            current_full_scale_a: 25.0,
            current_noise_a: 0.01,
            current_offset_a: [0.05, -0.03, 0.02],
            vdc_full_scale_v: 60.0,
            vdc_noise_v: 0.02,
            encoder_cpr: 4096,
        }
    }

    /// A 48 V motor with interior magnets: its q inductance is larger than its d inductance.
    pub fn ipm() -> MotorParams {
        MotorParams {
            pole_pairs: 4,
            rs_ohm: 0.05,
            ld_h: 0.2e-3,
            lq_h: 0.45e-3,
            flux_wb: 0.012,
            inertia_kgm2: 2e-4,
            viscous_nms: 2e-5,
            coulomb_nm: 0.02,
            vdc_v: 48.0,
            current_full_scale_a: 100.0,
            current_noise_a: 0.05,
            current_offset_a: [0.1, -0.1, 0.05],
            vdc_full_scale_v: 60.0,
            vdc_noise_v: 0.02,
            encoder_cpr: 4096,
        }
    }
}

/// What the shaft drives. A positive load torque opposes positive rotation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Load {
    /// Only the motor's own friction
    #[default]
    None,
    /// Torque `b·ω`, `b` in N·m·s/rad
    Viscous(f32),
    /// A propeller: torque `k·ω·|ω|`, `k` in N·m·s²/rad²
    Fan(f32),
    /// A constant torque, N·m, also at standstill
    Constant(f32),
    /// The shaft is held still
    Locked,
}

/// What the controller tells the inverter to do for one step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drive {
    /// All transistors off
    Off,
    /// Duty of legs a, b and c, 0..=1
    Duty([f32; 3]),
}

/// What the controller measures, taken at the end of a step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sensors {
    /// Phase currents a, b and c, A
    pub i_abc_a: [f32; 3],
    /// DC link voltage, V
    pub vdc_v: f32,
    /// Encoder position within a mechanical turn, counts
    pub encoder_count: u32,
}

/// The true state, which a real controller can't see.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Truth {
    /// Time since the start, s
    pub time_s: f64,
    /// Electrical angle of the d axis from phase a, rad in [0, 2π)
    pub theta_e: f32,
    /// Electrical speed, rad/s
    pub omega_e: f32,
    /// Mechanical speed, rad/s
    pub omega_m: f32,
    /// d current, A
    pub i_d: f32,
    /// q current, A
    pub i_q: f32,
    /// Energy drawn from the DC link, Wh
    pub energy_drawn_wh: f64,
}

/// Broken sensors and a broken inverter. [Faults::default] is healthy.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Faults {
    /// Extra offset of each phase current reading, A
    pub current_offset_a: [f32; 3],
    /// Extra offset of the DC link voltage reading, V
    pub vdc_offset_v: f32,
    /// Chance per step that the encoder loses a count, which stays lost
    pub encoder_missed_probability: f32,
    /// Chance per step and leg that the leg's pulse is missed
    pub missed_pulse_probability: f32,
}

/// Seeded pseudo-random numbers (splitmix64), the same on every target.
#[derive(Clone, Copy, Debug)]
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    fn uniform(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 * (1.0 / 16_777_216.0)
    }

    /// Standard normal (Box-Muller).
    fn normal(&mut self) -> f32 {
        let radius = libm::sqrtf(-2.0 * libm::logf(1.0 - self.uniform()));
        radius * libm::cosf(TAU * self.uniform())
    }
}

/// The simulated motor.
#[derive(Clone, Debug)]
pub struct Motor {
    params: MotorParams,
    load: Load,
    faults: Faults,
    truth: Truth,
    /// Mechanical angle, multi-turn, rad
    theta_m: f64,
    sensors: Sensors,
    /// Encoder counts lost to the fault
    lost_counts: u32,
    /// Sensor noise and faults draw from streams of their own: a fault doesn't change the noise
    noise: Rng,
    chance: Rng,
}

impl Motor {
    /// A motor at rest, its sensor noise drawn from `seed`.
    pub fn new(params: MotorParams, seed: u64) -> Self {
        let mut motor = Motor {
            params,
            load: Load::None,
            faults: Faults::default(),
            truth: Truth::default(),
            theta_m: 0.0,
            sensors: Sensors::default(),
            lost_counts: 0,
            noise: Rng(seed),
            chance: Rng(!seed),
        };
        motor.sample();
        motor
    }

    /// Changes what the shaft drives.
    pub fn set_load(&mut self, load: Load) {
        self.load = load;
    }

    /// The faults in effect.
    pub fn faults(&self) -> &Faults {
        &self.faults
    }

    /// Breaks or repairs the sensors and the inverter.
    pub fn faults_mut(&mut self) -> &mut Faults {
        &mut self.faults
    }

    /// The readings at the end of the last step.
    pub fn sensors(&self) -> &Sensors {
        &self.sensors
    }

    /// The true state after the last step.
    pub fn truth(&self) -> &Truth {
        &self.truth
    }

    /// Holds `drive` for `dt_s` seconds, one PWM period, and samples the sensors.
    pub fn step(&mut self, drive: &Drive, dt_s: f32) {
        // the αβ voltage the legs put on the motor, constant over the step
        let voltage = match drive {
            Drive::Off => None,
            Drive::Duty(duty) => {
                let mut d = duty.map(|d| d.clamp(0.0, 1.0));
                for leg in &mut d {
                    if self.chance.uniform() < self.faults.missed_pulse_probability {
                        *leg = 0.0;
                    }
                }
                let alpha = (2.0 * d[0] - d[1] - d[2]) / 3.0 * self.params.vdc_v;
                let beta = (d[1] - d[2]) * ONE_BY_SQRT3 * self.params.vdc_v;
                Some((alpha, beta))
            }
        };
        let h = dt_s / SUBSTEPS as f32;
        for _ in 0..SUBSTEPS {
            self.substep(voltage, h);
        }
        self.truth.time_s += f64::from(dt_s);
        self.sample();
    }

    /// Integrates `h` seconds: the currents (the resistive term implicit), then the rotor.
    fn substep(&mut self, voltage: Option<(f32, f32)>, h: f32) {
        let p = self.params;
        let t = &mut self.truth;
        match voltage {
            None => (t.i_d, t.i_q) = (0.0, 0.0),
            Some((alpha, beta)) => {
                let (sin, cos) = libm::sincosf(t.theta_e);
                let v_d = cos * alpha + sin * beta;
                let v_q = cos * beta - sin * alpha;
                t.i_d = (t.i_d + h / p.ld_h * (v_d + t.omega_e * p.lq_h * t.i_q))
                    / (1.0 + h * p.rs_ohm / p.ld_h);
                t.i_q = (t.i_q + h / p.lq_h * (v_q - t.omega_e * (p.ld_h * t.i_d + p.flux_wb)))
                    / (1.0 + h * p.rs_ohm / p.lq_h);
                let power_w = 1.5 * (v_d * t.i_d + v_q * t.i_q);
                if power_w > 0.0 {
                    t.energy_drawn_wh += f64::from(power_w * h) / 3600.0;
                }
            }
        }
        let torque =
            1.5 * p.pole_pairs as f32 * (p.flux_wb * t.i_q + (p.ld_h - p.lq_h) * t.i_d * t.i_q);
        let omega = t.omega_m;
        let load = match self.load {
            Load::None | Load::Locked => 0.0,
            Load::Viscous(b) => b * omega,
            Load::Fan(k) => k * omega * omega.abs(),
            Load::Constant(torque) => torque,
        };
        let net = torque - load - p.viscous_nms * omega;
        let stuck = omega == 0.0 && net.abs() <= p.coulomb_nm;
        t.omega_m = if self.load == Load::Locked || stuck {
            0.0
        } else {
            // dry friction opposes the motion, or at standstill the torque that starts it
            let friction = p
                .coulomb_nm
                .copysign(if omega == 0.0 { net } else { omega });
            let next = omega + h * (net - friction) / p.inertia_kgm2;
            // friction stops the rotor, it doesn't turn it round
            if omega * next < 0.0 && net.abs() <= p.coulomb_nm {
                0.0
            } else {
                next
            }
        };
        self.theta_m += f64::from(t.omega_m * h);
        let electrical = self.theta_m * f64::from(p.pole_pairs);
        t.theta_e = electrical.rem_euclid(core::f64::consts::TAU) as f32;
        t.omega_e = t.omega_m * p.pole_pairs as f32;
    }

    /// Reads the sensors: offset, noise, then the ADC's and the encoder's steps.
    fn sample(&mut self) {
        let p = self.params;
        let (sin, cos) = libm::sincosf(self.truth.theta_e);
        let alpha = cos * self.truth.i_d - sin * self.truth.i_q;
        let beta = sin * self.truth.i_d + cos * self.truth.i_q;
        let currents = [
            alpha,
            -0.5 * alpha + SQRT3_BY_2 * beta,
            -0.5 * alpha - SQRT3_BY_2 * beta,
        ];
        let step_a = 2.0 * p.current_full_scale_a / 4096.0;
        for (k, current) in currents.into_iter().enumerate() {
            let read = current
                + p.current_offset_a[k]
                + self.faults.current_offset_a[k]
                + p.current_noise_a * self.noise.normal();
            let code = libm::roundf(read / step_a).clamp(-2048.0, 2047.0);
            self.sensors.i_abc_a[k] = code * step_a;
        }
        let step_v = p.vdc_full_scale_v / 4096.0;
        let read = p.vdc_v + self.faults.vdc_offset_v + p.vdc_noise_v * self.noise.normal();
        self.sensors.vdc_v = libm::roundf(read / step_v).clamp(0.0, 4095.0) * step_v;
        if self.chance.uniform() < self.faults.encoder_missed_probability {
            self.lost_counts = self.lost_counts.wrapping_add(1);
        }
        let cpr = i64::from(p.encoder_cpr);
        let counts = libm::floor(self.theta_m * cpr as f64 / core::f64::consts::TAU) as i64;
        self.sensors.encoder_count = (counts - i64::from(self.lost_counts)).rem_euclid(cpr) as u32;
    }
}
