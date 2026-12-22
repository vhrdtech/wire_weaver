//! `ww_timebase` end to end: a mock server on `ww_device::Server` through `tests_common::start_device`, the generated
//! client through the real host event loop.

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use tests_common::TestDevice;
    use wire_weaver::prelude::*;
    use ww_si::ww_numeric::NumericValue;
    use ww_si::{Index, Prefix, Second};
    use ww_timebase::{
        ClockInfo, DateTime, InstanceId, Micros, Ppb, SteerPoint, SteerPointOwned, Steerer,
        SteererOwned, SyncConfig, SyncFormat, SyncSource, SyncState, SyncStatus, TimeMapPoint,
        UnixMicros,
    };

    /// The mock follows one steerer while its points come this often (bedrock boards: 3 s).
    const STEERER_HOLD: Duration = Duration::from_millis(300);

    fn owned(s: &Steerer<'_>) -> SteererOwned {
        SteererOwned {
            id: s.id,
            host: s.host.to_string(),
            program: s.program.to_string(),
            pid: s.pid,
        }
    }

    fn borrowed(s: &SteererOwned) -> Steerer<'_> {
        Steerer {
            id: s.id,
            host: &s.host,
            program: &s.program,
            pid: s.pid,
        }
    }

    /// Where the mock's clock starts, far from the host's, so a mixed-up offset shows.
    const LOCAL_START: u32 = 1_000_000_000;

    fn micros(value: u32) -> Second {
        Second::from_parts(Prefix::Micro, NumericValue::U32(value))
    }

    fn as_micros(s: &Second) -> u32 {
        assert_eq!(s.prefix, Prefix::Micro, "{s:?}");
        match s.value {
            NumericValue::U32(v) => v,
            other => panic!("unexpected value {other:?}"),
        }
    }

    /// Device behaviour and what it received, shared with the test.
    struct Model {
        sync_config: SyncConfig,
        sync_status: SyncStatus<'static>,
        times_of_day: Vec<DateTime>,
        /// The last `steer` point followed.
        steer: Option<SteerPoint<'static>>,
        /// `steer` points taken, followed or only noted.
        steers: u32,
        /// `now()` calls answered.
        nows: u32,
        /// `now()` calls answered when the first `steer` point came.
        nows_at_first_steer: Option<u32>,
        /// The `time_map` stream is open.
        time_map_open: bool,
    }

    impl Default for Model {
        fn default() -> Self {
            Model {
                sync_config: SyncConfig::Off,
                sync_status: SyncStatus {
                    state: SyncState::Free,
                    offset: None,
                    last_lock: None,
                    source: None,
                    error: None,
                    slew: None,
                    steerer: None,
                    noted: None,
                },
                times_of_day: Vec::new(),
                steer: None,
                steers: 0,
                nows: 0,
                nows_at_first_steer: None,
                time_map_open: false,
            }
        }
    }

    mod sync_server {
        use super::*;
        use tests_common::TestProcessEvents;

        /// Mock clock: a real [Instant] backs `now()`, 1 % fast and starting at [LOCAL_START]. The sync line only
        /// understands `SyncFormat::IrigB` and a slave locks to it right away (real hardware would stay `Acquiring`
        /// for a while); `steer` points are followed unless the line is locked, as the ranking of sources says.
        pub struct Server {
            pub m: Arc<Mutex<Model>>,
            pub epoch: Instant,
            pub formats: [SyncFormat; 1],
            /// The list of `set_sources`, `None`: the fixed ranking.
            pub sources: Option<Vec<SyncSource>>,
            /// The steerer followed (its id, 0 for points without one) and when its last point came.
            pub followed: Option<(u64, Option<SteererOwned>, Instant)>,
            /// The last other steerer whose points were only noted.
            pub noted: Option<SteererOwned>,
        }

        impl Server {
            fn elapsed(&self) -> Second {
                micros(LOCAL_START + (self.epoch.elapsed().as_micros() * 101 / 100) as u32)
            }

            // --8<-- [start:send_point]
            fn send_point(
                &self,
                cx: &mut Context<'_, impl BlockingEventOut>,
                point: &TimeMapPoint,
            ) {
                api_impl::stream_data_ser()
                    .clock()
                    .time_map_send_blocking(point, cx)
                    .unwrap();
            }
            // --8<-- [end:send_point]

            fn clock_now(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Second> {
                self.m.lock().unwrap().nows += 1;
                Ready(self.elapsed())
            }

            fn clock_info(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<ClockInfo<'_>> {
                Ready(ClockInfo {
                    resolution: micros(1),
                    source: MaxLen::new_unchecked("mock clock"),
                    sync_formats: MaxLen::new_unchecked(RefVec::Slice {
                        slice: &self.formats,
                    }),
                })
            }

            fn clock_time_map(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                self.m.lock().unwrap().time_map_open = true;
                Ready(())
            }

            fn close_clock_time_map(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {
                self.m.lock().unwrap().time_map_open = false;
            }

            fn sideband_clock_time_map(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                _sideband: ww_client_server::StreamSideband,
            ) -> Option<ww_client_server::StreamSideband> {
                None
            }

            fn clock_configure_sync(
                &mut self,
                cx: &mut Context<'_, impl BlockingEventOut>,
                config: SyncConfig,
            ) -> RpcResult<Result<(), CommonError<'_>>> {
                let format = match config {
                    SyncConfig::Off => None,
                    SyncConfig::Master { format } | SyncConfig::Slave { format } => Some(format),
                    // a config from a newer API version
                    SyncConfig::Unknown(_) => return Ready(Err(CommonError::Unsupported)),
                };
                if let Some(format) = format
                    && !self.formats.contains(&format)
                {
                    return Ready(Err(CommonError::Unsupported));
                }
                self.m.lock().unwrap().sync_config = config;
                match config {
                    SyncConfig::Off => {
                        let local = self.elapsed();
                        self.m.lock().unwrap().sync_status = SyncStatus {
                            state: SyncState::Free,
                            offset: None,
                            last_lock: None,
                            source: None,
                            error: None,
                            slew: None,
                            steerer: None,
                            noted: None,
                        };
                        self.send_point(
                            cx,
                            &TimeMapPoint {
                                local,
                                shared: local,
                                state: SyncState::Free,
                                source: None,
                            },
                        );
                    }
                    SyncConfig::Master { .. } => {
                        let local = self.elapsed();
                        self.m.lock().unwrap().sync_status = SyncStatus {
                            state: SyncState::Locked,
                            offset: Some(micros(0)),
                            last_lock: Some(local),
                            source: None,
                            error: None,
                            slew: None,
                            steerer: None,
                            noted: None,
                        };
                        self.send_point(
                            cx,
                            &TimeMapPoint {
                                local,
                                shared: local,
                                state: SyncState::Locked,
                                source: None,
                            },
                        );
                    }
                    SyncConfig::Slave { .. } => {
                        let acquiring = self.elapsed();
                        self.m.lock().unwrap().sync_status = SyncStatus {
                            state: SyncState::Acquiring,
                            offset: None,
                            last_lock: None,
                            source: None,
                            error: None,
                            slew: None,
                            steerer: None,
                            noted: None,
                        };
                        self.send_point(
                            cx,
                            &TimeMapPoint {
                                local: acquiring,
                                shared: acquiring,
                                state: SyncState::Acquiring,
                                source: None,
                            },
                        );

                        // the mock locks right away; real hardware would take a while to acquire
                        let local = self.elapsed();
                        let offset = 50;
                        let shared = micros(as_micros(&local).saturating_sub(offset));
                        self.m.lock().unwrap().sync_status = SyncStatus {
                            state: SyncState::Locked,
                            offset: Some(micros(offset)),
                            last_lock: Some(local),
                            source: Some(SyncSource::Line {
                                format: SyncFormat::IrigB,
                            }),
                            error: None,
                            slew: None,
                            steerer: None,
                            noted: None,
                        };
                        self.send_point(
                            cx,
                            &TimeMapPoint {
                                local,
                                shared,
                                state: SyncState::Locked,
                                source: Some(SyncSource::Line {
                                    format: SyncFormat::IrigB,
                                }),
                            },
                        );
                    }
                    SyncConfig::Unknown(_) => unreachable!("rejected above"),
                }
                Ready(Ok(()))
            }

            fn clock_sync_config(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<SyncConfig> {
                Ready(self.m.lock().unwrap().sync_config)
            }

            fn clock_sync_status(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<SyncStatus<'_>> {
                let status = self.m.lock().unwrap().sync_status.clone();
                Ready(SyncStatus {
                    steerer: self
                        .followed
                        .as_ref()
                        .and_then(|(_, s, _)| s.as_ref())
                        .map(borrowed),
                    noted: self.noted.as_ref().map(borrowed),
                    ..status
                })
            }

            fn clock_set_time_of_day(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                t: DateTime,
            ) -> RpcResult<Result<(), CommonError<'_>>> {
                let mut m = self.m.lock().unwrap();
                if !matches!(m.sync_config, SyncConfig::Master { .. }) {
                    return Ready(Err(CommonError::WrongState {
                        reason: Detail::text("not a sync master"),
                    }));
                }
                m.times_of_day.push(t);
                Ready(Ok(()))
            }

            fn clock_steer(
                &mut self,
                cx: &mut Context<'_, impl BlockingEventOut>,
                point: SteerPoint,
            ) -> RpcResult<Result<Option<SyncSource>, CommonError<'_>>> {
                if point.local.prefix != Prefix::Micro
                    || !matches!(point.local.value, NumericValue::U32(_))
                {
                    return Ready(Err(CommonError::InvalidArgument {
                        arg: Index::new(0),
                        reason: Detail::text("local not in U32 µs"),
                    }));
                }
                let mut m = self.m.lock().unwrap();
                m.steers += 1;
                if m.nows_at_first_steer.is_none() {
                    m.nows_at_first_steer = Some(m.nows);
                }
                let line = SyncSource::Line {
                    format: SyncFormat::IrigB,
                };
                let line_locked = matches!(m.sync_config, SyncConfig::Slave { .. })
                    && m.sync_status.state == SyncState::Locked;
                // best first: the list's order, or the fixed ranking (a line before the bus before the host)
                let rank = |s: SyncSource| match &self.sources {
                    Some(list) => list.iter().position(|l| *l == s),
                    None => Some(match s {
                        SyncSource::Host => 2,
                        SyncSource::Bus => 1,
                        _ => 0,
                    }),
                };
                let host = rank(SyncSource::Host);
                if host.is_none() || (line_locked && rank(line) < host) {
                    // only noted
                    return Ready(Ok(line_locked.then_some(line)));
                }
                // one steerer at a time: another one's points are noted while the followed one's keep coming
                let id = point.steerer.as_ref().map_or(0, |s| s.id.0);
                let now = Instant::now();
                if let Some((followed, _, at)) = &self.followed
                    && *followed != id
                    && now - *at < STEERER_HOLD
                {
                    self.noted = point.steerer.as_ref().map(owned);
                    return Ready(Ok(Some(SyncSource::Host)));
                }
                self.followed = Some((id, point.steerer.as_ref().map(owned), now));
                let point = SteerPoint {
                    steerer: None,
                    ..point
                };
                m.steer = Some(point.clone());
                m.sync_status = SyncStatus {
                    state: SyncState::Locked,
                    offset: None,
                    last_lock: Some(point.local),
                    source: Some(SyncSource::Host),
                    error: Some(micros(point.error.get())),
                    slew: Some(Micros::new(0)),
                    steerer: None,
                    noted: None,
                };
                drop(m);
                self.send_point(
                    cx,
                    &TimeMapPoint {
                        local: point.local,
                        shared: micros(point.shared.raw() as u32),
                        state: SyncState::Locked,
                        source: Some(SyncSource::Host),
                    },
                );
                Ready(Ok(Some(SyncSource::Host)))
            }

            fn clock_set_sources(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sources: Option<MaxLen<RefVec<'_, SyncSource>, 8>>,
            ) -> RpcResult<Result<(), CommonError<'_>>> {
                let Some(sources) = sources else {
                    self.sources = None;
                    return Ready(Ok(()));
                };
                let mut list = Vec::new();
                for s in sources.iter() {
                    let s = s.unwrap();
                    if let SyncSource::Line { format } = s
                        && !self.formats.contains(&format)
                    {
                        return Ready(Err(CommonError::Unsupported));
                    }
                    if list.contains(&s) {
                        return Ready(Err(CommonError::InvalidArgument {
                            arg: Index::new(0),
                            reason: Detail::text("a source named twice"),
                        }));
                    }
                    list.push(s);
                }
                self.sources = Some(list);
                Ready(Ok(()))
            }

            fn clock_sources(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Option<MaxLen<RefVec<'_, SyncSource>, 8>>> {
                Ready(self.sources.as_ref().map(|list| {
                    MaxLen::new_unchecked(RefVec::Slice {
                        slice: list.as_slice(),
                    })
                }))
            }

            fn clock_shared_now(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Option<UnixMicros<u64>>> {
                let Some(p) = self.m.lock().unwrap().steer.clone() else {
                    return Ready(None);
                };
                let dl = as_micros(&self.elapsed()).wrapping_sub(as_micros(&p.local)) as f64;
                let shared = p.shared.raw() as f64 + dl * (1.0 + p.rate.get() as f64 * 1e-9);
                Ready(Some(UnixMicros::from_raw(shared.round() as u64)))
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                io_timebase_api :: IoTimebaseTest for super::Server,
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

    mod client {
        use wire_weaver_client::{ClientConfig, Commander, WwClient};

        pub struct Client {
            pub cmd: Commander,
        }

        impl WwClient for Client {
            fn default_config() -> ClientConfig {
                ClientConfig::default()
            }

            fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
                Ok(Self { cmd })
            }
        }

        mod api_client {
            wire_weaver::ww_codegen!(
                io_timebase_api :: IoTimebaseTest for super::Client,
                client = "std_client",
            );
        }
    }

    use client::Client;

    fn start(path: &str) -> (TestDevice, Arc<Mutex<Model>>) {
        let _ = tracing_subscriber::fmt::try_init();
        let m = Arc::new(Mutex::new(Model::default()));
        let server = sync_server::Server {
            m: m.clone(),
            epoch: Instant::now(),
            formats: [SyncFormat::IrigB],
            sources: None,
            followed: None,
            noted: None,
        };
        let device = tests_common::start_device(
            path,
            server,
            io_timebase_api::IO_TIMEBASE_TEST_FULL_GID,
            io_timebase_api::IO_TIMEBASE_TEST_WIRE_VERSION,
            tests_common::api!(sync_server::api_impl),
        );
        (device, m)
    }

    /// Without the connection's own steering (CLT-46): the tests steer, or don't, themselves.
    async fn connect(device: &TestDevice) -> Client {
        Client::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
                .clock_sync(false)
        })
        .connect()
        .await
        .expect("connect")
    }

    /// With the connection's own steering (CLT-46), at the tests' pace.
    async fn connect_steering(device: &TestDevice) -> Client {
        Client::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
                .clock_sync(true)
                .clock_sync_options(fast_options())
        })
        .connect()
        .await
        .expect("connect")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn now_increases_monotonically() {
        let (device, _m) = start("timebase/now");
        let client = connect(&device).await;
        assert!(client.cmd.clock_sync().is_none(), "switched off");
        let first = client.clock().now().call().await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        let second = client.clock().now().call().await.unwrap();
        assert!(as_micros(&second) > as_micros(&first));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn info_reports_resolution_and_formats() {
        let (device, _m) = start("timebase/info");
        let client = connect(&device).await;
        let info = client.clock().info().call().await.unwrap();
        assert_eq!(as_micros(&info.resolution), 1);
        assert_eq!(*info.source, "mock clock");
        assert_eq!(
            info.sync_formats.iter().copied().collect::<Vec<_>>(),
            vec![SyncFormat::IrigB]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configure_sync_master_locks_immediately_and_publishes_time_map() {
        let (device, _m) = start("timebase/master");
        let client = connect(&device).await;
        // --8<-- [start:master]
        let mut time_map = client.clock().time_map().call().await.unwrap();

        client
            .clock()
            .configure_sync(SyncConfig::Master {
                format: SyncFormat::IrigB,
            })
            .call()
            .await
            .unwrap();

        let point = time_map.recv().await.unwrap();
        assert_eq!(point.state, SyncState::Locked);
        // --8<-- [end:master]

        let status = client.clock().sync_status().call().await.unwrap();
        assert_eq!(status.state, SyncState::Locked);
        assert!(status.offset.is_some());
        assert!(status.last_lock.is_some());
        assert_eq!(
            client.clock().sync_config().call().await.unwrap(),
            SyncConfig::Master {
                format: SyncFormat::IrigB
            }
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configure_sync_slave_acquires_then_locks() {
        let (device, _m) = start("timebase/slave");
        let client = connect(&device).await;
        let mut time_map = client.clock().time_map().call().await.unwrap();

        client
            .clock()
            .configure_sync(SyncConfig::Slave {
                format: SyncFormat::IrigB,
            })
            .call()
            .await
            .unwrap();

        assert_eq!(time_map.recv().await.unwrap().state, SyncState::Acquiring);
        assert_eq!(time_map.recv().await.unwrap().state, SyncState::Locked);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configure_sync_rejects_unsupported_format() {
        let (device, _m) = start("timebase/unsupported");
        let client = connect(&device).await;
        let result = client
            .clock()
            .configure_sync(SyncConfig::Master {
                format: SyncFormat::Pps,
            })
            .call()
            .await;
        assert_eq!(
            result.unwrap_err().common(),
            Some(&CommonErrorOwned::Unsupported)
        );
        assert_eq!(
            client.clock().sync_status().call().await.unwrap().state,
            SyncState::Free
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn set_time_of_day_requires_master() {
        let (device, _m) = start("timebase/time_of_day");
        let client = connect(&device).await;
        let t = DateTime::from_ymd_hms_utc_opt(2026, 10, 14, 12, 0, 0, 0).unwrap();

        let result = client.clock().set_time_of_day(t).call().await;
        assert!(matches!(
            result.unwrap_err().common(),
            Some(CommonErrorOwned::WrongState { .. })
        ));

        client
            .clock()
            .configure_sync(SyncConfig::Master {
                format: SyncFormat::IrigB,
            })
            .call()
            .await
            .unwrap();
        client.clock().set_time_of_day(t).call().await.unwrap();
    }

    /// Fast, for the tests: in-process round trips are tens of µs.
    fn fast_options() -> ww_clock_sync::Options {
        use ww_clock_sync::{EstimatorConfig, Options, Pace};
        Options {
            poll: Duration::from_millis(2),
            steer_every: Duration::from_millis(20),
            check_every: Some(Duration::from_millis(20)),
            acquire: Pace {
                poll: Duration::from_millis(2),
                steer_every: Duration::from_millis(10),
                check_every: Some(Duration::from_millis(20)),
            },
            estimator: EstimatorConfig {
                min_span: Duration::from_millis(40),
                ..EstimatorConfig::default()
            },
            ..Options::default()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_steerer_at_a_time() {
        use ww_clock_sync::ClockSync;
        let (device, _m) = start("timebase/two_steerers");
        let client = connect(&device).await;
        let named = |id: u64, program: &str| ww_clock_sync::Options {
            steerer: Some(SteererOwned {
                id: InstanceId(id),
                host: "bench".into(),
                program: program.into(),
                pid: id as u32,
            }),
            ..fast_options()
        };
        let first = ClockSync::start(&client.cmd, named(1, "ww hub"))
            .await
            .unwrap();
        let mut watch = first.watch();
        tokio::time::timeout(
            Duration::from_secs(2),
            watch.wait_for(|s| s.followed == Some(true)),
        )
        .await
        .expect("the first steerer is followed")
        .unwrap();
        // a second one: only noted, and it can tell
        // (one connection: the in-process device takes one, and the device tells steerers apart by their id)
        let second = ClockSync::start(&client.cmd, named(2, "app"))
            .await
            .unwrap();
        let mut watch2 = second.watch();
        let s = tokio::time::timeout(
            Duration::from_secs(2),
            watch2.wait_for(|s| s.followed == Some(false)),
        )
        .await
        .expect("the second steerer sees it isn't followed")
        .unwrap()
        .clone();
        let device_status = s.device.unwrap();
        assert_eq!(device_status.steerer.unwrap().program, "ww hub");
        assert_eq!(device_status.noted.unwrap().program, "app");
        // the first one stops: the second takes over once the device stopped hearing from the first
        first.stop();
        tokio::time::timeout(
            Duration::from_secs(2),
            watch2.wait_for(|s| s.followed == Some(true)),
        )
        .await
        .expect("the second steerer takes over")
        .unwrap();
        second.stop();
    }

    /// CLT-46: a direct connection steers the device by itself, as this program, and pauses when asked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_direct_connection_steers_by_itself() {
        use wire_weaver_client::clock_sync::Phase;
        let (device, m) = start("timebase/own_steering");
        let client = connect_steering(&device).await;
        // --8<-- [start:steering]
        let steering = client.cmd.clock_sync().expect("on");
        let mut watch = steering.watch();
        let s = tokio::time::timeout(
            Duration::from_secs(2),
            watch.wait_for(|s| {
                s.followed == Some(true)
                    && s.device
                        .as_ref()
                        .is_some_and(|d| d.state == SyncState::Locked)
            }),
        )
        .await
        .expect("followed and locked within 2 s")
        .unwrap()
        .clone();
        assert_eq!(steering.phase(), Phase::Steering);
        // --8<-- [end:steering]
        assert_eq!(s.source, Some(SyncSource::Host));
        let steerer = s
            .device
            .unwrap()
            .steerer
            .expect("the device names its steerer");
        assert_eq!(steerer.pid, std::process::id());
        assert_ne!(steerer.id.0, 0);

        // paused: no steer points, the device coasts
        steering.set_paused(true);
        assert_eq!(steering.phase(), Phase::Paused);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let steers = m.lock().unwrap().steers;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            m.lock().unwrap().steers,
            steers,
            "no steer points while paused"
        );
        assert!(steering.status().paused);
        steering.set_paused(false);
        tokio::time::timeout(Duration::from_secs(1), async {
            while m.lock().unwrap().steers == steers {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("steered again");
    }

    /// CLT-46: the connection's steering never keeps it open: it closes with the program's last Commander, and the
    /// steering stops with it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn own_steering_never_keeps_the_connection_open() {
        let (device, m) = start("timebase/own_steering_weak");
        let client = connect_steering(&device).await;
        let steering = client.cmd.clock_sync().expect("on");
        let mut watch = steering.watch();
        tokio::time::timeout(Duration::from_secs(2), watch.wait_for(|s| s.steers > 0))
            .await
            .expect("steered within 2 s")
            .unwrap();
        drop(client);
        // a round in flight may still finish
        tokio::time::sleep(Duration::from_millis(100)).await;
        let steers = m.lock().unwrap().steers;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            m.lock().unwrap().steers,
            steers,
            "no steer points after the client is gone"
        );
        // the device is free for the next connection, although the steering handle is still around
        let again = connect(&device).await;
        again.clock().now().call().await.unwrap();
        drop(steering);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cached_rate_steers_from_the_first_reading() {
        use ww_clock_sync::{ClockSync, RateCache};
        let (device, m) = start("timebase/rate_cache");
        let client = connect(&device).await;
        let dir = std::env::temp_dir().join(format!("ww_io_timebase_{}", std::process::id()));
        let cache = RateCache::in_dir(&dir, "mock-0001");
        // the mock runs 1 % fast
        cache.store(-9_900_990).unwrap();
        let options = ww_clock_sync::Options {
            rate_cache: Some(cache.clone()),
            ..fast_options()
        };
        let sync = ClockSync::start(&client.cmd, options).await.unwrap();
        let mut watch = sync.watch();
        let s = tokio::time::timeout(Duration::from_secs(1), watch.wait_for(|s| s.steers > 0))
            .await
            .unwrap()
            .unwrap()
            .clone();
        assert!(s.rate_from_cache);
        assert!(s.fit.unwrap().prior);
        // the first steer point went out after the first sample, not after `min_span` of them: the device saw the
        // reading that learns its time format and that one. Counted by the device, since the watch only keeps the
        // latest status (on a loaded PC more samples come before the test reads it)
        assert_eq!(m.lock().unwrap().nows_at_first_steer, Some(2));
        assert!(m.lock().unwrap().steer.is_some());
        sync.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_sync_steers_the_device_onto_utc() {
        use ww_clock_sync::ClockSync;
        let (device, m) = start("timebase/host");
        let client = connect(&device).await;
        let mut time_map = client.clock().time_map().call().await.unwrap();
        assert_eq!(client.clock().shared_now().call().await.unwrap(), None);

        let options = fast_options();
        let sync = ClockSync::start(&client.cmd, options).await.unwrap();
        let mut watch = sync.watch();
        // the fit is recomputed each round while the residual and device stay from the last check: a round whose
        // fastest samples span less than `min_span` (a loaded PC) has none, so the test waits for all three
        let status = tokio::time::timeout(
            Duration::from_secs(2),
            watch.wait_for(|s| s.residual.is_some() && s.device.is_some() && s.fit.is_some()),
        )
        .await
        .expect("a check within 2 s")
        .unwrap()
        .clone();
        // the mock runs 1 % fast in real time: the fit has it within its own bound, which holds however loaded the
        // PC is (round trips of milliseconds only widen it); how close the fit gets is the estimator's tests' job
        let fit = status.fit.unwrap();
        let bound = fit.rate_bound_ppb(ww_si::Nanos::new(1_000)).unwrap();
        assert!(
            (fit.rate_ppb + 9_900_990).unsigned_abs() <= bound,
            "{} ppb, bound {bound} ppb",
            fit.rate_ppb
        );
        assert_eq!(status.source, Some(SyncSource::Host));
        let device_status = status.device.unwrap();
        assert_eq!(device_status.state, SyncState::Locked);
        assert_eq!(device_status.source, Some(SyncSource::Host));
        // the device tells UTC: the bound only catches unit, sign and offset mix-ups, not timing
        let residual = status.residual.unwrap();
        assert!(residual.abs() < 50_000_000, "{residual} ns");
        let point = time_map.recv().await.unwrap();
        assert_eq!(point.state, SyncState::Locked);
        assert_eq!(point.source, Some(SyncSource::Host));
        assert!(m.lock().unwrap().steers > 0);
        sync.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_locked_line_beats_the_host() {
        let (device, m) = start("timebase/line_beats_host");
        let client = connect(&device).await;
        client
            .clock()
            .configure_sync(SyncConfig::Slave {
                format: SyncFormat::IrigB,
            })
            .call()
            .await
            .unwrap();
        let point = SteerPointOwned {
            local: micros(LOCAL_START),
            shared: UnixMicros::from_raw(1_700_000_000_000_000),
            rate: Ppb::new(0),
            error: Micros::new(100),
            steerer: None,
        };
        let source = client.clock().steer(point.clone()).call().await.unwrap();
        assert_eq!(
            source,
            Some(SyncSource::Line {
                format: SyncFormat::IrigB
            })
        );
        // noted, not followed
        assert!(m.lock().unwrap().steer.is_none());
        assert_eq!(client.clock().shared_now().call().await.unwrap(), None);
        // a point in a storage the device doesn't read
        let bad = SteerPointOwned {
            local: Second::micro(5u64),
            ..point
        };
        let result = client.clock().steer(bad).call().await;
        assert!(matches!(
            result.unwrap_err().common(),
            Some(CommonErrorOwned::InvalidArgument { .. })
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_source_list_decides() {
        let (device, m) = start("timebase/sources");
        let client = connect(&device).await;
        assert_eq!(client.clock().sources().call().await.unwrap(), None);
        let point = SteerPointOwned {
            local: micros(LOCAL_START),
            shared: UnixMicros::from_raw(1_700_000_000_000_000),
            rate: Ppb::new(0),
            error: Micros::new(100),
            steerer: None,
        };
        let irig = SyncSource::Line {
            format: SyncFormat::IrigB,
        };
        // --8<-- [start:only_line]
        // "never let a PC steer me": noted, nothing followed
        client
            .clock()
            .set_sources(Some(MaxLen::new_unchecked(vec![irig])))
            .call()
            .await
            .unwrap();
        assert_eq!(
            client.clock().sources().call().await.unwrap(),
            Some(MaxLen::new_unchecked(vec![irig]))
        );
        assert_eq!(
            client.clock().steer(point.clone()).call().await.unwrap(),
            None
        );
        assert!(m.lock().unwrap().steer.is_none());
        // --8<-- [end:only_line]

        // the host before the line: followed even while the line is locked
        client
            .clock()
            .configure_sync(SyncConfig::Slave {
                format: SyncFormat::IrigB,
            })
            .call()
            .await
            .unwrap();
        client
            .clock()
            .set_sources(Some(MaxLen::new_unchecked(vec![SyncSource::Host, irig])))
            .call()
            .await
            .unwrap();
        assert_eq!(
            client.clock().steer(point.clone()).call().await.unwrap(),
            Some(SyncSource::Host)
        );

        // back to the fixed ranking: the locked line wins
        client.clock().set_sources(None).call().await.unwrap();
        client
            .clock()
            .configure_sync(SyncConfig::Slave {
                format: SyncFormat::IrigB,
            })
            .call()
            .await
            .unwrap();
        assert_eq!(
            client.clock().steer(point.clone()).call().await.unwrap(),
            Some(irig)
        );

        // a line the device doesn't have, a source twice
        let pps = SyncSource::Line {
            format: SyncFormat::Pps,
        };
        let r = client
            .clock()
            .set_sources(Some(MaxLen::new_unchecked(vec![pps])))
            .call()
            .await;
        assert_eq!(
            r.unwrap_err().common(),
            Some(&CommonErrorOwned::Unsupported)
        );
        let r = client
            .clock()
            .set_sources(Some(MaxLen::new_unchecked(vec![
                SyncSource::Host,
                SyncSource::Host,
            ])))
            .call()
            .await;
        assert!(matches!(
            r.unwrap_err().common(),
            Some(CommonErrorOwned::InvalidArgument { .. })
        ));
    }
}
