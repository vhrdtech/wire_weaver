//! `ww_si` quantities through the dynamic client (CLT-31): values read from a device over the in-process transport,
//! recognized from introspection data alone and shown with their units, the same text as the typed `Display`. `Fixed`
//! values (STD-55) written with and without their default bounds, carried with all four arguments in the model.

#[cfg(test)]
mod tests {
    use quantities_api::{BoardTemp, DegreePerSecond, Mdps70, Rpm, Shaft, Widget};
    use std::fmt::Write as _;
    use std::sync::{Arc, Mutex};
    use tests_common::TestDevice;
    use wire_weaver::prelude::*;
    use wire_weaver_cli::cmd::introspect::{IntrospectView, render};
    use wire_weaver_client::ww_self::{
        self, ApiItemKindOwned, FieldsValueOwned, GenericArgOwned, TypeOwned, ValueOwned,
    };
    use wire_weaver_client::{ClientConfig, DynClient, DynResource};
    use ww_quantity::{CountKind, DynCount, DynPrefix, DynQuantity, DynUnit, is_quantity, unit_of};
    use ww_si::origins::{Angle, DeviceMicros};
    use ww_si::prefix::{
        Centi, Deca, Deci, FullScale, Kibi, Micro, Milli, One, Product, Quotient, Rational,
    };
    use ww_si::units::{
        self, AngularVelocity, Degree, Frame, Item, Meter, Per, Ratio, Sample, Times, Torque,
    };
    use ww_si::ww_numeric::NumericValue;
    use ww_si::{
        Ampere, AnyQuantity, Dim, Fixed, FixedScale, Index, IndexFrom1, Magnitude, Micros, Point,
        Prefix, Quantity, Range, RangeDec, SIExpr, Seq, Timed, Unbounded, Unit, Volt,
    };

    type Damping = Quantity<Per<Torque, AngularVelocity>>;
    type Rail = Quantity<units::Volt, RangeDec<0, 33, -1>>;
    /// `B` left out, as in the API's `timeout`
    type Timeout = Fixed<units::Second, Milli, u16>;
    type Window = Fixed<units::Second, Milli, u16, Range<1, 5000>>;
    type Sense = Fixed<units::Volt, Milli, f32>;
    type RawSense = Fixed<units::Volt, Milli, f32, ww_si::MaybeNan>;
    type Size = Fixed<units::Byte, One, u32>;
    type Adc = Fixed<units::Volt, FullScale<Rational<33, 10>, 12>, u16>;
    type Gyro = Fixed<DegreePerSecond, Mdps70, i16>;
    type Belt = Fixed<Times<Per<Ratio, units::Second>, Meter>, Milli, u16>;
    type BoardTemperature = Point<BoardTemp, Fixed<units::Kelvin, Rational<1, 256>, i16>>;
    type Heading = Point<Angle<Degree>, Fixed<Degree, Centi, u16>>;
    type ShaftAngle = Point<Shaft, Fixed<Degree, Centi, i32>>;
    type Voice = ww_si::codec::Coded<
        ww_si::codec::MuLaw,
        Fixed<units::Ratio, ww_si::prefix::Pow2<-13>, i16>,
        u8,
    >;
    type Luma = ww_si::codec::Coded<
        ww_si::codec::Transfer<ww_si::codec::video::Narrow10, ww_si::codec::video::Pq>,
        ww_si::codec::video::NarrowSignal10,
        u16,
    >;
    type Uptime = Fixed<units::Second, Micro, u64>;
    type Buffer = Fixed<units::Byte, Kibi, u16>;
    type Delay = Fixed<units::Second, Micro, u32, Range<0, 5000000>>;
    type Waited = Fixed<units::Second, Milli, u32>;
    type Input = IndexFrom1<Item, u8, Range<1, 4>>;
    /// mV times mA (STD-83)
    type Power = Fixed<units::Watt, Product<Milli, Milli>, i32>;
    /// mV per µA (STD-83)
    type Transimpedance = Fixed<Per<units::Volt, units::Ampere>, Quotient<Milli, Micro>, i32>;
    type Height = Fixed<units::Of<ww_si::quantities::Height, units::Meter>, Milli, u16>;
    type Width = Fixed<units::Of<ww_si::quantities::Width, units::Meter>, Milli, u16>;
    type Shunt = Fixed<units::Ohm, Milli, u16>;
    type NcoPhase = Fixed<units::Phase<units::Degree>, Centi, u16>;
    type Field = Fixed<ww_si::systems::gaussian::Gauss, Milli, i16>;
    type Survey = Fixed<quantities_api::Gamma, One, i32>;

    /// An MP4 track's timescale, 15 360 ticks a second: 1/15 · 2⁻¹⁰ in a `RunScale`'s canonical form.
    fn time_base() -> ww_si::RunScale {
        ww_si::RunScale::ratio(1, 15_360).unwrap()
    }

    struct Values {
        voltage: Volt,
        rail: Rail,
        duty: Quantity<units::Ratio>,
        damping: Damping,
        speed: Quantity<Rpm>,
        fan: Quantity<fan_api::Rpm>,
        /// The `AnyQuantity` property, serialized.
        sensor: Vec<u8>,
        timeout: Timeout,
        window: Window,
        sense: Sense,
        raw_sense: RawSense,
        uptime: Uptime,
        buffer: Buffer,
        /// The last `delay` the `wait` method got.
        delay: Option<Delay>,
        input: Input,
        sample: Index<Sample, u32>,
        frame: Seq<Frame, u16>,
        widgets: Index<Widget, u16>,
        voice: Voice,
        luma: Luma,
    }

    /// A pressure sensor input in bar, a unit `ww_si` doesn't have: sent with its dimension and scale.
    fn bar() -> SIExpr<'static> {
        SIExpr::Def(BAR)
    }

    const BAR: ww_si::exact_units::UnitDef<'static> = ww_si::exact_units::UnitDef {
        id: ww_si::exact_units::MarkerId {
            crate_name: "quantities",
            name: "Bar",
        },
        names: ww_si::UnitNames::new("bar", ww_si::PrefixPolicy::Decimal),
        dim: Dim::new(-2, -1, 1, 0, 0, 0, 0),
        quantity: None,
        scale: Magnitude::pow10(5),
        provenance: ww_si::Provenance::Defined,
    };

    /// The definition `unit!` compiled for `U`, which the walker reads from source into the model.
    fn unit_def<U: Unit>() -> ww_si::exact_units::UnitDefOwned {
        (*U::EXPR.def().expect("a named unit")).into()
    }

    fn sensor() -> AnyQuantity<'static> {
        AnyQuantity::new(Prefix::Milli, 1013u16, bar())
    }

    fn values() -> Values {
        Values {
            voltage: Volt::milli(3300u16),
            rail: Rail::try_new(Prefix::Milli, 1800u16).unwrap(),
            duty: Quantity::new(
                Prefix::from_magnitude(&Magnitude::ratio(1, 65535)).unwrap(),
                32768u16,
            ),
            damping: Damping::from_f32(1.2e-4),
            speed: Quantity::<Rpm>::base(1500u16),
            fan: Quantity::<fan_api::Rpm>::base(900u16),
            sensor: sensor().to_ww_bytes(&mut [0u8; 64]).unwrap().to_vec(),
            timeout: Fixed::new(250),
            window: Window::bounded(100),
            sense: Sense::bounded(1.5),
            raw_sense: RawSense::of(f32::NAN),
            uptime: Uptime::new(1_730_000_000_000_000),
            buffer: Buffer::new(4),
            delay: None,
            input: Input::try_new(2).unwrap(),
            sample: Index::new(1000),
            frame: Seq::new(41),
            widgets: Index::new(5),
            // the largest positive sample, 8031
            voice: Voice::from_raw(0x80),
            // nominal white, 10 000 cd/m² exactly
            luma: Luma::try_from_raw(940).unwrap(),
        }
    }

    fn history() -> Vec<Timed<Ampere>> {
        (0..20u32)
            .map(|k| Timed {
                t: DeviceMicros::from_raw(1_000_000 + k * 40),
                value: Ampere::from_parts(Prefix::Milli, NumericValue::I32(152 - k as i32)),
            })
            .collect()
    }

    fn sizes() -> Vec<Timed<Size>> {
        (0..4u32)
            .map(|k| Timed {
                t: DeviceMicros::from_raw(100 + k),
                value: Fixed::new(512 << k),
            })
            .collect()
    }

    fn ticks() -> Vec<Timed<Micros<u32>>> {
        (0..4u32)
            .map(|k| Timed {
                t: DeviceMicros::from_raw(k),
                value: Fixed::new(1000 * k),
            })
            .collect()
    }

    mod server {
        use super::*;
        use tests_common::TestProcessEvents;
        use wire_weaver::shrink_wrap::Series;
        use wire_weaver::{GetResult, SetResult};

        pub struct Server {
            pub values: Arc<Mutex<Values>>,
            pub history: Vec<Timed<Ampere>>,
            pub sizes: Vec<Timed<Size>>,
            pub ticks: Vec<Timed<Micros<u32>>>,
            /// Bytes of the sensor value `get_sensor` returns.
            pub sensor: Vec<u8>,
        }

        impl Server {
            fn set_voltage(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Volt,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().voltage = value;
                SetResult::Set
            }

            fn get_voltage(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Volt, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().voltage)
            }

            fn set_rail(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Rail,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().rail = value;
                SetResult::Set
            }

            fn get_rail(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Rail, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().rail)
            }

            fn get_duty(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Quantity<units::Ratio>, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().duty)
            }

            fn history(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Series<'_, Timed<Ampere>>> {
                Ready(Series::new(&self.history))
            }

            fn set_damping(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Damping,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().damping = value;
                SetResult::Set
            }

            fn get_damping(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Damping, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().damping)
            }

            fn set_speed(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Quantity<Rpm>,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().speed = value;
                SetResult::Set
            }

            fn get_speed(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Quantity<Rpm>, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().speed)
            }

            fn set_fan(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Quantity<fan_api::Rpm>,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().fan = value;
                SetResult::Set
            }

            fn get_fan(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Quantity<fan_api::Rpm>, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().fan)
            }

            fn set_sensor(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: AnyQuantity<'_>,
            ) -> SetResult<CommonError<'_>> {
                let mut buf = [0u8; 256];
                let bytes = value.to_ww_bytes(&mut buf).unwrap();
                self.values.lock().unwrap().sensor = bytes.to_vec();
                SetResult::Set
            }

            fn get_sensor(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<AnyQuantity<'_>, CommonError<'_>> {
                self.sensor = self.values.lock().unwrap().sensor.clone();
                match AnyQuantity::from_ww_bytes(&self.sensor) {
                    Ok(q) => GetResult::Value(q),
                    Err(_) => GetResult::GetError(CommonError::WrongState {
                        reason: Detail::none(),
                    }),
                }
            }
        }

        impl Server {
            fn set_timeout(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Timeout,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().timeout = value;
                SetResult::Set
            }

            fn get_timeout(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Timeout, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().timeout)
            }

            // `B` written out: the same type as `Timeout`
            fn set_timeout_full(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Fixed<units::Second, Milli, u16, Unbounded>,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().timeout = value;
                SetResult::Set
            }

            fn get_timeout_full(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Fixed<units::Second, Milli, u16, Unbounded>, CommonError<'_>>
            {
                GetResult::Value(self.values.lock().unwrap().timeout)
            }

            fn get_adc(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Adc, CommonError<'_>> {
                GetResult::Value(Adc::new(2048))
            }

            fn get_gyro(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Gyro, CommonError<'_>> {
                GetResult::Value(Gyro::new(-100))
            }

            fn get_belt(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Belt, CommonError<'_>> {
                GetResult::Value(Belt::new(1500))
            }

            fn get_board_temp(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<BoardTemperature, CommonError<'_>> {
                GetResult::Value(BoardTemperature::from_raw(128))
            }

            fn get_heading(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Heading, CommonError<'_>> {
                GetResult::Value(Heading::from_raw(9000))
            }

            fn get_zoom(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Fixed<Ratio, Deci, u16, Range<10, 1000>>, CommonError<'_>> {
                GetResult::Value(Fixed::try_new(35).expect("within the bounds"))
            }

            fn get_gain(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Fixed<Ratio, Deca, f32>, CommonError<'_>> {
                GetResult::Value(Fixed::<Ratio, Deca, f32>::bounded(3.5))
            }

            fn get_shaft(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<ShaftAngle, CommonError<'_>> {
                GetResult::Value(ShaftAngle::from_raw(-4500))
            }

            fn set_window(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Window,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().window = value;
                SetResult::Set
            }

            fn get_window(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Window, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().window)
            }

            fn set_voice(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Voice,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().voice = value;
                SetResult::Set
            }

            fn get_voice(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Voice, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().voice)
            }

            fn set_luma(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Luma,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().luma = value;
                SetResult::Set
            }

            fn get_luma(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Luma, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().luma)
            }

            fn set_sense(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Sense,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().sense = value;
                SetResult::Set
            }

            fn get_sense(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Sense, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().sense)
            }

            fn set_raw_sense(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: RawSense,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().raw_sense = value;
                SetResult::Set
            }

            fn get_raw_sense(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<RawSense, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().raw_sense)
            }

            fn sizes(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Series<'_, Timed<Size>>> {
                Ready(Series::new(&self.sizes))
            }

            fn ticks(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Series<'_, Timed<Micros<u32>>>> {
                Ready(Series::new(&self.ticks))
            }
        }

        /// CLT-54: values the clients convert into and out of their scale and storage.
        impl Server {
            fn set_uptime(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Uptime,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().uptime = value;
                SetResult::Set
            }

            fn get_uptime(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Uptime, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().uptime)
            }

            fn set_buffer(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Buffer,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().buffer = value;
                SetResult::Set
            }

            fn get_buffer(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Buffer, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().buffer)
            }

            fn wait(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                delay: Delay,
            ) -> RpcResult<Waited> {
                self.values.lock().unwrap().delay = Some(delay);
                Ready(Waited::new(delay.get() / 1000))
            }

            fn samples(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
                Ready(())
            }

            fn close_samples(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}

            fn sideband_samples(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: ww_client_server::StreamSideband,
            ) -> Option<ww_client_server::StreamSideband> {
                Some(sideband)
            }

            fn set_input(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Input,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().input = value;
                SetResult::Set
            }

            fn get_input(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Input, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().input)
            }

            fn set_sample(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Index<Sample, u32>,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().sample = value;
                SetResult::Set
            }

            fn get_sample(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Index<Sample, u32>, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().sample)
            }

            fn set_frame(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Seq<Frame, u16>,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().frame = value;
                SetResult::Set
            }

            fn get_frame(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Seq<Frame, u16>, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().frame)
            }

            fn set_widgets(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Index<Widget, u16>,
            ) -> SetResult<CommonError<'_>> {
                self.values.lock().unwrap().widgets = value;
                SetResult::Set
            }

            fn get_widgets(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Index<Widget, u16>, CommonError<'_>> {
                GetResult::Value(self.values.lock().unwrap().widgets)
            }

            fn get_power(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Power, CommonError<'_>> {
                // 3.3 V at 152 mA
                GetResult::Value(Power::new(501_600))
            }

            fn get_transimpedance(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Transimpedance, CommonError<'_>> {
                GetResult::Value(Transimpedance::new(47))
            }

            fn get_height(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Height, CommonError<'_>> {
                GetResult::Value(Height::new(1750))
            }

            fn get_width(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Width, CommonError<'_>> {
                GetResult::Value(Width::new(600))
            }

            fn get_shunt(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Shunt, CommonError<'_>> {
                GetResult::Value(Shunt::new(100))
            }

            fn get_phase(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<NcoPhase, CommonError<'_>> {
                GetResult::Value(NcoPhase::new(9000))
            }

            fn get_field(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Field, CommonError<'_>> {
                // the Earth's field, about 0.5 G
                GetResult::Value(Field::new(500))
            }

            fn get_survey(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Survey, CommonError<'_>> {
                GetResult::Value(Survey::new(50_000))
            }

            fn get_time_base(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<ww_si::RunScale, CommonError<'_>> {
                GetResult::Value(time_base())
            }

            fn get_pts(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<ww_si::Ticks<u64>, CommonError<'_>> {
                GetResult::Value(ww_si::Ticks::new(154_112, time_base()))
            }

            fn get_step(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<ww_si::Scaled<units::Volt, u16>, CommonError<'_>> {
                // 3 · 2⁻¹² V a step: a 12-bit converter on a 3 V reference
                GetResult::Value(ww_si::Scaled::new(
                    1,
                    ww_si::RunScale::new(3, 1, -12).unwrap(),
                ))
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                quantities_api :: Quantities for super::Server,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
            );
        }

        impl TestProcessEvents for Server {
            type Medium = ();

            fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl BlockingEventOut,
                medium: (),
            ) -> Result<&'a [u8], ShrinkWrapError> {
                self.process_request_from(origin, bytes, scratch, out, medium)
            }
        }
    }

    fn start(path: &str) -> (TestDevice, Arc<Mutex<Values>>) {
        let _ = tracing_subscriber::fmt::try_init();
        let values = Arc::new(Mutex::new(values()));
        let server = server::Server {
            values: values.clone(),
            history: history(),
            sizes: sizes(),
            ticks: ticks(),
            sensor: vec![],
        };
        let device = tests_common::start_device(
            path,
            server,
            quantities_api::QUANTITIES_FULL_GID,
            quantities_api::QUANTITIES_WIRE_VERSION,
            tests_common::api!(server::api_impl),
        );
        (device, values)
    }

    async fn connect(device: &TestDevice) -> (DynClient, DynResource) {
        let client = DynClient::from_config(
            ClientConfig::new()
                .in_process_path(device.path())
                .resolver(tests_common::resolver()),
        )
        .connect()
        .await
        .expect("connect");
        let bundle = client.device_introspect().unwrap().api_bundle.clone();
        (client, DynResource::root(bundle))
    }

    /// Reads property `name` and its type.
    async fn read(client: &DynClient, root: &DynResource, name: &str) -> (ValueOwned, TypeOwned) {
        let property = root.child(name).unwrap();
        let value = property.read(client.cmd()).await.unwrap();
        let ApiItemKindOwned::Property { ty, .. } = &property.item().unwrap().kind else {
            panic!("property");
        };
        (value, ty.clone())
    }

    async fn read_quantity(client: &DynClient, root: &DynResource, name: &str) -> DynQuantity {
        let (value, ty) = read(client, root, name).await;
        DynQuantity::from_value(&value, &ty, root.bundle()).expect("a quantity")
    }

    /// The tree `ww introspect -d` prints for this device, kept to the properties the units pages talk about.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn book_output_introspect() {
        console::set_colors_enabled(false);
        let (device, _values) = start("quantities/book_introspect");
        let (client, _root) = connect(&device).await;
        let view = IntrospectView {
            skip_docs: true,
            ..IntrospectView::default()
        };
        let tree = render(&client, view).await.expect("renders");
        let shown = [
            "timeout",
            "window",
            "uptime",
            "buffer",
            "voltage",
            "damping",
            "board_temp",
        ];
        let lines: Vec<&str> = tree
            .lines()
            .filter(|line| {
                shown
                    .iter()
                    .any(|name| line.contains(&format!(" {name}: ")))
            })
            .collect();
        book_outputs::check(
            "quantities/introspect.txt",
            &format!(
                "$ ww introspect -d | rg '{}'\n{}\n",
                shown.join("|"),
                lines.join("\n")
            ),
        );
    }

    /// A value read through the dynamic client, and a point shown in its own origin, as the book's pages on units in
    /// tools show them (`docs/generated/quantities/`).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn book_output_dynamic() {
        let (device, _values) = start("quantities/book_dynamic");
        let (client, root) = connect(&device).await;
        let mut out = String::new();
        macro_rules! println {
            ($($t:tt)*) => { writeln!(out, $($t)*).unwrap() };
        }
        // --8<-- [start:dyn_read]
        let (value, ty) = read(&client, &root, "uptime").await;
        let uptime = DynQuantity::from_value(&value, &ty, root.bundle()).unwrap();
        println!("{uptime}");
        println!("unit: {}", uptime.symbol());
        println!("in s: {}", uptime.to_si_f64().unwrap());
        // --8<-- [end:dyn_read]
        book_outputs::check("quantities/dyn_read.txt", &out);
        out.clear();
        // --8<-- [start:dyn_point]
        let board = read_quantity(&client, &root, "board_temp").await;
        println!("{board}");
        println!("origin: {}", board.origin_name().unwrap());
        println!("symbol: {}", board.symbol());
        println!("stored: {:?}", board.value);
        println!("in K:   {}", board.to_si_f64().unwrap());
        // --8<-- [end:dyn_point]
        book_outputs::check("quantities/dyn_point.txt", &out);
    }

    /// The writes a client refuses before it sends anything, with the text of each refusal.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn book_output_refused() {
        use wire_weaver_client::expr::parse_value;
        let (device, _values) = start("quantities/book_refused");
        let (client, root) = connect(&device).await;
        let mut out = String::new();
        for (name, text) in [
            ("uptime", "q!(1.5 ns)"),
            ("timeout", "q!(70 s)"),
            ("window", "q!(6 s)"),
            ("sense", "f32::NAN"),
            ("buffer", "q!(1000 B)"),
        ] {
            let (_, ty) = read(&client, &root, name).await;
            let refusal = match parse_value(text, &ty, root.bundle()) {
                Ok(value) => panic!("{name} took {text}: {value:?}"),
                Err(error) => error.to_string(),
            };
            writeln!(out, "{name} = {text}\n  {refusal}").unwrap();
        }
        // a code of a non-linear codec: a value between two codes, the sample 31 of the voice property, is refused
        let (value, ty) = read(&client, &root, "voice").await;
        let voice = DynQuantity::from_value(&value, &ty, root.bundle()).unwrap();
        let between = DynQuantity {
            value: NumericValue::I16(31),
            ..voice
        };
        let refusal = between.to_value(&ty, root.bundle()).unwrap_err();
        writeln!(out, "voice = 31·2⁻¹³\n  {refusal}").unwrap();
        book_outputs::check("quantities/refused.txt", &out);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn named_unit_property() {
        let (device, _values) = start("quantities/volt");
        let (client, root) = connect(&device).await;
        let v = read_quantity(&client, &root, "voltage").await;
        assert_eq!(v.unit, DynUnit::Known(units::Volt::EXPR));
        assert_eq!(
            (v.prefix.clone(), v.value),
            (Prefix::Milli.into(), NumericValue::U16(3300))
        );
        assert_eq!(v.to_string(), "3300 mV");
        assert_eq!(format!("{v:#}"), "3.3 V");
        assert_eq!(v.to_string(), values().voltage.to_string());
        assert_eq!(format!("{v:#}"), format!("{:#}", values().voltage));
        assert_eq!(v.to_si_f64(), Some(3.3));
        assert_eq!(v.unit.dim().unwrap().to_string(), "kg·m²·s⁻³·A⁻¹");
        assert_eq!(v.unit.name(), "Volt");
    }

    /// An `Exact` prefix (STD-59) comes through the dynamic client with its scale, shown as the typed quantity shows it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exact_prefix_property() {
        let (device, _values) = start("quantities/exact");
        let (client, root) = connect(&device).await;
        let d = read_quantity(&client, &root, "duty").await;
        assert_eq!(d.unit, DynUnit::Known(units::Ratio::EXPR));
        assert_eq!(
            (d.prefix.clone(), d.value),
            (values().duty.prefix.into(), NumericValue::U16(32768))
        );
        assert_eq!(d.to_string(), values().duty.to_string());
        assert_eq!(d.to_string(), "32768·1/65535");
        assert_eq!(d.to_f64(), 32768.0 / 65535.0);
    }

    /// A scale from a newer device version (DER-25) comes through as `Unknown(tag)`: shown with its tag, not converted.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unknown_prefix_property() {
        let (device, values) = start("quantities/unknown");
        values.lock().unwrap().duty = Quantity::new(Prefix::Unknown(1000), 5u16);
        let (client, root) = connect(&device).await;
        let d = read_quantity(&client, &root, "duty").await;
        assert_eq!(
            (d.prefix.clone(), d.value),
            (Prefix::Unknown(1000).into(), NumericValue::U16(5))
        );
        assert_eq!(d.to_string(), "5·<scale 1000>");
        assert!(d.to_f64().is_nan());
        assert_eq!(d.to_si_f64(), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn compound_unit_property() {
        let (device, _values) = start("quantities/per");
        let (client, root) = connect(&device).await;
        let b = read_quantity(&client, &root, "damping").await;
        assert_eq!(
            b.unit,
            DynUnit::Per(
                Box::new(DynUnit::Known(Torque::EXPR)),
                Box::new(DynUnit::Known(AngularVelocity::EXPR))
            )
        );
        assert_eq!(b.unit.symbol(), "N·m/(rad/s)");
        assert_eq!(b.unit.name(), "Per<Torque, AngularVelocity>");
        assert_eq!(b.to_string(), values().damping.to_string());
        assert_eq!(b.to_string(), "0.00012 N·m/(rad/s)");
        assert_eq!(b.unit.dim().unwrap().to_string(), "kg·m²·s⁻¹·rad⁻²");
        assert_eq!(b.to_si_f64(), Some(values().damping.to_si_f64()));
    }

    /// A unit of the API's own crate, declared with `unit!`: the bundle carries its definition (INT-13), so the client
    /// shows and converts it as the typed quantity does, without a table of its own.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn own_unit_from_its_definition() {
        let (device, values) = start("quantities/rpm");
        let (client, root) = connect(&device).await;
        let speed = read_quantity(&client, &root, "speed").await;
        let typed = values.lock().unwrap().speed;
        assert_eq!(speed.unit, DynUnit::Named(unit_def::<Rpm>()));
        assert_eq!(speed.to_string(), "1500 rpm");
        assert_eq!(speed.to_string(), typed.to_string());
        assert_eq!(speed.unit.dim().unwrap().to_string(), "s⁻¹·rad");
        assert_eq!(speed.to_si_f64(), Some(typed.to_si_f64()));
        assert!((speed.to_si_f64().unwrap() - 50.0 * std::f64::consts::PI).abs() < 1e-9);
    }

    /// Units resolved through the bundle's definitions to a canonical expression: the same named units to the same
    /// powers are the same unit however they are written, units of one dimension convert by an exact factor.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn canonical_units_of_the_model() {
        let (device, _values) = start("quantities/canonical");
        let (client, root) = connect(&device).await;
        let bundle = root.bundle();
        let unit = |ty: &TypeOwned| {
            let Ok(TypeOwned::Struct(q)) = ty.get_in_line(bundle) else {
                panic!("Quantity<U, B>");
            };
            let [GenericArgOwned::Type(u), _] = q.instance_of.as_ref().unwrap().args.as_slice()
            else {
                panic!("Quantity<U, B>");
            };
            ww_self::units::unit_of(u, bundle).unwrap()
        };
        let (_, speed) = read(&client, &root, "speed").await;
        let (_, damping) = read(&client, &root, "damping").await;
        let (_, voltage) = read(&client, &root, "voltage").await;
        let (rpm, damping, volt) = (unit(&speed), unit(&damping), unit(&voltage));
        assert_eq!(rpm.to_string(), "rpm");
        assert_eq!(
            rpm.powers[0].marker,
            ww_self::units::MarkerName {
                crate_id: "quantities_api".into(),
                name: "Rpm".into()
            }
        );
        assert_eq!(rpm.magnitude, Magnitude::new(1, 30, 0, 0, 1));
        // N·m / (rad/s), two named units: sorted by marker name, a compound symbol to a power in parentheses
        assert_eq!(damping.to_string(), "(rad/s)⁻¹·N·m");
        assert!(
            damping
                .dim
                .as_dim()
                .same(Per::<Torque, AngularVelocity>::DIM)
        );
        assert_eq!(volt.to_string(), "V");
        // a different unit of another dimension: no factor between them
        assert_ne!(rpm, volt);
        assert_eq!(rpm.factor_to(&volt, &**bundle), None);
        assert_eq!(rpm.factor_to(&rpm, &**bundle), Some(Magnitude::ONE));
        // scales: a prefix, a full-scale step, a scale marker of the API's crate
        let mut scales = Vec::new();
        for name in ["timeout", "adc", "gyro", "power", "transimpedance"] {
            let (_, ty) = read(&client, &root, name).await;
            let Ok(TypeOwned::Struct(f)) = ty.get_in_line(bundle) else {
                panic!("Fixed");
            };
            let [GenericArgOwned::Type(u), GenericArgOwned::Type(s), ..] =
                f.instance_of.as_ref().unwrap().args.as_slice()
            else {
                panic!("Fixed<U, S, ..>");
            };
            scales.push((
                ww_self::units::unit_of(u, bundle).unwrap(),
                ww_self::units::scale_of(s, bundle).unwrap(),
            ));
        }
        let [
            (_, timeout),
            (_, adc),
            (gyro_unit, gyro_scale),
            (power_unit, power),
            (transimpedance_unit, transimpedance),
        ]: [_; 5] = scales.try_into().unwrap();
        // the scales of a product and a quotient of two Fixed values (STD-83), worked out from the model as rustc
        // works them out from the types
        assert_eq!(power, <Product<Milli, Milli> as FixedScale>::SCALE);
        assert_eq!(power, Magnitude::pow10(-6));
        assert_eq!(power_unit.to_string(), "W");
        assert_eq!(
            transimpedance,
            <Quotient<Milli, Micro> as FixedScale>::SCALE
        );
        assert_eq!(transimpedance, Magnitude::pow10(3));
        assert_eq!(transimpedance_unit.to_string(), "A⁻¹·V");
        assert_eq!(timeout, Magnitude::pow10(-3));
        assert_eq!(adc, <FullScale<Rational<33, 10>, 12> as FixedScale>::SCALE);
        assert_eq!(adc, Magnitude::ratio(33, 40960));
        assert_eq!(gyro_scale, Magnitude::ratio(7, 100));
        assert_eq!(gyro_scale, <Mdps70 as FixedScale>::SCALE);
        assert_eq!(gyro_unit.to_string(), "°·s⁻¹");
        assert_eq!(gyro_unit.magnitude, Magnitude::new(1, 180, 0, 0, 1));
        let one = ww_self::units::CanonicalUnit::one();
        assert_eq!(one.to_string(), "1");
        // a dimensionless ratio converts into rpm by nothing: the dimensions differ
        assert_eq!(one.factor_to(&rpm, &**bundle), None);
        // Ratio is no named unit of the product: (1/s)·m is m·s⁻¹
        let (_, belt) = read(&client, &root, "belt").await;
        let Ok(TypeOwned::Struct(f)) = belt.get_in_line(bundle) else {
            panic!("Fixed");
        };
        let Some(GenericArgOwned::Type(u)) = f.instance_of.as_ref().unwrap().args.first() else {
            panic!("Fixed<U, ..>");
        };
        let belt = ww_self::units::unit_of(u, bundle).unwrap();
        assert_eq!(belt.to_string(), "m·s⁻¹");
        let names: Vec<_> = belt.powers.iter().map(|p| p.marker.name.as_str()).collect();
        assert_eq!(names, ["units::Meter", "units::Second"]);
    }

    /// UNIT-8: a unit that measures a quantity of ISO 80000's tree carries it in the model, by the quantity
    /// marker's id, and the bundle lists every quantity it names with its parents; `Of<Q, U>` is `U` measuring `Q`.
    /// A height converts to nothing but a height (a width is another quantity of one dimension), `Ohm` is a resistance
    /// that `Per<Volt, Ampere>` is not, `Phase<Degree>` a phase angle.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quantities_of_the_model() {
        use ww_self::units::QuantityExprOwned;
        let (device, _values) = start("quantities/quantity_specs");
        let (client, root) = connect(&device).await;
        let bundle = root.bundle();
        let mut units = Vec::new();
        for name in ["height", "width", "shunt", "phase", "transimpedance"] {
            let (_, ty) = read(&client, &root, name).await;
            let Ok(TypeOwned::Struct(f)) = ty.get_in_line(bundle) else {
                panic!("Fixed");
            };
            let Some(GenericArgOwned::Type(u)) = f.instance_of.as_ref().unwrap().args.first()
            else {
                panic!("Fixed<U, ..>");
            };
            units.push(ww_self::units::unit_of(u, bundle).unwrap());
        }
        let [height, width, shunt, phase, transimpedance]: [_; 5] = units.try_into().unwrap();
        let spec = |name: &str| {
            QuantityExprOwned::Spec(ww_si::MarkerIdOwned {
                crate_name: "exact_units".into(),
                name: name.into(),
            })
        };
        assert_eq!(height.quantity, spec("Height"));
        assert_eq!(width.quantity, spec("Width"));
        assert_eq!(shunt.quantity, spec("Resistance"));
        assert_eq!(phase.quantity, spec("PhaseAngle"));
        assert!(transimpedance.quantity.is_derived());
        // the same metre, two quantities: printed alike, not the same unit, no factor either way
        assert_eq!(height.to_string(), width.to_string());
        assert_ne!(height, width);
        assert_eq!(height.factor_to(&width, &**bundle), None);
        assert_eq!(height.factor_to(&height, &**bundle), Some(Magnitude::ONE));
        assert_eq!(shunt.factor_to(&transimpedance, &**bundle), None);
        // the bundle lists Height's parent, so a walk up the tree needs no table of the client's own
        let length = ww_si::MarkerId {
            crate_name: "exact_units",
            name: "Length",
        };
        let length = ww_si::UnitTable::quantity(&**bundle, length).expect("Length in the bundle");
        assert!(length.is_open_root());
        // a height is a length: up the tree converts, to the dimension's open root and so to a plain metre
        assert_eq!(
            height
                .quantity
                .as_expr()
                .converts(ww_si::QuantityExpr::Derived(length.dim), &**bundle),
            Some(true)
        );
        assert_eq!(
            width
                .quantity
                .as_expr()
                .converts(height.quantity.as_expr(), &**bundle),
            Some(false)
        );
    }

    /// exact_units UNIT-9: a unit of Gaussian, exact_units' and a crate's own, comes with its dimension in Gaussian
    /// and the bundle lists Gaussian's definition, so a client tells mG from mT and converts the gamma to the gauss
    /// without a table of its own.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn systems_of_the_model() {
        let (device, _values) = start("quantities/systems");
        let (client, root) = connect(&device).await;
        let bundle = root.bundle();
        let mut units = Vec::new();
        for name in ["field", "survey"] {
            let (_, ty) = read(&client, &root, name).await;
            let Ok(TypeOwned::Struct(f)) = ty.get_in_line(bundle) else {
                panic!("Fixed");
            };
            let Some(GenericArgOwned::Type(u)) = f.instance_of.as_ref().unwrap().args.first()
            else {
                panic!("Fixed<U, ..>");
            };
            units.push(ww_self::units::unit_of(u, bundle).unwrap());
        }
        let [gauss, gamma]: [_; 2] = units.try_into().unwrap();
        let gaussian = ww_si::MarkerIdOwned {
            crate_name: "exact_units".into(),
            name: "Gaussian".into(),
        };
        assert_eq!(gauss.dim.system(), &gaussian);
        assert_eq!(gamma.dim.system(), &gaussian);
        assert_eq!(gauss.dim.as_dim().to_string(), "g¹ᐟ²·cm⁻¹ᐟ²·s⁻¹");
        // the bundle lists the system the units count in, its definition whole
        let listed = bundle.types.iter().find_map(|t| match t {
            ww_self::TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(s),
                ..
            } => s.marker()?.system_def(),
            _ => None,
        });
        let compiled =
            ww_si::SystemDefOwned::try_from(*<ww_si::systems::Gaussian as ww_si::System>::DEF)
                .unwrap();
        assert_eq!(listed, Some(&compiled));
        // within Gaussian by scale: 1 γ is 10⁻⁵ G
        assert_eq!(
            gamma.factor_to(&gauss, &**bundle),
            Some(Magnitude::new(1, 1, -5, 0, 0))
        );
        // a tesla is SI's: B's dimension in another system, not the same, so no factor between them
        assert!(!gauss.dim.as_dim().same(<units::Tesla as Unit>::DIM));
    }

    /// exact_units NUM-42: a run-time scale and a value at one come through the model as the derived structs, the
    /// unit of a `Scaled` its first argument, and read back as the device wrote them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_time_scales() {
        let (device, _values) = start("quantities/scaled");
        let (client, root) = connect(&device).await;
        let bundle = root.bundle();
        let scale = |num: u32, den: u32, pow2: i8| ValueOwned::Struct {
            fields: FieldsValueOwned::Named(vec![
                ("num".into(), ValueOwned::Numeric(NumericValue::U32(num))),
                ("den".into(), ValueOwned::Numeric(NumericValue::U32(den))),
                ("pow2".into(), ValueOwned::Numeric(NumericValue::I8(pow2))),
            ]),
        };
        let (read_base, _) = read(&client, &root, "time_base").await;
        assert_eq!(read_base, scale(1, 15, -10));
        assert_eq!(time_base().parts(), (1, 15, -10));
        for (name, value, unit, step) in [
            (
                "pts",
                ValueOwned::Numeric(NumericValue::U64(154_112)),
                units::Second::EXPR,
                scale(1, 15, -10),
            ),
            (
                "step",
                ValueOwned::Numeric(NumericValue::U16(1)),
                units::Volt::EXPR,
                scale(3, 1, -12),
            ),
        ] {
            let (read_value, ty) = read(&client, &root, name).await;
            let ValueOwned::Struct {
                fields: FieldsValueOwned::Named(fields),
            } = &read_value
            else {
                panic!("{name}: Scaled is a struct, {read_value:?}");
            };
            assert_eq!(
                fields.as_slice(),
                [("value".into(), value), ("scale".into(), step)],
                "{name}"
            );
            let Ok(TypeOwned::Struct(s)) = ty.get_in_line(bundle) else {
                panic!("{name}: Scaled");
            };
            let Some(GenericArgOwned::Type(u)) = s.instance_of.as_ref().unwrap().args.first()
            else {
                panic!("{name}: Scaled<U, T>");
            };
            let walked = ww_self::units::unit_of(u, bundle).unwrap();
            assert_eq!(
                walked.named(),
                Some(&(*unit.def().unwrap()).into()),
                "{name}"
            );
        }
    }

    /// INT-13: the origins of points come with their definitions, an origin of the API's crate declared above °C
    /// written out whole, and an angle with its turn in its unit.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn origins_of_the_model() {
        let (device, _values) = start("quantities/origins");
        let (client, root) = connect(&device).await;
        let bundle = root.bundle();
        let mut origins = Vec::new();
        for name in ["board_temp", "heading", "shaft"] {
            let (_, ty) = read(&client, &root, name).await;
            let Ok(TypeOwned::Struct(p)) = ty.get_in_line(bundle) else {
                panic!("Point");
            };
            let [GenericArgOwned::Type(o), ..] = p.instance_of.as_ref().unwrap().args.as_slice()
            else {
                panic!("Point<O, F>");
            };
            origins.push(ww_self::units::origin_of(o, bundle).unwrap());
        }
        let [board, heading, shaft]: [_; 3] = origins.try_into().unwrap();
        let compiled = <BoardTemp as ww_si::Origin>::DEF;
        assert_eq!(board.symbol, "°C");
        assert_eq!(board.id.as_id(), compiled.id);
        assert_eq!(board.unit, unit_def::<units::Kelvin>());
        assert_eq!(board.offset, compiled.offset);
        assert_eq!(board.offset, ww_si::Offset::decimal(29815, -2));
        // shown in °C, from 273.15 K
        assert_eq!(board.shown, ww_si::Offset::decimal(27315, -2));
        assert_eq!(board.modulus, None);
        assert_eq!(
            board.reference,
            ww_self::ReferenceDefOwned::from(&compiled.reference)
        );
        let compiled = <Angle<Degree> as ww_si::Origin>::DEF;
        assert_eq!(heading.modulus, compiled.modulus);
        assert_eq!(heading.modulus, Some(Magnitude::ratio(360, 1)));
        assert_eq!(
            (heading.symbol.as_str(), heading.unit.names.symbol.as_str()),
            ("°", "°")
        );
        assert_eq!(heading.unit.scale, Magnitude::new(1, 180, 0, 0, 1));
        assert_eq!(heading.id.as_id(), compiled.id);
        // STD-108: a reference of the API's crate, known only at run time, comes whole with the origin
        let compiled = <Shaft as ww_si::Origin>::DEF;
        assert_eq!(
            shaft.reference,
            ww_self::ReferenceDefOwned::from(&compiled.reference)
        );
        assert_eq!(shaft.reference.name, "index pulse");
        assert_eq!(shaft.reference.how, ww_self::ReferenceHow::RunTime);
        let why =
            ww_self::units::reference_conversion(&shaft.reference, &heading.reference).unwrap_err();
        assert!(
            why.contains("index pulse") && why.contains("run time"),
            "{why}"
        );
    }

    /// LVL-6: a G.711 μ-law byte through the dynamic client, decoded and encoded by the codec's definition in the
    /// model (`CodecDef::decode` / `encode`), without the `Codec` trait or a generated type.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn coded_property() {
        let (device, values) = start("quantities/coded");
        let (client, root) = connect(&device).await;
        let bundle = root.bundle();
        let (value, ty) = read(&client, &root, "voice").await;
        let coded = ww_quantity::coded_of(&ty, bundle).expect("a Coded");
        assert_eq!(coded.codec.id.name, "MuLaw");
        let v = DynQuantity::from_value(&value, &ty, bundle).expect("a quantity");
        assert_eq!(v.value, NumericValue::I16(8031));
        assert_eq!(
            v.value,
            NumericValue::I16(Voice::from_raw(0x80).get().get())
        );
        // a value a code means is written as that code: -8031 is 0x00
        let voice = root.child("voice").unwrap();
        let loudest_negative = DynQuantity {
            value: NumericValue::I16(-8031),
            ..v.clone()
        };
        voice
            .write(
                client.cmd(),
                &loudest_negative.to_value(&ty, bundle).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(values.lock().unwrap().voice.raw(), 0x00);
        // a value between two codes is refused, naming the nearest: 31 lies in the gap after 30
        let between = DynQuantity {
            value: NumericValue::I16(31),
            ..v.clone()
        };
        let err = between.to_value(&ty, bundle).unwrap_err();
        assert_eq!(
            err,
            "31·2⁻¹³ is no code of exact_units::MuLaw: the nearest is 30·2⁻¹³ (code 240)"
        );
    }

    /// STD-112: a `Coded<Transfer<Narrow10, Pq>, ..>` is read as `Narrow10`'s signal, its codec put together from
    /// the instance's two markers with PQ as its curve, and the light a code means is PQ's: exact at black and
    /// white, the float edge between them as the typed code computes it. A signal is written as its exact code.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transfer_curve_property() {
        let (device, values) = start("quantities/transfer");
        let (client, root) = connect(&device).await;
        let bundle = root.bundle();
        let (value, ty) = read(&client, &root, "luma").await;
        let coded = ww_quantity::coded_of(&ty, bundle).expect("a Coded");
        assert_eq!(coded.codec.id.name, "Narrow10");
        let curve = coded.codec.curve.as_ref().expect("a curve");
        assert_eq!(curve.id.name, "Pq");
        assert_eq!(curve.unit.name, "Nit");
        // the signal: code 940 is E′ = 876/876
        let v = DynQuantity::from_value(&value, &ty, bundle).expect("a quantity");
        assert_eq!(v.value, NumericValue::I16(876));
        let white = coded.light(940).expect("a light");
        assert_eq!(white.exact, Some(ww_si::exact_units::Fraction::int(10_000)));
        assert_eq!(white.approx, 10_000.0);
        let black = coded.light(64).expect("a light");
        assert_eq!(black.exact, Some(ww_si::exact_units::Fraction::ZERO));
        // between them the light is irrational: the float edge alone, the typed code's own
        for raw in [65, 512, 939] {
            let light = coded.light(raw).expect("a light");
            assert_eq!(light.exact, None, "{raw}");
            let typed = Luma::try_from_raw(raw as u16).unwrap().light_f64().unwrap();
            assert_eq!(light.approx, typed.get(), "{raw}");
        }
        // footroom below black is outside PQ's domain, a spare code no value at all
        assert_eq!(coded.light(63), None);
        assert_eq!(coded.light(0), None);
        // a signal is written as its exact code: E′ = 448/876 is code 512
        let luma = root.child("luma").unwrap();
        let mid = DynQuantity {
            value: NumericValue::I16(448),
            ..v.clone()
        };
        luma.write(client.cmd(), &mid.to_value(&ty, bundle).unwrap())
            .await
            .unwrap();
        assert_eq!(values.lock().unwrap().luma.raw(), 512);
    }

    /// CLT-65: a `Point` is read as a `DynQuantity` shown in its own origin, not its `Fixed`'s raw unit.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn points_shown_as_typed() {
        let (device, _values) = start("quantities/points");
        let (client, root) = connect(&device).await;
        let (board_value, board_ty) = read(&client, &root, "board_temp").await;
        assert!(is_quantity(&board_ty, root.bundle()));

        let board = read_quantity(&client, &root, "board_temp").await;
        assert_eq!(
            board.to_string(),
            BoardTemperature::from_raw(128).to_string()
        );
        assert_eq!(board.origin_name(), Some("BoardTemp"));
        assert_eq!(board.symbol(), "°C");
        assert_eq!(board.to_f64(), 25.5);
        assert!((board.to_si_f64().unwrap() - 298.65).abs() < 1e-9);
        // the inner `Fixed`'s own reading is still there, unshifted
        assert_eq!(board.value, NumericValue::I16(128));
        assert_eq!(
            board.unit,
            DynUnit::from_expr(<units::Kelvin as Unit>::EXPR)
        );

        let (heading_value, heading_ty) = read(&client, &root, "heading").await;
        let heading = read_quantity(&client, &root, "heading").await;
        assert_eq!(heading.to_string(), Heading::from_raw(9000).to_string());
        assert_eq!(heading.origin_name(), Some("Angle"));
        assert_eq!(heading.symbol(), "°");
        assert_eq!(heading.to_f64(), 90.0);
        assert!((heading.to_si_f64().unwrap() - std::f64::consts::FRAC_PI_2).abs() < 1e-9);

        // to_value (CLT-65 review): the same origin round-trips exactly, as a script's `dev.p.write(dev.p.read())`
        // needs, no affine conversion required (the offset cancels)
        assert_eq!(
            board.to_value(&board_ty, root.bundle()).unwrap(),
            board_value
        );
        assert_eq!(
            heading.to_value(&heading_ty, root.bundle()).unwrap(),
            heading_value
        );
        // a point of the wrong origin is refused, not silently written through the wrong offset
        let err = board.to_value(&heading_ty, root.bundle()).unwrap_err();
        assert!(err.contains("BoardTemp") && err.contains("Angle"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn timed_series_items() {
        let (device, _values) = start("quantities/series");
        let (client, root) = connect(&device).await;
        let method = root.child("history").unwrap();
        let ApiItemKindOwned::Method {
            return_ty: Some(TypeOwned::Series(item_ty)),
            ..
        } = &method.item().unwrap().kind
        else {
            panic!("a method returning a Series");
        };
        let bundle = root.bundle();
        let Ok(TypeOwned::Struct(timed)) = item_ty.get_in_line(bundle) else {
            panic!("Timed<Ampere>");
        };
        assert!(
            unit_of(item_ty, bundle).is_none(),
            "Timed is not a quantity"
        );
        let wire_weaver_client::ww_self::FieldsOwned::Named(timed_fields) = &timed.fields else {
            panic!("named fields");
        };
        let field_ty = |name: &str| {
            timed_fields
                .iter()
                .find(|f| f.ident.as_deref() == Some(name))
                .unwrap()
                .ty
                .clone()
        };
        let Some(ValueOwned::Vec(items)) = method.call(client.cmd(), &[]).await.unwrap() else {
            panic!("items");
        };
        assert_eq!(items.len(), history().len());
        for (item, expected) in items.iter().zip(history()) {
            let ValueOwned::Struct {
                fields: wire_weaver_client::ww_self::FieldsValueOwned::Named(fields),
            } = item
            else {
                panic!("Timed");
            };
            let t = DynQuantity::from_value(&fields[0].1, &field_ty("t"), bundle).unwrap();
            let i = DynQuantity::from_value(&fields[1].1, &field_ty("value"), bundle).unwrap();
            assert_eq!(t.to_string(), expected.t.to_string());
            assert_eq!(i.to_string(), expected.value.to_string());
            assert_eq!(i.unit, DynUnit::Known(units::Ampere::EXPR));
        }
        let ValueOwned::Struct {
            fields: wire_weaver_client::ww_self::FieldsValueOwned::Named(first),
        } = &items[0]
        else {
            unreachable!()
        };
        let i = DynQuantity::from_value(&first[1].1, &field_ty("value"), bundle).unwrap();
        assert_eq!(i.to_string(), "152 mA");
        assert_eq!(format!("{i:#}"), "0.152 A");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quantities_written_back() {
        let (device, values) = start("quantities/write");
        let (client, root) = connect(&device).await;
        let mut v = read_quantity(&client, &root, "voltage").await;
        v.prefix = Prefix::Micro.into();
        v.value = NumericValue::I32(-1500);
        let voltage = root.child("voltage").unwrap();
        let (_, ty) = read(&client, &root, "voltage").await;
        let value = v.to_value(&ty, root.bundle()).unwrap();
        voltage.write(client.cmd(), &value).await.unwrap();
        let written = values.lock().unwrap().voltage;
        assert!(written.same_repr(&Volt::micro(-1500i32)));
        assert_eq!(read_quantity(&client, &root, "voltage").await, v);

        // only into a quantity of the same unit
        let (_, damping) = read(&client, &root, "damping").await;
        assert_eq!(
            v.to_value(&damping, root.bundle()).unwrap_err(),
            "a quantity in Volt where one in Per<Torque, AngularVelocity> is expected"
        );
    }

    /// `q!(..)` and plain numbers (TOOL-9), written to the device and read back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quantities_as_rust_expressions() {
        use wire_weaver_client::expr::parse_value;
        let (device, values) = start("quantities/expr");
        let (client, root) = connect(&device).await;
        let write = async |name: &str, text: &str| {
            let (_, ty) = read(&client, &root, name).await;
            let value = parse_value(text, &ty, root.bundle())?;
            root.child(name)
                .unwrap()
                .write(client.cmd(), &value)
                .await
                .unwrap();
            anyhow::Ok(read_quantity(&client, &root, name).await)
        };

        write("voltage", "q!(-1500 uV)").await.unwrap();
        assert!(
            values
                .lock()
                .unwrap()
                .voltage
                .same_repr(&Volt::micro(-1500i16))
        );
        let v = write("voltage", "q!(3.3 kV)").await.unwrap();
        assert_eq!(
            (v.prefix, v.value),
            (Prefix::Kilo.into(), NumericValue::F32(3.3))
        );
        let v = write("voltage", "5").await.unwrap();
        assert_eq!(
            (v.prefix, v.value),
            (Prefix::Unit.into(), NumericValue::U8(5))
        );
        let b = write("damping", "q!(1.2e-4 N*m/(rad/s))").await.unwrap();
        assert_eq!(b.to_string(), "0.00012 N·m/(rad/s)");
        let s = write("sensor", r#"q!("20 mA")"#).await.unwrap();
        assert_eq!(
            (s.prefix, s.unit.symbol().as_str()),
            (Prefix::Milli.into(), "A")
        );

        assert_eq!(
            write("voltage", "q!(3 A)").await.unwrap_err().to_string(),
            "`3 A`: expected a quantity in Volt (V), e.g. `1 V` or with a prefix"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn any_quantity_property() {
        let (device, _values) = start("quantities/any");
        let (client, root) = connect(&device).await;
        let (_, ty) = read(&client, &root, "sensor").await;
        assert!(is_quantity(&ty, root.bundle()));
        assert!(
            unit_of(&ty, root.bundle()).is_none(),
            "the unit is in the value, not the type"
        );
        let p = read_quantity(&client, &root, "sensor").await;
        assert_eq!(p.unit, DynUnit::Named(BAR.into()));
        // the device's own unit, shown and converted as the device's AnyQuantity shows it
        assert_eq!(p.to_string(), "1013 mbar");
        assert_eq!(p.to_string(), sensor().to_string());
        assert_eq!(format!("{p:#}"), format!("{:#}", sensor()));
        assert_eq!(p.to_si_f64(), sensor().to_si_f64(&()));
        assert_eq!(p.unit.dim().unwrap().to_string(), "kg·m⁻¹·s⁻²");
        assert_eq!(p.unit.name(), "Bar");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn any_quantity_like_typed() {
        let (device, values) = start("quantities/any_typed");
        let (client, root) = connect(&device).await;
        let sensor = root.child("sensor").unwrap();
        let (_, sensor_ty) = read(&client, &root, "sensor").await;
        let bundle = root.bundle();

        // a typed quantity read from one property, written into the AnyQuantity: its unit goes along
        for name in ["voltage", "damping"] {
            let typed = read_quantity(&client, &root, name).await;
            let value = typed.to_value(&sensor_ty, bundle).unwrap();
            sensor.write(client.cmd(), &value).await.unwrap();
            let any = read_quantity(&client, &root, "sensor").await;
            // the same DynUnit as the typed property's, so shown the same
            assert_eq!(any, typed);
            assert_eq!(any.to_string(), typed.to_string());
            assert_eq!(format!("{any:#}"), format!("{typed:#}"));
            assert_eq!(any.to_si_f64(), typed.to_si_f64());
        }
        // the device got the unit tree of the typed quantity
        let bytes = values.lock().unwrap().sensor.clone();
        let got = AnyQuantity::from_ww_bytes(&bytes).unwrap();
        assert_eq!(
            got.to_quantity::<Per<Torque, AngularVelocity>>(),
            Some(Damping::from_f32(1.2e-4))
        );
        assert_eq!(got.to_string(), "0.00012 N·m/(rad/s)");

        // the API's own unit goes along with the dimension and factor its definition gives (INT-13)
        let speed = read_quantity(&client, &root, "speed").await;
        sensor
            .write(client.cmd(), &speed.to_value(&sensor_ty, bundle).unwrap())
            .await
            .unwrap();
        let any = read_quantity(&client, &root, "sensor").await;
        assert_eq!(any, speed);
        let bytes = values.lock().unwrap().sensor.clone();
        let got = AnyQuantity::from_ww_bytes(&bytes).unwrap();
        assert_eq!(
            got.to_quantity::<Rpm>(),
            Some(Quantity::<Rpm>::base(1500u16))
        );

        // a marker without a definition has nothing to send
        let unknown = DynQuantity {
            unit: DynUnit::Unknown {
                name: "Furlong".into(),
                docs: vec![],
            },
            ..speed
        };
        assert_eq!(
            unknown.to_value(&sensor_ty, bundle).unwrap_err(),
            "a quantity in Furlong has no dimension and scale to send in an AnyQuantity"
        );
    }

    /// The identity of the named unit `U`, as an `SIExpr` reference carries it.
    fn id_of<U: Unit>() -> ww_si::MarkerId<'static> {
        U::EXPR.def().expect("a named unit").id
    }

    /// An `AnyQuantity` the device sends with its unit by reference, serialized.
    fn by_ref(id: ww_si::MarkerId<'_>, value: u16) -> Vec<u8> {
        AnyQuantity::new(Prefix::Unit, value, SIExpr::Ref(id))
            .to_ww_bytes(&mut [0u8; 64])
            .unwrap()
            .to_vec()
    }

    /// Two API crates with a unit named `Rpm` each (UNIT-7): the same symbol, dimension and scale, two units by their
    /// identity. The model lists both, so a value that names either by reference resolves through the bundle alone,
    /// and a value the client writes goes out by reference too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_crates_rpm_by_reference() {
        use ww_si::UnitTable;
        let (device, values) = start("quantities/two_rpm");
        let (client, root) = connect(&device).await;
        let bundle = root.bundle();
        let (own, fan) = (id_of::<Rpm>(), id_of::<fan_api::Rpm>());
        assert_eq!((own.crate_name, own.name), ("quantities_api", "Rpm"));
        assert_eq!((fan.crate_name, fan.name), ("fan_api", "Rpm"));
        // the model lists both, each with the definition its crate compiled
        assert_eq!(bundle.unit(own).as_ref(), Rpm::EXPR.def());
        assert_eq!(bundle.unit(fan).as_ref(), fan_api::Rpm::EXPR.def());

        let speed = read_quantity(&client, &root, "speed").await;
        let fan_speed = read_quantity(&client, &root, "fan").await;
        assert_eq!(fan_speed.unit, DynUnit::Named(unit_def::<fan_api::Rpm>()));
        assert_ne!(fan_speed.unit, speed.unit);
        assert_eq!(fan_speed.to_string(), "900 rpm");

        // a reference to each, resolved through the bundle
        let sensor = |bytes: Vec<u8>| values.lock().unwrap().sensor = bytes;
        sensor(by_ref(own, 1500));
        let any = read_quantity(&client, &root, "sensor").await;
        assert_eq!(any.unit, speed.unit);
        assert_eq!(any, speed);
        sensor(by_ref(fan, 900));
        let any = read_quantity(&client, &root, "sensor").await;
        assert_eq!(any.unit, fan_speed.unit);
        assert_eq!(any.to_string(), "900 rpm");
        assert!((any.to_si_f64().unwrap() - 30.0 * std::f64::consts::PI).abs() < 1e-9);

        // a reference the model doesn't list: shown by its name, no factor, written back as the same reference
        let other = ww_si::MarkerId {
            crate_name: "other_api",
            name: "Rpm",
        };
        sensor(by_ref(other, 7));
        let any = read_quantity(&client, &root, "sensor").await;
        assert_eq!(any.unit, DynUnit::Ref(other.into()));
        assert_eq!(any.to_string(), "7 Rpm");
        assert_eq!(any.unit.dim(), None);
        assert_eq!(any.to_si_f64(), None);
        let (_, sensor_ty) = read(&client, &root, "sensor").await;
        let root_sensor = root.child("sensor").unwrap();
        root_sensor
            .write(client.cmd(), &any.to_value(&sensor_ty, bundle).unwrap())
            .await
            .unwrap();
        assert_eq!(values.lock().unwrap().sensor, by_ref(other, 7));

        // the client writes the fan's speed by reference: the device reads it as fan_api's Rpm, not the other one
        root_sensor
            .write(
                client.cmd(),
                &fan_speed.to_value(&sensor_ty, bundle).unwrap(),
            )
            .await
            .unwrap();
        let bytes = values.lock().unwrap().sensor.clone();
        assert_eq!(bytes, by_ref(fan, 900));
        let got = AnyQuantity::from_ww_bytes(&bytes).unwrap();
        assert_eq!(
            got.to_quantity::<fan_api::Rpm>(),
            Some(Quantity::<fan_api::Rpm>::base(900u16))
        );
        assert_eq!(got.to_quantity::<Rpm>(), None);
    }

    /// The `Fixed` of a property or of the `Timed` items of a method's `Series`, with its name as `ww` shows it.
    fn fixed_name(root: &DynResource, name: &str) -> String {
        let item = root.child(name).unwrap();
        let ty = match &item.item().unwrap().kind {
            ApiItemKindOwned::Property { ty, .. } => ty.clone(),
            ApiItemKindOwned::Method {
                return_ty: Some(TypeOwned::Series(item_ty)),
                ..
            } => *item_ty.clone(),
            kind => panic!("{name}: {kind:?}"),
        };
        ty.human_name(false, root.bundle()).unwrap()
    }

    /// D13: `B = Unbounded` is Rust typing sugar; the walker fills it in, so the model has all four arguments
    /// whether the source wrote three or four, also inside `Timed`, a `Series` and an alias.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fixed_default_bounds_filled_in() {
        let (device, _values) = start("quantities/fixed_model");
        let (_client, root) = connect(&device).await;
        let ty = |name: &str| {
            let property = root.child(name).unwrap();
            let ApiItemKindOwned::Property { ty, .. } = &property.item().unwrap().kind else {
                panic!("property");
            };
            ty.clone()
        };
        assert_eq!(ty("timeout"), ty("timeout_full"));
        let timeout = ty("timeout");
        let Ok(TypeOwned::Struct(fixed)) = timeout.get_in_line(root.bundle()) else {
            panic!("Fixed");
        };
        let args = &fixed
            .instance_of
            .as_ref()
            .expect("an instance of Fixed")
            .args;
        assert_eq!(args.len(), 4);
        assert_eq!(
            fixed_name(&root, "timeout"),
            "Fixed<Second, Milli, u16, Unbounded>"
        );
        assert_eq!(
            fixed_name(&root, "window"),
            "Fixed<Second, Milli, u16, Range<1, 5000>>"
        );
        assert_eq!(
            fixed_name(&root, "sizes"),
            "Timed<Fixed<Byte, One, u32, Unbounded>, Point<DeviceBoot, Fixed<Second, Micro, u32, Unbounded>>>"
        );
        assert_eq!(
            fixed_name(&root, "ticks"),
            "Timed<Fixed<Second, Micro, u32, Unbounded>, Point<DeviceBoot, Fixed<Second, Micro, u32, Unbounded>>>"
        );
    }

    /// A `Quantity`'s bounds are its second argument in the model, `Unbounded` filled in where the source left it out
    /// (D13), and the device refuses a value outside them whatever its prefix (STD-59).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quantity_bounds_in_the_model() {
        let (device, values) = start("quantities/quantity_bounds");
        let (client, root) = connect(&device).await;
        assert_eq!(fixed_name(&root, "voltage"), "Quantity<Volt, Unbounded>");
        assert_eq!(
            fixed_name(&root, "rail"),
            "Quantity<Volt, RangeDec<0, 33, -1>>"
        );
        assert_eq!(
            fixed_name(&root, "history"),
            "Timed<Quantity<Ampere, Unbounded>, Point<DeviceBoot, Fixed<Second, Micro, u32, Unbounded>>>"
        );

        let rail = root.child("rail").unwrap();
        let (_, ty) = read(&client, &root, "rail").await;
        let mut v = read_quantity(&client, &root, "rail").await;
        assert_eq!(
            (v.prefix, v.value),
            (Prefix::Milli.into(), NumericValue::U16(1800))
        );
        // 3.3 V in µV is in, one µV more is not
        v.prefix = Prefix::Micro.into();
        v.value = NumericValue::U32(3_300_000);
        rail.write(client.cmd(), &v.to_value(&ty, root.bundle()).unwrap())
            .await
            .unwrap();
        assert_eq!(values.lock().unwrap().rail.to_f64(), 3.3);
        v.value = NumericValue::U32(3_300_001);
        assert!(
            rail.write(client.cmd(), &v.to_value(&ty, root.bundle()).unwrap())
                .await
                .is_err()
        );
        assert_eq!(values.lock().unwrap().rail.to_f64(), 3.3);
    }

    /// On the wire a `Fixed` is its number: the dynamic client reads and writes it as one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fixed_values_are_numbers() {
        let (device, values) = start("quantities/fixed_values");
        let (client, root) = connect(&device).await;
        // the generic decoder shows a transparent struct as the struct of its one field (DynQuantity shows a quantity)
        let fixed = |v: ValueOwned| ValueOwned::Struct {
            fields: FieldsValueOwned::Named(vec![("value".into(), v)]),
        };
        let (value, _) = read(&client, &root, "timeout").await;
        assert_eq!(value, fixed(ValueOwned::Numeric(NumericValue::U16(250))));
        let (value, _) = read(&client, &root, "window").await;
        assert_eq!(value, fixed(ValueOwned::Numeric(NumericValue::U16(100))));
        root.child("timeout_full")
            .unwrap()
            .write(
                client.cmd(),
                &fixed(ValueOwned::Numeric(NumericValue::U16(1500))),
            )
            .await
            .unwrap();
        assert_eq!(values.lock().unwrap().timeout, Fixed::new(1500));
        assert_eq!(values.lock().unwrap().timeout.to_string(), "1500 ms");

        for (name, expected) in [
            (
                "sizes",
                sizes().iter().map(|s| s.value.get()).collect::<Vec<_>>(),
            ),
            ("ticks", ticks().iter().map(|s| s.value.get()).collect()),
        ] {
            let Some(ValueOwned::Vec(items)) = root
                .child(name)
                .unwrap()
                .call(client.cmd(), &[])
                .await
                .unwrap()
            else {
                panic!("{name}: items");
            };
            let got: Vec<u32> = items
                .iter()
                .map(|item| {
                    let ValueOwned::Struct {
                        fields: FieldsValueOwned::Named(fields),
                    } = item
                    else {
                        panic!("Timed");
                    };
                    let ValueOwned::Struct {
                        fields: FieldsValueOwned::Named(value),
                    } = &fields[1].1
                    else {
                        panic!("{name}: {:?}", fields[1].1);
                    };
                    let ValueOwned::Numeric(NumericValue::U32(v)) = value[0].1 else {
                        panic!("{name}: {:?}", value[0].1);
                    };
                    v
                })
                .collect();
            assert_eq!(got, expected, "{name}");
        }
        let _: Micros<u32> = Fixed::<units::Second, Micro, u32>::new(0);
    }

    /// CLT-54: a `Fixed` property read as a quantity, shown as the typed `Fixed` shows itself, whatever its scale (an
    /// SI prefix, a binary one, a full-scale step, a scale of the API's crate), its storage and bounds known.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fixed_shown_as_typed() {
        let (device, _values) = start("quantities/fixed_shown");
        let (client, root) = connect(&device).await;
        let typed: [(&str, String, String); 12] = [
            (
                "timeout",
                Timeout::new(250).to_string(),
                format!("{:#}", Timeout::new(250)),
            ),
            (
                "window",
                Window::bounded(100).to_string(),
                format!("{:#}", Window::bounded(100)),
            ),
            (
                "adc",
                Adc::new(2048).to_string(),
                format!("{:#}", Adc::new(2048)),
            ),
            (
                "gyro",
                Gyro::new(-100).to_string(),
                format!("{:#}", Gyro::new(-100)),
            ),
            (
                "belt",
                Belt::new(1500).to_string(),
                format!("{:#}", Belt::new(1500)),
            ),
            (
                "uptime",
                values().uptime.to_string(),
                format!("{:#}", values().uptime),
            ),
            (
                "buffer",
                values().buffer.to_string(),
                format!("{:#}", values().buffer),
            ),
            (
                "power",
                Power::new(501_600).to_string(),
                format!("{:#}", Power::new(501_600)),
            ),
            (
                "transimpedance",
                Transimpedance::new(47).to_string(),
                format!("{:#}", Transimpedance::new(47)),
            ),
            (
                "height",
                Height::new(1750).to_string(),
                format!("{:#}", Height::new(1750)),
            ),
            (
                "shunt",
                Shunt::new(100).to_string(),
                format!("{:#}", Shunt::new(100)),
            ),
            (
                "phase",
                NcoPhase::new(9000).to_string(),
                format!("{:#}", NcoPhase::new(9000)),
            ),
        ];
        for (name, shown, alternate) in typed {
            let q = read_quantity(&client, &root, name).await;
            assert_eq!(q.to_string(), shown, "{name}");
            assert_eq!(format!("{q:#}"), alternate, "{name}");
        }
        // more than f64 holds, shown exactly
        let uptime = read_quantity(&client, &root, "uptime").await;
        assert_eq!(uptime.to_string(), "1730000000000000 µs");
        assert_eq!(format!("{uptime:#}"), "1730000000 s");
        assert_eq!(uptime.value, NumericValue::U64(1_730_000_000_000_000));
        assert_eq!(uptime.storage.as_ref().unwrap().name(), "u64");
        let buffer = read_quantity(&client, &root, "buffer").await;
        assert_eq!(
            (buffer.to_string(), format!("{buffer:#}")),
            ("4 KiB".into(), "4096 B".into())
        );
        assert_eq!(buffer.prefix.name(), "Kibi");
        assert_eq!(buffer.prefix.magnitude(), Some(Magnitude::pow2(10)));
        // information's coherent unit is the bit
        assert_eq!(buffer.to_si_f64(), Some(4096.0 * 8.0));
        let window = read_quantity(&client, &root, "window").await;
        assert_eq!(window.prefix, DynPrefix::Si(Prefix::Milli));
        assert_eq!(window.storage.unwrap().bounds.to_string(), "1..=5000");
        let (_, ty) = read(&client, &root, "adc").await;
        assert!(is_quantity(&ty, root.bundle()));
    }

    /// CLT-54: text written into a `Fixed` converts exactly into its scale and storage, or is refused naming the
    /// type; a plain number is the stored number.
    /// Every property's value written as a Rust expression, `q!(..)` for a quantity, reads back as the same value.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn values_as_rust_expressions_read_back() {
        use wire_weaver_client::expr::{parse_value, to_expr};
        let (device, _values) = start("quantities/to_expr");
        let (client, root) = connect(&device).await;
        let mut written = Vec::new();
        for item in root.children() {
            let ApiItemKindOwned::Property { .. } = item.kind else {
                continue;
            };
            let (value, ty) = read(&client, &root, &item.ident).await;
            let Ok(text) = to_expr(&value, &ty, root.bundle()) else {
                written.push(format!("{}: none", item.ident));
                continue;
            };
            let back = parse_value(&text, &ty, root.bundle())
                .unwrap_or_else(|e| panic!("{}: `{text}` reads back: {e:#}", item.ident));
            let shown = |v: &ValueOwned| match DynQuantity::from_value(v, &ty, root.bundle()) {
                Some(q) => q.to_string(),
                None => format!("{v:?}"),
            };
            assert_eq!(shown(&back), shown(&value), "{}: `{text}`", item.ident);
            written.push(format!("{}: {text}", item.ident));
        }
        for expected in [
            "voltage: q!(3300 mV)",
            "damping: q!(0.00012 N·m/(rad/s))",
            "timeout: q!(250 ms)",
            "heading: q!(\"90 °\")",
            "board_temp: q!(\"25.5 °C\")",
            "uptime: q!(1730000000000000 µs)",
            "shunt: q!(100 mΩ)",
            "input: 2",
            "frame: 41",
            "raw_sense: Fixed { value: f32::NAN }",
        ] {
            assert!(
                written.iter().any(|w| w == expected),
                "{expected} in {written:#?}"
            );
        }
    }

    /// CLT-134: a point is written as it is read, or from the zero of its unit; a number alone could be either.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn points_written_as_they_are_read() {
        use wire_weaver_client::expr::parse_value;
        let (device, _values) = start("quantities/point_write");
        let (client, root) = connect(&device).await;
        let (_, ty) = read(&client, &root, "board_temp").await;
        let parse = |text: &str| parse_value(text, &ty, root.bundle());
        let shown = |text: &str| {
            let value = parse(text).unwrap_or_else(|e| panic!("`{text}`: {e:#}"));
            let q = DynQuantity::from_value(&value, &ty, root.bundle());
            q.expect("a point").to_string()
        };
        for text in [
            "\"21.5 °C\"",
            "q!(\"21.5 °C\")",
            "q!(294.65 K)",
            "Point { coord: q!(-3.5 K) }",
        ] {
            assert_eq!(shown(text), "21.5 °C", "{text}");
        }
        for (text, expected) in [
            ("25", "`25` needs its unit, such as \"25 °C\""),
            ("-3.5", "`-3.5` needs its unit"),
            ("\"25 V\"", "expected a number in °C"),
            ("\"200 °C\"", "out of range for i16"),
        ] {
            let error = parse(text).expect_err(text).to_string();
            assert!(error.contains(expected), "{text}: {error}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fixed_written_exactly() {
        use wire_weaver_client::expr::parse_value;
        let (device, values) = start("quantities/fixed_write");
        let (client, root) = connect(&device).await;
        let write = async |name: &str, text: &str| {
            let (_, ty) = read(&client, &root, name).await;
            let value = parse_value(text, &ty, root.bundle())?;
            root.child(name)
                .unwrap()
                .write(client.cmd(), &value)
                .await
                .unwrap();
            anyhow::Ok(read_quantity(&client, &root, name).await)
        };
        let uptime = || values.lock().unwrap().uptime.get();
        assert_eq!(
            write("uptime", "q!(5 ms)").await.unwrap().to_string(),
            "5000 µs"
        );
        assert_eq!(uptime(), 5000);
        write("uptime", "q!(0.1 ms)").await.unwrap();
        assert_eq!(uptime(), 100, "a decimal as written, not as a float");
        write("uptime", "q!(1730000000 s)").await.unwrap();
        assert_eq!(uptime(), 1_730_000_000_000_000);
        // a plain number is what the field stores
        write("uptime", "5000").await.unwrap();
        assert_eq!(uptime(), 5000);
        let err = write("uptime", "q!(1.5 ns)").await.unwrap_err().to_string();
        assert_eq!(
            err,
            "1.5 ns can't be written into Fixed<Second, Micro, u64, Unbounded>: not a whole number of µs"
        );
        let err = write("timeout", "q!(70 s)").await.unwrap_err().to_string();
        assert_eq!(
            err,
            "70 s can't be written into Fixed<Second, Milli, u16, Unbounded>: 70000 is out of range for u16"
        );
        let err = write("window", "q!(6 s)").await.unwrap_err().to_string();
        assert_eq!(
            err,
            "6 s can't be written into Fixed<Second, Milli, u16, Range<1, 5000>>: 6000 is out of 1..=5000"
        );
        let err = write("window", "0").await.unwrap_err().to_string();
        assert!(err.contains("0 is out of"), "{err}");
        // a float Fixed is never NaN unless its bound is MaybeNan (NUM-19); ±∞ is a value
        assert_eq!(
            write("sense", "q!(2.5 V)").await.unwrap().to_string(),
            "2500 mV"
        );
        assert_eq!(values.lock().unwrap().sense.get(), 2500.0);
        for text in ["f32::NAN", "f64::NAN"] {
            let err = write("sense", text).await.unwrap_err().to_string();
            assert!(
                err.contains("only a MaybeNan float holds NaN"),
                "{text}: {err}"
            );
        }
        // not a number at all: refused, never a panic
        for text in ["NaN", "q!(NaN mV)"] {
            assert!(write("sense", text).await.is_err(), "{text}");
        }
        assert_eq!(
            values.lock().unwrap().sense.get(),
            2500.0,
            "nothing was sent"
        );
        write("sense", "f32::INFINITY").await.unwrap();
        assert_eq!(values.lock().unwrap().sense.get(), f32::INFINITY);
        write("sense", "-f32::INFINITY").await.unwrap();
        assert_eq!(values.lock().unwrap().sense.get(), f32::NEG_INFINITY);
        write("raw_sense", "f32::NAN").await.unwrap();
        assert!(values.lock().unwrap().raw_sense.get().is_nan());
        write("raw_sense", "q!(1.25 V)").await.unwrap();
        assert_eq!(values.lock().unwrap().raw_sense.get(), 1250.0);
        // binary prefixes, and a unit of the same dimension that converts exactly
        assert_eq!(
            write("buffer", "q!(1 MiB)").await.unwrap().to_string(),
            "1024 KiB"
        );
        assert_eq!(
            write("buffer", "q!(8192 B)").await.unwrap().to_string(),
            "8 KiB"
        );
        assert_eq!(values.lock().unwrap().buffer.get(), 8);
        let err = write("buffer", "q!(1000 B)").await.unwrap_err().to_string();
        assert!(err.ends_with("not a whole number of KiB"), "{err}");
        let err = write("buffer", "q!(4 V)").await.unwrap_err().to_string();
        assert!(err.contains("expected a quantity in Byte"), "{err}");
        // a string alone is the same as in `q!(..)`
        assert_eq!(
            write("buffer", "\"2 MiB\"").await.unwrap().to_string(),
            "2048 KiB"
        );
        // a quantity read from one Fixed written into another of the same unit
        let (_, timeout) = read(&client, &root, "timeout").await;
        let q = read_quantity(&client, &root, "uptime").await;
        let value = q.to_value(&timeout, root.bundle()).unwrap();
        root.child("timeout")
            .unwrap()
            .write(client.cmd(), &value)
            .await
            .unwrap();
        assert_eq!(values.lock().unwrap().timeout, Timeout::new(5));
    }

    /// CLT-54: a `Fixed` as a method's argument and return value.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fixed_method_argument() {
        use wire_weaver_client::expr::parse_value;
        let (device, values) = start("quantities/fixed_method");
        let (client, root) = connect(&device).await;
        let method = root.child("wait").unwrap();
        let ApiItemKindOwned::Method {
            args,
            return_ty: Some(return_ty),
            ..
        } = &method.item().unwrap().kind
        else {
            panic!("a method");
        };
        let bundle = root.bundle();
        let arg = parse_value("q!(2.5 ms)", &args[0].ty, bundle).unwrap();
        let ret = method.call(client.cmd(), &[arg]).await.unwrap().unwrap();
        assert_eq!(values.lock().unwrap().delay, Some(Delay::bounded(2500)));
        let ret = DynQuantity::from_value(&ret, return_ty, bundle).unwrap();
        assert_eq!(ret.to_string(), "2 ms");
        assert_eq!(ret.to_string(), Waited::new(2).to_string());
        // checked before it is sent: past the bounds
        let err = parse_value("q!(6 s)", &args[0].ty, bundle)
            .unwrap_err()
            .to_string();
        assert!(err.ends_with("6000000 is out of 0..=5000000"), "{err}");
    }

    /// CLT-54: a `Fixed` stream item.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fixed_stream_item() {
        let (device, _values) = start("quantities/fixed_stream");
        let (client, root) = connect(&device).await;
        let samples = root.child("samples").unwrap();
        let mut stream = samples.stream(client.cmd()).await.unwrap();
        let mut scratch = [0u8; 128];
        let reading = Fixed::<units::Volt, Milli, i16>::new(-1200);
        let event = server::api_impl::stream_data_ser()
            .samples(&reading, &mut scratch)
            .unwrap();
        device.send(event);
        let value = stream.recv().await.unwrap();
        let ApiItemKindOwned::Stream { ty, .. } = &samples.item().unwrap().kind else {
            panic!("a stream");
        };
        let q = DynQuantity::from_value(&value, ty, root.bundle()).unwrap();
        assert_eq!(q.to_string(), "-1200 mV");
        assert_eq!(q.to_string(), reading.to_string());
        assert_eq!(format!("{q:#}"), "-1.2 V");
    }

    /// CLT-54: indices and sequence numbers shown with what they count; writes checked as the device checks them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn indices_and_sequence_numbers() {
        use wire_weaver_client::expr::parse_value;
        let (device, values) = start("quantities/counts");
        let (client, root) = connect(&device).await;
        let count = async |name: &str| {
            let (value, ty) = read(&client, &root, name).await;
            DynCount::from_value(&value, &ty, root.bundle()).expect("a count")
        };
        let input = count("input").await;
        assert_eq!(
            (input.kind, input.to_string()),
            (CountKind::IndexFrom1, "#2 (Item, from 1)".into())
        );
        assert_eq!(count("sample").await.to_string(), "#1000 (Sample)");
        let frame = count("frame").await;
        assert_eq!(frame.to_string(), "seq 41 (Frame)");
        // DynCount::to_value (CLT-65): the count a script already has round-trips through its own type, and a
        // `DynCount` built by hand (`Seq { seq: 100, .. }`, as a Rust caller without a value to read from would)
        // writes just the same, with no struct of the device's own types to build
        let (_, frame_ty) = read(&client, &root, "frame").await;
        assert_eq!(
            frame.to_value(&frame_ty, root.bundle()).unwrap(),
            parse_value("41", &frame_ty, root.bundle()).unwrap()
        );
        let by_hand = DynCount {
            kind: CountKind::Seq,
            value: NumericValue::U16(100),
            of: frame.of.clone(),
        };
        let value = by_hand.to_value(&frame_ty, root.bundle()).unwrap();
        root.child("frame")
            .unwrap()
            .write(client.cmd(), &value)
            .await
            .unwrap();
        assert_eq!(values.lock().unwrap().frame.get(), 100);
        // a count of the wrong kind or of what it doesn't count is refused
        let wrong_kind = DynCount {
            kind: CountKind::Index,
            ..by_hand.clone()
        };
        assert!(wrong_kind.to_value(&frame_ty, root.bundle()).is_err());
        let wrong_of = DynCount {
            of: count("sample").await.of,
            ..by_hand.clone()
        };
        assert!(wrong_of.to_value(&frame_ty, root.bundle()).is_err());
        // a count of another storage (a wider line's own, or a Rust caller's) converts exactly into the target's
        // storage, or is refused when it doesn't fit (CLT-65 review): never written through unchecked
        let wider = DynCount {
            value: NumericValue::U32(12345),
            ..by_hand.clone()
        };
        assert_eq!(
            wider.to_value(&frame_ty, root.bundle()).unwrap(),
            parse_value("12345", &frame_ty, root.bundle()).unwrap()
        );
        let out_of_range = DynCount {
            value: NumericValue::U32(100_000),
            ..by_hand
        };
        assert!(out_of_range.to_value(&frame_ty, root.bundle()).is_err());
        let write = async |name: &str, text: &str| {
            let (_, ty) = read(&client, &root, name).await;
            let value = parse_value(text, &ty, root.bundle())?;
            root.child(name)
                .unwrap()
                .write(client.cmd(), &value)
                .await
                .unwrap();
            anyhow::Ok(())
        };
        write("input", "4").await.unwrap();
        assert_eq!(values.lock().unwrap().input.get(), 4);
        let err = write("input", "0").await.unwrap_err().to_string();
        assert!(err.ends_with("it counts from 1"), "{err}");
        let err = write("input", "5").await.unwrap_err().to_string();
        assert!(err.contains("5 is out of"), "{err}");
        write("frame", "65535").await.unwrap();
        assert_eq!(values.lock().unwrap().frame.get(), 65535);
        assert!(write("frame", "65536").await.is_err());
        write("sample", "7").await.unwrap();
        assert_eq!(values.lock().unwrap().sample.get(), 7);
        let (_, ty) = read(&client, &root, "sample").await;
        assert!(!is_quantity(&ty, root.bundle()), "an index is no quantity");
    }
}
