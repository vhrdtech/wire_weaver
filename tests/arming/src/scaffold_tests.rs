//! What `ww api scaffold` prints for an API whose levels are armed.

fn scaffold(omit: &[&str]) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../arming_api");
    let bundle = wire_weaver_core::load(&path, Some("Machine".into()), false).unwrap();
    let config = wire_weaver_core::ServerScaffoldConfig {
        server_struct: "Server".into(),
        no_alloc: true,
        use_async: false,
        handler_model: String::new(),
        receiver_model: String::new(),
        method_model: "_=immediate".into(),
        property_model: "_=get_set".into(),
        const_model: String::new(),
        medium: None,
        omit: omit.iter().map(|path| path.to_string()).collect(),
        not_observed: vec![],
        observe_cells: vec![],
        observe_samples: true,
        holds: true,
        lock: false,
        introspect: String::new(),
        introspect_compression: String::new(),
    };
    let paths = wire_weaver_core::CratePaths::default();
    wire_weaver_core::gen_server_scaffold(&bundle, &config, &paths).unwrap()
}

#[test]
fn a_scaffold_has_the_table_and_no_handlers_of_the_trait() {
    let code = scaffold(&[]);
    for expected in ["static ARMS", "fn arming(&self)", "fn set_laser_power("] {
        assert!(code.contains(expected), "{expected}\n{code}");
    }
    for call in ["arm(", "ping(", "disarm(", "state("] {
        let handler = format!("_arming_{call}");
        assert!(!code.contains(&handler), "{handler}\n{code}");
    }
}

#[test]
fn a_scaffold_without_the_state_needs_no_accessor() {
    let levels = ["motor", "axis", "laser", "fan"].map(|level| format!("{level}.arming.state"));
    let code = scaffold(&levels.each_ref().map(String::as_str));
    assert!(code.contains("static ARMS"), "{code}");
    assert!(!code.contains("fn arming(&self)"), "{code}");
}
