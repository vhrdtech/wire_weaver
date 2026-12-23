//! The requests of the test APIs described alone, `client = "requests"`, and their longest messages (CLT-117).

macro_rules! requests {
    ($($module:ident: $api:ident :: $root:ident;)+) => {
        $(mod $module {
            wire_weaver::ww_codegen!($api :: $root, client = "requests");
        })+
    };
}

requests! {
    args_evolution: args_evolution_api::ArgsEvolution;
    bounded: bounded_api::Bounded;
    consts: consts_api::ConstsTest;
    credit_sink: credit_sink_api::CreditSinks;
    generics: generics_api::Generics;
    keyed: keyed_api::Dissector;
    methods: methods_api::Methods;
    observe: observe_api::Observe;
    properties: properties_api::Properties;
    recursive: recursive_api::Recursive;
    series: series_api::Sequences;
    staged: staged_api::Staged;
    streams: streams_api::Streams;
    streams_reliable: streams_reliable_api::StreamsReliable;
    traits: traits_api::Traits;
}

#[test]
fn an_api_has_a_longest_message_when_every_type_has() {
    for (api, max_len) in [
        ("credit_sink", credit_sink::MAX_LEN),
        ("streams", streams::MAX_LEN),
        ("streams_reliable", streams_reliable::MAX_LEN),
        ("traits", traits::MAX_LEN),
    ] {
        assert!(max_len.is_some(), "{api} is bounded");
    }
    // each has a string or a list without `MaxLen`
    for (api, max_len) in [
        ("args_evolution", args_evolution::MAX_LEN),
        ("bounded", bounded::MAX_LEN),
        ("consts", consts::MAX_LEN),
        ("generics", generics::MAX_LEN),
        ("keyed", keyed::MAX_LEN),
        ("methods", methods::MAX_LEN),
        ("observe", observe::MAX_LEN),
        ("properties", properties::MAX_LEN),
        ("recursive", recursive::MAX_LEN),
        ("series", series::MAX_LEN),
        ("staged", staged::MAX_LEN),
    ] {
        assert_eq!(max_len, None, "{api} is not bounded");
    }
}
