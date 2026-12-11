//! A model module driven by hand: what `new` refuses, the answers to each request kind, and requests and buffers
//! that must not make it panic.

extern crate std;
use std::format;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use shrink_wrap::prelude::{
    DeserializeShrinkWrap, DeserializeShrinkWrapOwned, SerializeShrinkWrap,
};
use shrink_wrap::tail_bytes::TailBytes;
use shrink_wrap::{UNib32, UVlq32Backfill};
use wire_weaver::Priority;
use ww_client_server::{Event, EventKind, PathKind, Request, RequestKind};
use ww_self::{ApiItemOwned, ApiLevelOwned, TypeOwned, VERSION};

use super::super::OUTBOX_LEN_BYTES;
use super::*;

/// Values by id; id 9 is busy.
#[derive(Default)]
struct Table {
    values: [u8; 4],
}

impl PropertyTable for Table {
    fn read(&self, id: u32, out: &mut Vec<u8>) -> Result<(), PropertyRefusal> {
        match id {
            9 => Err(PropertyRefusal::Common(CommonErrorOwned::Busy)),
            _ => {
                out.push(self.values[id as usize]);
                Ok(())
            }
        }
    }

    fn write(&mut self, id: u32, value: &[u8]) -> Result<(), PropertyRefusal> {
        let [v] = value else {
            return Err(PropertyRefusal::Undecodable);
        };
        self.values[id as usize] = *v;
        Ok(())
    }
}

fn item(id: u32, ident: &str, kind: ApiItemKindOwned) -> ApiItemOwned {
    ApiItemOwned {
        id: UNib32(id),
        kind,
        multiplicity: Multiplicity::Flat,
        since: None,
        ident: ident.into(),
        docs: vec!["A doc.".to_string()],
        optional: None,
        meta: None,
        identity: None,
    }
}

fn property(id: u32, ident: &str, access: PropertyAccess) -> ApiItemOwned {
    item(
        id,
        ident,
        ApiItemKindOwned::Property {
            ty: TypeOwned::Bool,
            access,
            write_err_ty: None,
            errors: None,
            batched: None,
        },
    )
}

/// `rw` 0, `ro` 1, `wo` 2, `const` 3, `rw` 9 that is busy.
fn bundle() -> ApiBundleOwned {
    ApiBundleOwned {
        magic: MAGIC,
        ww_self_version: VERSION,
        root: ApiLevelOwned {
            docs: vec!["The root.".to_string()],
            crate_idx: UNib32(0),
            trait_name: "Root".into(),
            items: vec![
                property(0, "rw", PropertyAccess::ReadWrite { observe: false }),
                property(1, "ro", PropertyAccess::ReadOnly { observe: false }),
                property(2, "wo", PropertyAccess::WriteOnly),
                property(3, "constant", PropertyAccess::Const),
                property(9, "busy", PropertyAccess::ReadWrite { observe: false }),
            ],
            compact_id: None,
            meta: None,
        },
        types: vec![],
        traits: vec![],
        ext_crates: vec![],
        root_omitted: None,
        wire: None,
        ext_wire: None,
        settings: None,
        moved_types: None,
    }
}

fn module() -> ModelModule<Table> {
    ModelModule::new(bundle(), Table::default()).expect("a model of properties")
}

fn request(seq: u32, path: &[u32], kind: RequestKind<'_>) -> Vec<u8> {
    let path: Vec<_> = path
        .iter()
        .map(|id| ww_client_server::ResourceIndex::new(UNib32(*id)))
        .collect();
    let request = Request {
        seq: UVlq32Backfill(seq),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::absolute(&path),
        kind,
    };
    let mut buf = [0u8; 256];
    request.to_ww_bytes(&mut buf).expect("fits").to_vec()
}

/// The reply and the events of `request`.
fn process(module: &mut ModelModule<Table>, request: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut out = [0u8; 4096];
    let mut reply = [0u8; 256];
    let mut outbox = Outbox::new(&mut out);
    let answer = module
        .process(request, &mut outbox, &mut reply)
        .expect("answered")
        .to_vec();
    let len = outbox.len;
    (answer, messages(&out[..len]))
}

/// The messages an outbox holds in its first `len` bytes.
fn messages(mut rest: &[u8]) -> Vec<Vec<u8>> {
    let mut events = vec![];
    while let Some((n, tail)) = rest.split_first_chunk::<OUTBOX_LEN_BYTES>() {
        let n = usize::from(u16::from_le_bytes(*n));
        events.push(tail[..n].to_vec());
        rest = &tail[n..];
    }
    events
}

/// The model bytes in `events`, `StreamData` of `seq` up to its `Close`; whether the `Close` came.
fn reassemble(events: &[Vec<u8>], seq: u32, bytes: &mut Vec<u8>) -> bool {
    for e in events {
        let event = Event::from_ww_bytes(e).expect("an event");
        assert_eq!(event.seq.0, seq);
        match event.result {
            Ok(EventKind::StreamData { data, .. }) => bytes.extend_from_slice(data.as_slice()),
            Ok(EventKind::StreamSideband { .. }) => return true,
            other => panic!("stream data or its end, got {other:?}"),
        }
    }
    false
}

/// The error kind of `reply`, as `Debug` shows it.
fn error_kind(reply: &[u8]) -> String {
    match Event::from_ww_bytes(reply).expect("an event").result {
        Err(e) => format!("{:?}", e.kind()),
        Ok(kind) => panic!("an error, got {kind:?}"),
    }
}

#[test]
fn new_refuses_what_it_cannot_serve() {
    let refused = |change: fn(&mut ApiBundleOwned)| {
        let mut model = bundle();
        change(&mut model);
        ModelModule::new(model, Table::default()).err()
    };
    let method = refused(|m| {
        m.root.items.push(item(
            5,
            "go",
            ApiItemKindOwned::Method {
                args: vec![],
                return_ty: None,
                errors: None,
            },
        ));
    });
    assert_eq!(
        method,
        Some(ModelError::NotAProperty {
            item: "go".into(),
            kind: "method"
        })
    );
    let array = refused(|m| {
        m.root.items[0].multiplicity = Multiplicity::Array {
            index_type_idx: None,
        };
    });
    assert_eq!(array, Some(ModelError::Array { item: "rw".into() }));
    let observed = refused(|m| {
        m.root.items[1] = property(1, "ro", PropertyAccess::ReadOnly { observe: true });
    });
    assert_eq!(observed, Some(ModelError::Observed { item: "ro".into() }));
    let twice = refused(|m| m.root.items[1].id = UNib32(0));
    assert_eq!(
        twice,
        Some(ModelError::DuplicateId {
            item: "ro".into(),
            id: 0
        })
    );
    let magic = refused(|m| m.magic = 1);
    assert_eq!(magic, Some(ModelError::NotAModel { magic: 1 }));
}

#[test]
fn properties_answer_as_a_generated_server() {
    let mut m = module();
    let write = request(
        1,
        &[0],
        RequestKind::Write {
            data: TailBytes(&[7]),
        },
    );
    let (reply, _) = process(&mut m, &write);
    let event = Event::from_ww_bytes(&reply).expect("an event");
    assert!(matches!(event.result, Ok(EventKind::Written)));
    let (reply, _) = process(&mut m, &request(2, &[0], RequestKind::Read));
    let event = Event::from_ww_bytes(&reply).expect("an event");
    let Ok(EventKind::Value { data }) = event.result else {
        panic!("a value");
    };
    assert_eq!(data.as_slice(), [7]);

    let kind = |m: &mut ModelModule<Table>, path: &[u32], k| -> String {
        let (reply, _) = process(m, &request(3, path, k));
        error_kind(&reply)
    };
    let not_supported = "OperationNotSupported";
    let ro_write = RequestKind::Write {
        data: TailBytes(&[1]),
    };
    assert_eq!(kind(&mut m, &[1], ro_write.clone()), not_supported);
    assert_eq!(kind(&mut m, &[3], ro_write), not_supported);
    assert_eq!(kind(&mut m, &[2], RequestKind::Read), not_supported);
    let call = RequestKind::Call {
        args: TailBytes(&[]),
    };
    assert_eq!(kind(&mut m, &[0], call), not_supported);
    assert_eq!(kind(&mut m, &[5], RequestKind::Read), "BadPath");
    assert_eq!(kind(&mut m, &[0, 1], RequestKind::Read), "BadPath");
    let (reply, _) = process(&mut m, &request(4, &[9], RequestKind::Read));
    assert_eq!(error_kind(&reply), "Common(Busy)");
    let long = RequestKind::Write {
        data: TailBytes(&[1, 2]),
    };
    assert_eq!(kind(&mut m, &[0], long), "PropertyDesFailed");
}

#[test]
fn a_request_without_seq_is_served_unanswered() {
    let mut m = module();
    let (reply, _) = process(
        &mut m,
        &request(
            0,
            &[2],
            RequestKind::Write {
                data: TailBytes(&[5]),
            },
        ),
    );
    assert!(reply.is_empty());
    assert_eq!(m.table().values[2], 5);
    let (reply, events) = process(&mut m, &request(0, &[], RequestKind::Introspect));
    assert!(reply.is_empty());
    assert!(
        reassemble(&events, 0, &mut vec![]),
        "introspection has no seq"
    );
    let (reply, _) = process(&mut m, &request(0, &[7], RequestKind::Read));
    assert!(reply.is_empty());
}

#[test]
fn introspect_sends_the_model_with_docs() {
    let mut m = module();
    let (reply, events) = process(&mut m, &request(6, &[], RequestKind::Introspect));
    assert!(reply.is_empty());
    let mut bytes = vec![];
    assert!(reassemble(&events, 6, &mut bytes), "all of it at once");
    let model = ApiBundleOwned::from_ww_bytes_owned(&bytes).expect("the model");
    assert_eq!(model.root.items[0].docs, ["A doc."]);
    assert_eq!(bytes.len(), m.introspection_len());

    let hashed = ApiBundleOwned::from_ww_bytes_owned(Module::model(&m)).expect("the model");
    assert!(hashed.root.items[0].docs.is_empty());
}

/// An outbox with room for one chunk at a time: the rest goes out at the slot's next polls.
#[test]
fn introspection_continues_at_the_next_polls() {
    let mut long = bundle();
    long.root.docs = vec!["Long docs. ".repeat(60)];
    let mut m = ModelModule::new(long, Table::default()).expect("a model of properties");
    let mut out = [0u8; 200];
    let mut reply = [0u8; 64];
    let mut outbox = Outbox::new(&mut out);
    let request = request(8, &[], RequestKind::Introspect);
    let answer = m
        .process(&request, &mut outbox, &mut reply)
        .expect("answered");
    assert!(answer.is_empty());
    let len = outbox.len;
    let first = messages(&out[..len]);
    assert_eq!(first.len(), 1);
    let mut bytes = vec![];
    let mut closed = reassemble(&first, 8, &mut bytes);
    let mut polls = 0;
    while !closed {
        let mut out = [0u8; 200];
        let mut outbox = Outbox::new(&mut out);
        m.poll(&mut outbox).expect("a model module doesn't fail");
        assert_eq!(outbox.dropped, 0);
        let len = outbox.len;
        closed = reassemble(&messages(&out[..len]), 8, &mut bytes);
        polls += 1;
        assert!(polls < 100, "the model goes out");
    }
    assert_eq!(bytes.len(), m.introspection_len());
    let mut out = [0u8; 200];
    let mut outbox = Outbox::new(&mut out);
    m.poll(&mut outbox).expect("a model module doesn't fail");
    assert_eq!(outbox.len, 0, "nothing after the end");
}

#[test]
fn nothing_a_client_sends_panics() {
    let mut m = module();
    let valid = [
        request(
            1,
            &[0],
            RequestKind::Write {
                data: TailBytes(&[7]),
            },
        ),
        request(2, &[0], RequestKind::Read),
        request(3, &[], RequestKind::Introspect),
    ];
    for bytes in &valid {
        for cut in 0..bytes.len() {
            let mut out = [0u8; 64];
            let mut reply = [0u8; 256];
            _ = m.process(&bytes[..cut], &mut Outbox::new(&mut out), &mut reply);
        }
        // every reply buffer too short, every outbox too small
        for len in 0..16 {
            let mut out = vec![0u8; len];
            let mut reply = vec![0u8; len];
            _ = m.process(bytes, &mut Outbox::new(&mut out), &mut reply);
        }
    }
    let mut noise = 0x1234_5678_u32;
    for _ in 0..2000 {
        let bytes: Vec<u8> = (0..12)
            .map(|_| {
                noise ^= noise << 13;
                noise ^= noise >> 17;
                noise ^= noise << 5;
                noise.to_le_bytes()[0]
            })
            .collect();
        let mut out = [0u8; 512];
        let mut reply = [0u8; 64];
        _ = m.process(&bytes, &mut Outbox::new(&mut out), &mut reply);
    }
}

#[test]
fn a_refusal_names_the_item() {
    let e = ModelError::NotAProperty {
        item: "go".into(),
        kind: "method",
    };
    assert_eq!(
        e.to_string(),
        "go is a method, a model's root holds properties only"
    );
}
