//! `ww bus call`: one request to many nodes, and what each of them answered.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, ValueHint};
use clap_complete::{ArgValueCandidates, CompletionCandidate};
use console::style;
use shrink_wrap::UNib32;
use shrink_wrap::tail_bytes::TailBytesOwned;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;
use wire_weaver_client::can::LAST_NODE;
use wire_weaver_client::can::bus_client::{
    BusClient, BusClientConfig, BusRequest, BusScope, BusTarget, ChorusErrorOwned, GroupId, NodeId,
    NodeResult, ReadWrite,
};
use wire_weaver_client::can::discovery::{BusDiscovery, DiscoveryConfig};
use wire_weaver_client::expr::{self, Call};
use wire_weaver_client::ww_client_server::ErrorKindOwned;
use wire_weaver_client::ww_self::expr::syn;
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ArgumentOwned, PropertyAccess, TRAIT_DEPTH_MAX,
    TypeOwned, ValueOwned, check_args_count,
};
use wire_weaver_client::ww_version::{CompactVersion, GlobalTypeId, WireVersion};
use wire_weaver_client::{DynResource, DynResourceKind, Error};

use super::api::BusApi;
use super::{listen_time, open_selected};
use crate::cmd::hub::print_table;
use crate::cmd::list::{LISTEN_MS_MAX, LISTEN_MS_MIN};
use crate::device::Selection;
use crate::registry::Ran;
use crate::value_fmt::fmt_value;

/// Longest `--deadline-ms`: a minute.
const DEADLINE_MS_MAX: u64 = 60_000;

/// What the item is called in errors of the client; the command names it itself.
const RESOURCE: &str = "ww bus call";

/// Call a method, read a property or write one on many nodes at once, with one request
///
/// TARGET is `all` (every node that serves the role), a group of the bus API (`leg[1]`, `spine`) or a node id. WHAT is
/// an expression that starts with the role: a method call ('joint.freeze()'), a property (joint.angle) or a write
/// ('joint.torque = ..'). Quote it for the shell.
///
/// It prints a line per node, also for one that is known and did not answer. A node built for a bus API without the
/// item is named as incompatible. The exit code is 1 unless every node ran the request.
///
/// Examples:
///
///   ww bus call --can can0 all joint.angle
///   ww bus call --can can0 'leg[1]' 'joint.freeze()'
///   ww bus call --can can0 4 joint.limits.max --api tests/chorus_bus_api
#[derive(Args)]
#[command(verbatim_doc_comment)]
pub(super) struct CallArgs {
    /// Who gets the request: all, a group (leg[1]) or a node id
    #[arg(add = ArgValueCandidates::new(targets))]
    target: String,

    /// What to do, starting with the role: joint.angle, 'joint.freeze()', 'joint.torque = ..'
    #[arg(add = ArgValueCandidates::new(items))]
    what: String,

    /// Folder of the crate that defines the bus API
    #[arg(long, value_name = "DIR", default_value = ".", value_hint = ValueHint::DirPath)]
    api: PathBuf,

    /// Trait name, when the crate has more than one
    #[arg(long, value_name = "TRAIT")]
    name: Option<String>,

    /// How long to wait for answers, instead of the time computed from the bit rate and the number of nodes
    #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u64).range(1..=DEADLINE_MS_MAX))]
    deadline_ms: Option<u64>,

    /// How long to listen for the nodes first: each one sends a heartbeat a second
    #[arg(long, value_name = "MS", default_value_t = 1500, value_parser = clap::value_parser!(u64).range(LISTEN_MS_MIN..=LISTEN_MS_MAX))]
    listen_ms: u64,
}

/// `ww bus call`.
pub(super) async fn call(args: CallArgs, selection: &Selection) -> Result<Ran> {
    let api = BusApi::load(&args.api, args.name)?;
    let request = Request::parse(&args.what, &api)?;
    let target = Target::parse(&args.target, &api, &request)?;

    let bus = open_selected(selection, "call").await?;
    let discovery = Arc::new(BusDiscovery::start(&bus, DiscoveryConfig::new()));
    let client = BusClient::new(discovery, BusClientConfig::new(api.wire));
    target
        .wait(client.discovery(), listen_time(args.listen_ms))
        .await?;

    let mut scope = BusScope::new(&client, target.to, request.role);
    if let Some(since) = request.since {
        scope = scope.since(since);
    }
    let bundle = &*api.bundle;
    let deadline = args.deadline_ms.map(Duration::from_millis);
    let answers = match &request.op {
        Op::Call { args } => {
            let call =
                scope.call::<TailBytesOwned, Error>(&request.path, Ok(args.clone()), RESOURCE);
            let value = |bytes: &TailBytesOwned| request.value(&bytes.0, bundle);
            collect(call, deadline, &request, &api, value).await?
        }
        Op::Read => {
            let property =
                scope.property::<TailBytesOwned, ReadWrite, Error>(&request.path, RESOURCE);
            let value = |bytes: &TailBytesOwned| request.value(&bytes.0, bundle);
            collect(property.read(), deadline, &request, &api, value).await?
        }
        Op::Write { value } => {
            let property =
                scope.property::<TailBytesOwned, ReadWrite, Error>(&request.path, RESOURCE);
            let write = property.write(TailBytesOwned(value.clone()));
            collect(write, deadline, &request, &api, |_: &()| Answer::ok("()")).await?
        }
    };
    if answers.rows.is_empty() {
        eprintln!(
            "No node that serves `{}` answered on {}",
            request.role_name,
            crate::untrusted::escape(bus.name())
        );
        return Ok(Ran {
            passed: false,
            ..Ran::DONE
        });
    }
    let passed = answers.rows.iter().all(|(_, answer)| answer.ok);
    let rows = answers.rows.into_iter().map(|(node, answer)| {
        let text = if answer.ok {
            answer.text
        } else {
            style(answer.text).red().to_string()
        };
        vec![node.0.0.to_string(), text]
    });
    print_table(&["NODE", "RESULT"], rows.collect());
    if let Some(waited) = answers.waited {
        eprintln!("Waited {waited}");
    }
    if let (Op::Write { .. }, Some(point)) = (&request.op, &request.sync_point) {
        eprintln!("Staged: a node applies it at its next sync of `{point}`");
    }
    Ok(Ran {
        passed,
        ..Ran::DONE
    })
}

/// What one node answered, to print.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    ok: bool,
    text: String,
}

impl Answer {
    fn ok(text: impl Into<String>) -> Self {
        Answer {
            ok: true,
            text: text.into(),
        }
    }

    fn failed(text: impl Into<String>) -> Self {
        Answer {
            ok: false,
            text: text.into(),
        }
    }
}

/// What every node answered.
struct Answers {
    rows: Vec<(NodeId, Answer)>,
    /// The deadline and what it is made of, when a node missed it.
    waited: Option<String>,
}

/// Sends `sent` and turns the answers into text, a value with `value`.
async fn collect<T: Send + 'static>(
    sent: BusRequest<T, Error>,
    deadline: Option<Duration>,
    request: &Request,
    api: &BusApi,
    value: impl Fn(&T) -> Answer,
) -> Result<Answers> {
    let sent = match deadline {
        Some(deadline) => sent.deadline(deadline),
        None => sent,
    };
    let collected = sent.collect().await?;
    let missing = collected
        .answers()
        .iter()
        .any(|answer| matches!(answer.result, NodeResult::Missing));
    let rows = collected.answers().iter().map(|answer| {
        let text = match &answer.result {
            NodeResult::Ok(ok) => value(ok),
            NodeResult::Err(error) => Answer::failed(request.error_text(error, &api.bundle)),
            NodeResult::Refused(error) => Answer::failed(refusal_text(error)),
            NodeResult::Missing => Answer::failed("no answer"),
            NodeResult::NotMember => Answer::failed("no longer a member of the group"),
            NodeResult::Incompatible { wire } => Answer::failed(match request.since {
                Some(since) if wire.line == api.wire.line => {
                    format!(
                        "incompatible: built for bus API {wire}, the item is there since {since}"
                    )
                }
                _ => format!(
                    "incompatible: built for bus API {wire}, this one is {}",
                    api.wire
                ),
            }),
        };
        (answer.node, text)
    });
    Ok(Answers {
        rows: rows.collect(),
        waited: missing.then(|| collected.budget().to_string()),
    })
}

fn refusal_text(error: &ChorusErrorOwned) -> String {
    match error {
        ChorusErrorOwned::TraitNotHere => "the node doesn't serve this role".to_owned(),
        ChorusErrorOwned::KindNotSupported => {
            "the node doesn't take this kind of request for the item".to_owned()
        }
        ChorusErrorOwned::TargetNotSupported => {
            "the node doesn't know this way to name an item: its firmware is older".to_owned()
        }
        // the others answer requests this command doesn't send
        other => format!("refused: {other:?}"),
    }
}

/// What to do on each node, encoded.
#[derive(Debug)]
struct Request {
    op: Op,
    /// The name of the role in the bus API, `joint`.
    role_name: String,
    /// Its resource id in the bus API.
    role_id: u32,
    role: CompactVersion,
    /// Where the item is in the role's trait.
    path: Vec<u32>,
    /// The revision of the bus API the item came with.
    since: Option<WireVersion>,
    /// The type of the value a node answers with. `None`: nothing.
    reply_ty: Option<TypeOwned>,
    /// The type of the property's own error, which reads and writes fail with.
    error_ty: Option<TypeOwned>,
    /// The sync point a write of the item waits for.
    sync_point: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Op {
    Call { args: Vec<u8> },
    Read,
    Write { value: Vec<u8> },
}

impl Request {
    /// Reads an expression that starts with a role of `api`.
    fn parse(what: &str, api: &BusApi) -> Result<Self> {
        let bundle = &api.bundle;
        let root = DynResource::root(bundle.clone());
        let walk = |path: &str| root.walk(path).with_context(|| format!("'{path}'"));
        let (resource, op, reply_ty) = match expr::parse_call(what)? {
            Call::Method { path, args } => {
                let resource = walk(&path)?;
                let (op, reply_ty) = method(&resource, &args)?;
                (resource, op, reply_ty)
            }
            Call::Write { path, value } => {
                let resource = walk(&path)?;
                let DynResourceKind::Property { ty, access } = resource.kind()? else {
                    bail!("'{path}' is not a property");
                };
                if matches!(
                    access,
                    PropertyAccess::Const | PropertyAccess::ReadOnly { .. }
                ) {
                    bail!("'{path}' can only be read");
                }
                let value = expr::value_from_expr(&value, ty, bundle)?;
                let value = value.ser_shrink_wrap_dyn(ty, bundle)?;
                (resource, Op::Write { value }, None)
            }
            Call::Path { path } => {
                let resource = walk(&path)?;
                let (op, reply_ty) = match resource.kind()? {
                    DynResourceKind::Property {
                        access: PropertyAccess::WriteOnly,
                        ..
                    } => bail!("'{path}' can only be written: '{path} = VALUE'"),
                    DynResourceKind::Property { ty, .. } => (Op::Read, Some(ty.clone())),
                    _ => method(&resource, &[])?,
                };
                (resource, op, reply_ty)
            }
        };
        let error_ty = match resource.item().map(|item| &item.kind) {
            Some(ApiItemKindOwned::Property { write_err_ty, .. }) => write_err_ty.clone(),
            _ => None,
        };
        let chain: Vec<u32> = resource.index_chain().iter().map(|id| id.get().0).collect();
        let Some((&role_id, path)) = chain.split_first() else {
            bail!("name a role of the bus API and an item of it, such as joint.angle");
        };
        let role_item = bundle
            .root
            .items
            .iter()
            .find(|item| item.id.0 == role_id)
            .ok_or_else(|| anyhow!("the bus API has no role with id {role_id}"))?;
        Ok(Request {
            op,
            role_name: role_item.ident.clone(),
            role_id,
            role: role_version(role_item, bundle)?,
            path: path.to_vec(),
            since: since(&root, &chain, bundle)?,
            reply_ty,
            error_ty,
            sync_point: api.sync_point_of(role_id, path).map(str::to_owned),
        })
    }

    /// What a node answered to a call or a read.
    fn value(&self, bytes: &[u8], bundle: &ApiBundleOwned) -> Answer {
        let Some(ty) = &self.reply_ty else {
            return Answer::ok("()");
        };
        match ValueOwned::des_shrink_wrap_dyn(bytes, ty, bundle) {
            Ok(value) => {
                let text = fmt_value(&value, Some(ty), bundle);
                match (&self.op, &value) {
                    (Op::Call { .. }, ValueOwned::Result(Err(_))) => Answer::failed(text),
                    _ => Answer::ok(text),
                }
            }
            Err(e) => Answer::failed(format!(
                "answered {}, which is no value of the item's type: {e}",
                hex::encode(bytes)
            )),
        }
    }

    /// An error of the request on a node, a property's own error with its value.
    fn error_text(&self, error: &Error, bundle: &ApiBundleOwned) -> String {
        if let (Some(ty), Error::RemoteError(remote)) = (&self.error_ty, error)
            && let ErrorKindOwned::UserBytes(bytes) = &remote.kind
            && let Ok(value) = ValueOwned::des_shrink_wrap_dyn(bytes, ty, bundle)
        {
            return format!("failed: {}", fmt_value(&value, Some(ty), bundle));
        }
        error.to_string()
    }
}

/// A call of the method `resource`: its arguments encoded, and the type it returns.
fn method(resource: &DynResource, exprs: &[syn::Expr]) -> Result<(Op, Option<TypeOwned>)> {
    let (path, bundle) = (resource.path(), resource.bundle());
    let (defs, return_ty) = match resource.kind()? {
        DynResourceKind::Method {
            args, return_ty, ..
        } => (args, return_ty),
        DynResourceKind::Property { .. } => {
            bail!("'{path}' is a property: read it as `{path}`, write it as `'{path} = VALUE'`")
        }
        _ => bail!("'{path}' is not a method or a property"),
    };
    let fields = ArgumentOwned::as_fields(defs, bundle)?;
    check_args_count(exprs.len(), &fields).with_context(|| format!("'{path}'"))?;
    let values = exprs
        .iter()
        .zip(&fields)
        .map(|(expr, field)| {
            expr::value_from_expr(expr, &field.ty, bundle)
                .with_context(|| format!("argument {}", field.ident.as_deref().unwrap_or("_")))
        })
        .collect::<Result<Vec<_>>>()?;
    let args = ValueOwned::ser_args_dyn(&values, defs, bundle)?;
    Ok((Op::Call { args }, return_ty.cloned()))
}

/// The id and version of the trait of a role, which name it on the bus.
fn role_version(role: &ApiItemOwned, bundle: &ApiBundleOwned) -> Result<CompactVersion> {
    let level = role.get_as_level(bundle)?;
    let id = level.compact_id.ok_or_else(|| {
        anyhow!(
            "the trait `{}` has no id in the ww_global ledger, a request can't name it",
            level.trait_name
        )
    })?;
    let version = &bundle.crate_version(level.crate_idx.0)?.version;
    Ok(CompactVersion::new(
        GlobalTypeId::new(id.0),
        version.major.0,
        version.minor.0,
        version.patch.0,
    ))
}

/// The latest `#[since]` on the way down `chain`. Only items of the bus API's own crate count: those of another crate
/// name revisions of that one.
fn since(
    root: &DynResource,
    chain: &[u32],
    bundle: &ApiBundleOwned,
) -> Result<Option<WireVersion>> {
    let own = bundle.root.crate_name(bundle)?;
    let mut at = root.clone();
    let mut latest: Option<WireVersion> = None;
    for &id in chain {
        if let DynResourceKind::Level(level) = at.kind()?
            && level.crate_name(bundle)? == own
            && let Some(item) = level.items.iter().find(|item| item.id.0 == id)
        {
            latest = latest.max(item.since);
        }
        at = at.descend(&[id])?;
    }
    Ok(latest)
}

/// Who gets the request.
#[derive(Debug)]
struct Target {
    to: BusTarget,
    /// Members of a group.
    members: usize,
}

impl Target {
    fn parse(text: &str, api: &BusApi, request: &Request) -> Result<Self> {
        if text == "all" {
            return Ok(Target {
                to: BusTarget::All,
                members: 0,
            });
        }
        if text.bytes().all(|byte| byte.is_ascii_digit()) && !text.is_empty() {
            let node = text.parse::<u8>().ok();
            let node = node.filter(|id| (1..=LAST_NODE).contains(id));
            let node =
                node.ok_or_else(|| anyhow!("{text} is no node id: they go from 1 to {LAST_NODE}"))?;
            return Ok(Target {
                to: BusTarget::Node(NodeId(UNib32(u32::from(node)))),
                members: 0,
            });
        }
        let group = api.group(text)?;
        let serves = group.entry.role.0;
        if serves != request.role_id {
            let items = &api.bundle.root.items;
            let role = items.iter().find(|item| item.id.0 == serves);
            bail!(
                "the members of {} serve `{}`, not `{}`",
                group.name,
                role.map_or("another role", |role| role.ident.as_str()),
                request.role_name
            );
        }
        Ok(Target {
            to: BusTarget::Group(group.id),
            members: usize::try_from(group.entry.members.0)?,
        })
    }

    /// Waits until the nodes of the target told their node info, for `window` at most: a node that isn't known can't
    /// be named as missing. How many there are for `all` only the end of `window` tells.
    async fn wait(&self, discovery: &BusDiscovery, window: Duration) -> Result<()> {
        let mut events = discovery.events();
        let deadline = Instant::now() + window;
        while !self.is_known(discovery) {
            tokio::select! {
                event = events.recv() => {
                    // whatever it was, the nodes are looked at again
                    if let Err(RecvError::Closed) = event {
                        bail!("{}", discovery.stop_reason());
                    }
                }
                () = tokio::time::sleep_until(deadline) => return Ok(()),
            }
        }
        Ok(())
    }

    fn is_known(&self, discovery: &BusDiscovery) -> bool {
        match self.to {
            BusTarget::All => false,
            BusTarget::Node(node) => discovery.info(node).is_some(),
            BusTarget::Group(group) => {
                let roster = discovery.roster();
                let online = roster.iter().filter(|member| member.online);
                let known = online.filter(|member| is_member(discovery, member.node, group));
                known.count() >= self.members
            }
        }
    }
}

fn is_member(discovery: &BusDiscovery, node: NodeId, group: GroupId) -> bool {
    let info = discovery.info(node);
    info.is_some_and(|info| info.groups.iter().any(|member| member.group == group))
}

/// The bus API of the command line being completed: `--api`, or the current folder.
fn typed_api() -> Option<BusApi> {
    let words = crate::complete::words_after(&["bus", "call"]).unwrap_or_default();
    let words: Vec<String> = words
        .iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let option = |name: &str| {
        let with_value = format!("{name}=");
        words.iter().enumerate().find_map(|(at, word)| {
            if word == name {
                return words.get(at + 1).cloned();
            }
            word.strip_prefix(&with_value).map(str::to_owned)
        })
    };
    let path = option("--api").unwrap_or_else(|| ".".to_owned());
    // nothing to complete with when the folder has no bus API: the command itself says so
    BusApi::load(&PathBuf::from(path), option("--name")).ok()
}

/// Completes TARGET.
fn targets() -> Vec<CompletionCandidate> {
    let all = CompletionCandidate::new("all").help(Some("every node that serves the role".into()));
    let mut found = vec![all];
    if let Some(api) = typed_api() {
        found.extend(api.groups().map(|group| {
            let docs = first_line(&group.entry.docs);
            CompletionCandidate::new(group.name).help(docs.map(Into::into))
        }));
    }
    found
}

/// Completes WHAT.
fn items() -> Vec<CompletionCandidate> {
    let Some(api) = typed_api() else {
        return Vec::new();
    };
    let found = role_items(&api);
    let candidates = found
        .into_iter()
        .map(|(text, docs)| CompletionCandidate::new(text).help(docs.map(Into::into)));
    candidates.collect()
}

/// The methods and properties of every role, with their documentation: `joint.angle`, `joint.freeze()`. Of an array
/// the first element.
fn role_items(api: &BusApi) -> Vec<(String, Option<String>)> {
    let mut found = Vec::new();
    add_items(&DynResource::root(api.bundle.clone()), 0, &mut found);
    found
}

fn add_items(level: &DynResource, depth: usize, found: &mut Vec<(String, Option<String>)>) {
    if depth >= TRAIT_DEPTH_MAX {
        return;
    }
    for item in level.children() {
        let Ok(mut resource) = level.child(&item.ident) else {
            continue;
        };
        if matches!(resource.kind(), Ok(DynResourceKind::Array(_))) {
            match resource.index(0) {
                Ok(element) => resource = element,
                Err(_) => continue,
            }
        }
        let docs = item.docs.first().and_then(|docs| first_line(docs));
        match resource.kind() {
            Ok(DynResourceKind::Level(_)) => add_items(&resource, depth + 1, found),
            Ok(DynResourceKind::Property { .. }) => found.push((resource.path().to_owned(), docs)),
            Ok(DynResourceKind::Method { .. }) => {
                found.push((format!("{}()", resource.path()), docs));
            }
            _ => {}
        }
    }
}

fn first_line(docs: &str) -> Option<String> {
    let line = docs.trim().lines().next()?.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

#[cfg(test)]
mod tests {
    use wire_weaver_client::ww_client_server::ErrorOwned;
    use wire_weaver_client::ww_self::ApiLevelLocationOwned;

    use super::super::api::tests::robot;
    use super::*;

    /// The id of `path` below the root, by name.
    fn ids(api: &BusApi, path: &str) -> Vec<u32> {
        let root = DynResource::root(api.bundle.clone());
        let resource = root.walk(path).expect("in the bus API");
        resource.index_chain().iter().map(|id| id.get().0).collect()
    }

    #[test]
    fn an_expression_names_a_role_and_an_item_of_it() {
        let api = robot();
        let read = Request::parse("joint.limits.max", &api).expect("a read");
        assert_eq!(read.op, Op::Read);
        assert_eq!(read.role_name, "joint");
        assert_eq!(read.role.gid, GlobalTypeId::new(517));
        let chain = ids(&api, "joint.limits.max");
        assert_eq!(
            (read.role_id, read.path.as_slice()),
            (chain[0], &chain[1..])
        );

        for text in ["joint.freeze", "joint.freeze()"] {
            let call = Request::parse(text, &api).expect("a call");
            assert_eq!(call.op, Op::Call { args: vec![] });
            assert_eq!(call.value(&[], &api.bundle), Answer::ok("()"));
        }
    }

    #[test]
    fn an_answer_shows_with_its_unit() {
        let api = robot();
        let read = Request::parse("joint.angle", &api).expect("a read");
        // i16, little endian: 250 hundredths of a degree
        let answer = read.value(&[0xfa, 0x00], &api.bundle);
        assert!(answer.ok, "{answer:?}");
        assert!(
            answer.text.contains("250") || answer.text.contains("2.5"),
            "{answer:?}"
        );
        let cut = read.value(&[0xfa], &api.bundle);
        assert!(!cut.ok, "{cut:?}");
    }

    #[test]
    fn reads_and_writes_show_the_error_of_the_property() {
        let mut api = robot();
        let mut bundle = (*api.bundle).clone();
        for location in &mut bundle.traits {
            let ApiLevelLocationOwned::InLine { level, .. } = location else {
                continue;
            };
            for item in &mut level.items {
                if let ApiItemKindOwned::Property {
                    ty, write_err_ty, ..
                } = &mut item.kind
                {
                    *ty = TypeOwned::Bool;
                    *write_err_ty = Some(TypeOwned::String);
                }
            }
        }
        let stuck = ValueOwned::String("stuck".to_owned());
        let stuck = stuck.ser_shrink_wrap_dyn(&TypeOwned::String, &bundle);
        let error = Error::RemoteError(ErrorOwned {
            err_seq: UNib32(3),
            kind: ErrorKindOwned::UserBytes(stuck.expect("a string")),
        });
        api.bundle = Arc::new(bundle);
        for what in ["joint.torque", "joint.torque = true"] {
            let request = Request::parse(what, &api).expect("a request");
            let text = request.error_text(&error, &api.bundle);
            assert!(text.contains("stuck"), "{what}: {text}");
        }
    }

    #[test]
    fn what_an_item_does_not_take_is_refused_before_the_bus_opens() {
        let api = robot();
        let error = |what: &str| {
            let error = Request::parse(what, &api).expect_err("refused");
            format!("{error:#}")
        };
        assert!(error("joint.angle = 1").contains("can only be read"));
        assert!(error("joint.angle()").contains("is a property"));
        assert!(error("joint.limits").contains("is not a method or a property"));
        assert!(error("arm.angle").contains("available: joint, imu"));
        assert!(error("joint.freeze(1)").contains("takes 0 arguments"));
    }

    #[test]
    fn a_target_is_all_a_group_or_a_node() {
        let api = robot();
        let angle = Request::parse("joint.angle", &api).expect("a read");
        let target = |text: &str| Target::parse(text, &api, &angle);
        assert_eq!(target("all").expect("all").to, BusTarget::All);
        let leg = target("leg[1]").expect("a group");
        assert_eq!((leg.to, leg.members), (BusTarget::Group(GroupId(1)), 3));
        let node = target("4").expect("a node");
        assert_eq!(node.to, BusTarget::Node(NodeId(UNib32(4))));
        for text in ["0", "64", "999", "", "leg"] {
            assert!(target(text).is_err(), "{text:?}");
        }

        let tilt = Request::parse("imu.tilt", &api).expect("a read");
        let error = Target::parse("spine", &api, &tilt).expect_err("another role");
        let expected = "the members of spine serve `joint`, not `imu`";
        assert_eq!(error.to_string(), expected);
    }

    #[test]
    fn a_staged_item_knows_its_sync_point() {
        let api = robot();
        for (what, point) in [
            ("joint.torque", Some("step")),
            ("joint.limits.max", Some("step")),
            ("joint.angle", None),
        ] {
            let request = Request::parse(what, &api).expect("a read");
            assert_eq!(request.sync_point.as_deref(), point, "{what}");
        }
    }

    #[test]
    fn completion_lists_the_items_of_every_role() {
        let names: Vec<String> = role_items(&robot())
            .into_iter()
            .map(|item| item.0)
            .collect();
        for name in [
            "joint.torque",
            "joint.freeze()",
            "joint.limits.max",
            "imu.tilt",
        ] {
            assert!(
                names.iter().any(|n| n == name),
                "{name} is not in {names:?}"
            );
        }
    }
}
