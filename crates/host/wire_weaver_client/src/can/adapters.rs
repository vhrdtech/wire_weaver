//! The CAN buses this PC can open, each with the name that opens it (TR-42): what `ww list --can` shows, completion
//! offers and the error of a name that opens nothing lists. Listing opens no bus and no device.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use super::name::{ParseNameError, is_bit_rates};
use super::{BitRate, BusBitRates, CanOpener};
use crate::untrusted::escape;

/// What a [ListFn] returns: the adapters of its kind.
pub type ListFuture = Pin<Box<dyn Future<Output = Result<Vec<CanAdapter>, anyhow::Error>> + Send>>;

/// What [CanOpener::new] takes: the adapters its bus names open, found without opening one.
pub type ListFn = fn() -> ListFuture;

/// The bit rate of an example: what most buses of WireWeaver nodes run at.
const EXAMPLE_BIT_RATE: &str = "1M";

/// Longest bus name a close one is looked for.
const CLOSEST_LEN_MAX: usize = 128;

/// A CAN bus this PC has an adapter or interface for.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CanAdapter {
    /// The bus name without a bit rate: `ww_can:0B135A01`, `gs_usb:0035003A`, `can0`
    pub name: String,
    /// A shorter name that opens it now: `ww_can` for the only board, `ww_can:LABEL`
    pub short: Option<String>,
    /// What sets the bus's bit rate
    pub rate: AdapterRate,
    /// Whether `#1` and up after the name may pick another channel
    pub more_channels: bool,
    /// What it is, for people
    pub product: String,
    /// The user label the device has, empty without one
    pub label: String,
    /// Whether it can be opened now
    pub state: AdapterState,
}

/// What sets the bit rate of a [CanAdapter]'s bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterRate {
    /// The bus name does, `@1M` after [CanAdapter::name]: USB adapters
    InName,
    /// The interface is set up with it, `None` when it has none (`vcan0`) or can't tell: SocketCAN
    OfInterface(Option<BusBitRates>),
}

impl AdapterRate {
    /// The bit rates as a bus name spells them, `500k` or `1M/5M`; `None` when the interface doesn't say.
    pub fn text(&self) -> Option<String> {
        let Self::OfInterface(Some(rates)) = self else {
            return None;
        };
        let text = |rate: BitRate| match rate.get() {
            rate if rate % 1_000_000 == 0 => format!("{}M", rate / 1_000_000),
            rate if rate % 1000 == 0 => format!("{}k", rate / 1000),
            rate => rate.to_string(),
        };
        let nominal = text(rates.nominal);
        Some(match rates.data {
            Some(data) => format!("{nominal}/{}", text(data)),
            None => nominal,
        })
    }
}

/// Whether a [CanAdapter] can be opened now, with a text for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterState {
    /// Nothing known speaks against it
    Opens(String),
    /// It may have no CAN bus, and what to do to know
    Unsure(String),
    /// It can't be opened, why and what to do
    Blocked(String),
}

impl AdapterState {
    /// The text for people.
    pub fn text(&self) -> &str {
        match self {
            Self::Opens(text) | Self::Unsure(text) | Self::Blocked(text) => text,
        }
    }
}

impl CanAdapter {
    /// An adapter opened as `name`, which has no bit rate in it.
    pub fn new(name: impl Into<String>, rate: AdapterRate, state: AdapterState) -> Self {
        Self {
            name: name.into(),
            short: None,
            rate,
            more_channels: false,
            product: String::new(),
            label: String::new(),
            state,
        }
    }

    /// Sets [CanAdapter::short].
    #[must_use]
    pub fn short(mut self, short: Option<String>) -> Self {
        self.short = short;
        self
    }

    /// Sets [CanAdapter::product].
    #[must_use]
    pub fn product(mut self, product: impl Into<String>) -> Self {
        self.product = product.into();
        self
    }

    /// Sets [CanAdapter::label].
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Marks an adapter that may have more channels ([CanAdapter::more_channels]).
    #[must_use]
    pub fn with_more_channels(mut self) -> Self {
        self.more_channels = true;
        self
    }

    /// `name` (this adapter's, or its short one) as people type it: `@RATE` follows where the name takes a bit rate.
    pub fn typed(&self, name: &str) -> String {
        match self.rate {
            AdapterRate::InName => format!("{name}@RATE"),
            AdapterRate::OfInterface(_) => name.to_owned(),
        }
    }

    /// A bus name that works as it is, the shortest one, at 1 Mbit/s where it takes a bit rate.
    pub fn example(&self) -> String {
        self.at(
            self.short.as_deref().unwrap_or(&self.name),
            EXAMPLE_BIT_RATE,
        )
    }

    fn at(&self, name: &str, rate: &str) -> String {
        match self.rate {
            AdapterRate::InName => format!("{name}@{rate}"),
            AdapterRate::OfInterface(_) => name.to_owned(),
        }
    }

    /// Every way to spell it without a channel and a bit rate.
    fn spellings(&self) -> impl Iterator<Item = String> {
        let by_label = self
            .name
            .split_once(':')
            .filter(|_| !self.label.is_empty())
            .map(|(prefix, _)| format!("{prefix}:{}", self.label));
        self.short
            .clone()
            .into_iter()
            .chain([self.name.clone()])
            .chain(by_label)
    }
}

/// The CAN buses this PC can open ([list_adapters]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AdapterList {
    /// Adapters of the registered [CanOpener]s, then gs_usb adapters, then SocketCAN interfaces
    pub adapters: Vec<CanAdapter>,
    /// The kinds of adapters that could not be listed, and why
    pub failed: Vec<String>,
}

impl FromIterator<CanAdapter> for AdapterList {
    fn from_iter<T: IntoIterator<Item = CanAdapter>>(adapters: T) -> Self {
        Self {
            adapters: adapters.into_iter().collect(),
            failed: vec![],
        }
    }
}

/// A bus name in its parts, as typed.
struct Typed<'a> {
    /// Prefix and serial number, or an interface name
    adapter: &'a str,
    /// `#1`, or empty
    channel: &'a str,
    /// What follows `@`
    rates: Option<&'a str>,
}

impl<'a> Typed<'a> {
    fn new(name: &'a str) -> Self {
        let (rest, rates) = match name.rsplit_once('@') {
            Some((rest, rates)) => (rest, Some(rates)),
            None => (name, None),
        };
        let channel_at = rest
            .rfind('#')
            .filter(|at| rest[at + 1..].parse::<u32>().is_ok())
            .unwrap_or(rest.len());
        let (adapter, channel) = rest.split_at(channel_at);
        Self {
            adapter,
            channel,
            rates,
        }
    }
}

/// How close a spelling is to a typed name, closest first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Closeness {
    Same,
    /// So many characters changed
    Typo(usize),
    /// It ends as typed: `0` of `can0`
    Ends,
    Contains,
    /// The same kind of adapter
    SameKind,
    /// The only adapter there is
    Only,
}

impl AdapterList {
    /// Whether `name` names exactly one of the adapters, with a bit rate where it takes one: opening it can then fail
    /// for other reasons only.
    pub fn names(&self, name: &str) -> bool {
        let typed = Typed::new(name);
        let named = self.adapters.iter().filter(|a| {
            let form = match a.rate {
                AdapterRate::InName => typed.rates.is_some_and(is_bit_rates),
                AdapterRate::OfInterface(_) => typed.rates.is_none() && typed.channel.is_empty(),
            };
            form && a
                .spellings()
                .any(|s| s.to_lowercase() == typed.adapter.to_lowercase())
        });
        named.count() == 1
    }

    /// The name closest to `name` that opens an adapter: with the channel and bit rate of `name` where it has them.
    pub fn closest(&self, name: &str) -> Option<String> {
        if name.len() > CLOSEST_LEN_MAX {
            return None;
        }
        let typed = Typed::new(name);
        let adapter = typed.adapter.to_lowercase();
        let mut usable = self
            .adapters
            .iter()
            .filter(|a| matches!(a.state, AdapterState::Opens(_)));
        let only = usable.next().filter(|_| usable.next().is_none());
        let (_, _, found, spelling) = self
            .adapters
            .iter()
            .flat_map(|a| a.spellings().map(move |s| (a, s)))
            .filter_map(|(a, s)| {
                let how = closeness(&adapter, &s.to_lowercase())
                    .or_else(|| only.is_some_and(|o| o == a).then_some(Closeness::Only))?;
                let blocked = !matches!(a.state, AdapterState::Opens(_));
                Some((how, blocked, a, s))
            })
            .min_by_key(|(how, blocked, _, _)| (*how, *blocked))?;
        let rate = typed
            .rates
            .filter(|r| is_bit_rates(r))
            .unwrap_or(EXAMPLE_BIT_RATE);
        Some(match found.rate {
            AdapterRate::InName => found.at(&format!("{spelling}{}", typed.channel), rate),
            AdapterRate::OfInterface(_) => spelling,
        })
    }
}

/// How close `spelling` is to what was typed, both in lower case; `None` when it isn't.
fn closeness(typed: &str, spelling: &str) -> Option<Closeness> {
    if typed == spelling {
        return Some(Closeness::Same);
    }
    if typed.is_empty() {
        return None;
    }
    let distance = edit_distance(typed, spelling);
    if distance <= (spelling.chars().count() / 4).max(1) && distance < typed.chars().count() {
        return Some(Closeness::Typo(distance));
    }
    if spelling.ends_with(typed) {
        return Some(Closeness::Ends);
    }
    if spelling.contains(typed) {
        return Some(Closeness::Contains);
    }
    let kind = |name: &str| name.split(':').next().unwrap_or_default().to_owned();
    (kind(typed) == kind(spelling)).then_some(Closeness::SameKind)
}

/// Characters to insert, delete, replace or swap with the next one to make `b` of `a` (optimal string alignment).
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // the rows of the two characters of `a` before this one
    let mut before: Vec<usize> = Vec::new();
    let mut above: Vec<usize> = (0..=b.len()).collect();
    for (i, from) in a.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, to) in b.iter().enumerate() {
            let replaced = above[j] + usize::from(from != to);
            let mut least = replaced.min(above[j + 1] + 1).min(row[j] + 1);
            if i > 0 && j > 0 && *from == b[j - 1] && a[i - 1] == *to {
                least = least.min(before[j - 1] + 1);
            }
            row.push(least);
        }
        before = std::mem::replace(&mut above, row);
    }
    above[b.len()]
}

/// The CAN buses this PC can open now: the adapters of every registered [CanOpener], gs_usb adapters and SocketCAN
/// interfaces. Opens none of them.
pub async fn list_adapters() -> AdapterList {
    let mut list = AdapterList::default();
    for opener in inventory::iter::<CanOpener> {
        list.add(opener.prefix(), (opener.list)().await);
    }
    #[cfg(feature = "gs_usb")]
    list.add(super::GS_USB_PREFIX, super::gs_usb::list());
    #[cfg(target_os = "linux")]
    list.add("SocketCAN", socketcan_interfaces());
    list
}

impl AdapterList {
    fn add(&mut self, kind: &str, found: Result<Vec<CanAdapter>, anyhow::Error>) {
        match found {
            Ok(found) => self.adapters.extend(found),
            Err(e) => self.failed.push(format!("{kind}: {e:#}")),
        }
    }
}

/// [list_adapters] for a caller without a runtime, or on one it must not wait on: runs on a thread of its own.
pub fn list_adapters_blocking() -> AdapterList {
    let list = || -> std::io::Result<AdapterList> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(runtime.block_on(list_adapters()))
    };
    let failed = |why: String| AdapterList {
        adapters: vec![],
        failed: vec![why],
    };
    std::thread::scope(|scope| match scope.spawn(list).join() {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => failed(e.to_string()),
        Err(_panic) => failed("listing the CAN adapters panicked".to_owned()),
    })
}

#[cfg(all(feature = "socketcan", target_os = "linux"))]
fn socketcan_interfaces() -> Result<Vec<CanAdapter>, anyhow::Error> {
    Ok(super::socketcan::list()?)
}

/// SocketCAN interfaces of a program that can't open them.
#[cfg(all(not(feature = "socketcan"), target_os = "linux"))]
fn socketcan_interfaces() -> Result<Vec<CanAdapter>, anyhow::Error> {
    Ok(
        interfaces_without_socketcan(std::path::Path::new("/sys/class/net"))
            .into_iter()
            .map(|name| {
                let why = "this program was built without SocketCAN".to_owned();
                CanAdapter::new(
                    name,
                    AdapterRate::OfInterface(None),
                    AdapterState::Blocked(why),
                )
                .product("SocketCAN interface")
            })
            .collect(),
    )
}

/// The network interfaces of type CAN in `net` (`/sys/class/net`), sorted.
#[cfg(all(not(feature = "socketcan"), target_os = "linux"))]
fn interfaces_without_socketcan(net: &std::path::Path) -> Vec<String> {
    /// `ARPHRD_CAN` of `linux/if_arp.h`
    const ARPHRD_CAN: &str = "280";
    let Ok(dir) = std::fs::read_dir(net) else {
        return vec![];
    };
    let mut names: Vec<String> = dir
        .filter_map(Result::ok)
        .filter(|e| {
            std::fs::read_to_string(e.path().join("type")).is_ok_and(|t| t.trim() == ARPHRD_CAN)
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// A bus name that opens nothing on this PC: the closest one that does, and every CAN bus there is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownBus {
    name: String,
    reason: String,
    closest: Option<String>,
    list: AdapterList,
}

impl UnknownBus {
    /// `error` of opening the bus `name`, or an [UnknownBus] when `name` names none of `list`.
    pub(super) fn explain(name: &str, error: anyhow::Error, list: AdapterList) -> anyhow::Error {
        if list.names(name) {
            return error;
        }
        let reason = match error.downcast_ref::<ParseNameError>() {
            Some(parse) => parse.reason().to_owned(),
            None => format!("{error:#}"),
        };
        Self {
            name: name.to_owned(),
            reason,
            closest: list.closest(name),
            list,
        }
        .into()
    }

    /// The name closest to it that opens a bus.
    pub fn closest(&self) -> Option<&str> {
        self.closest.as_deref()
    }

    /// The CAN buses there are.
    pub fn list(&self) -> &AdapterList {
        &self.list
    }
}

impl std::error::Error for UnknownBus {}

impl fmt::Display for UnknownBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "'{}' opens no CAN bus: {}",
            escape(&self.name),
            self.reason
        )?;
        if let Some(closest) = &self.closest {
            write!(f, "; try '{}'", escape(closest))?;
        }
        write!(f, "\n{}", self.list)
    }
}

/// One line per bus, then what `RATE` stands for: how an error lists the choices.
impl fmt::Display for AdapterList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.adapters.is_empty() {
            f.write_str("No CAN adapter or interface found on this PC")?;
        } else {
            f.write_str("CAN buses of this PC:")?;
        }
        for a in &self.adapters {
            write!(f, "\n  {}", escape(&a.typed(&a.name)))?;
            if let Some(short) = &a.short {
                write!(f, " or {}", escape(&a.typed(short)))?;
            }
            f.write_str("  ")?;
            if !a.product.is_empty() {
                write!(f, "{}, ", escape(&a.product))?;
            }
            if !a.label.is_empty() {
                write!(f, "\"{}\", ", escape(&a.label))?;
            }
            write!(f, "{}", escape(a.state.text()))?;
        }
        for failed in &self.failed {
            write!(f, "\n  not listed, {}", escape(failed))?;
        }
        if self.adapters.iter().any(|a| a.rate == AdapterRate::InName) {
            write!(f, "\n{}", Self::RATE_HELP)?;
        }
        Ok(())
    }
}

impl AdapterList {
    /// What `RATE` in a name stands for.
    pub const RATE_HELP: &str =
        "RATE is the bus's bit rate, which a USB adapter needs: 500k, 1M, 1M/5M (CAN FD)";
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb(name: &str) -> CanAdapter {
        CanAdapter::new(
            name,
            AdapterRate::InName,
            AdapterState::Opens("free".into()),
        )
        .product("Bridge")
    }

    fn interface(name: &str, state: AdapterState) -> CanAdapter {
        CanAdapter::new(name, AdapterRate::OfInterface(None), state).product("SocketCAN interface")
    }

    fn list(adapters: Vec<CanAdapter>) -> AdapterList {
        AdapterList {
            adapters,
            failed: vec![],
        }
    }

    fn bench() -> AdapterList {
        list(vec![
            usb("ww_can:0B135A01").label("Left").with_more_channels(),
            usb("ww_can:0B135A02").short(Some("ww_can:right".into())),
            usb("gs_usb:0035003A").short(Some("gs_usb".into())),
            interface("can0", AdapterState::Opens("up".into())),
        ])
    }

    #[test]
    fn a_name_of_an_adapter_with_its_bit_rate_is_known() {
        let bench = bench();
        for name in [
            "ww_can:0B135A01@1M",
            "ww_can:0b135a01#1@1M/5M",
            "ww_can:left@500k",
            "ww_can:right@500k",
            "gs_usb@125000",
            "can0",
        ] {
            assert!(bench.names(name), "{name}");
        }
        for name in [
            "0",
            "ww_can@1M",
            "ww_can:0B135A01",
            "ww_can:0B135A01@fast",
            "can0@1M",
            "can0#1",
            "",
        ] {
            assert!(!bench.names(name), "{name}");
        }
    }

    #[test]
    fn a_label_of_two_adapters_names_none() {
        let twins = list(vec![
            usb("ww_can:0B135A01").label("left"),
            usb("ww_can:0B135A02").label("Left"),
        ]);
        assert!(!twins.names("ww_can:left@1M"));
        assert!(twins.names("ww_can:0B135A02@1M"));
    }

    #[test]
    fn the_closest_name_keeps_what_was_right() {
        let bench = bench();
        for (typed, closest) in [
            ("0", "can0"),
            ("can1", "can0"),
            ("can0@500k", "can0"),
            ("gs_usb", "gs_usb@1M"),
            ("gsusb@500k", "gs_usb@500k"),
            ("ww_can:0B135A01#1", "ww_can:0B135A01#1@1M"),
            ("ww_can:0B135A03@500k", "ww_can:0B135A01@500k"),
            ("0B135A02@500k", "ww_can:0B135A02@500k"),
            ("ww_can:lfet@1M/5M", "ww_can:left@1M/5M"),
        ] {
            let found = bench.closest(typed).unwrap_or_default().to_lowercase();
            assert_eq!(found, closest.to_lowercase(), "{typed}");
        }
        assert_eq!(bench.closest("ethernet"), None);
        assert_eq!(bench.closest(&"x".repeat(CLOSEST_LEN_MAX + 1)), None);
    }

    #[test]
    fn the_only_adapter_that_opens_is_the_closest_to_anything() {
        let one = list(vec![
            interface("can0", AdapterState::Blocked("down".into())),
            usb("ww_can:0B135A01").short(Some("ww_can".into())),
        ]);
        assert_eq!(one.closest("x").as_deref(), Some("ww_can@1M"));
        assert_eq!(list(vec![]).closest("x"), None);
    }

    #[test]
    fn an_unknown_bus_lists_the_names_to_type() {
        let error = UnknownBus::explain("0", anyhow::anyhow!("no such name"), bench());
        assert_eq!(
            error.to_string(),
            "'0' opens no CAN bus: no such name; try 'can0'\
             \nCAN buses of this PC:\
             \n  ww_can:0B135A01@RATE  Bridge, \"Left\", free\
             \n  ww_can:0B135A02@RATE or ww_can:right@RATE  Bridge, free\
             \n  gs_usb:0035003A@RATE or gs_usb@RATE  Bridge, free\
             \n  can0  SocketCAN interface, up\
             \nRATE is the bus's bit rate, which a USB adapter needs: 500k, 1M, 1M/5M (CAN FD)"
        );
        let none = UnknownBus::explain("0", anyhow::anyhow!("no such name"), list(vec![]));
        assert_eq!(
            none.to_string(),
            "'0' opens no CAN bus: no such name\nNo CAN adapter or interface found on this PC"
        );
    }

    #[test]
    fn a_known_bus_keeps_the_error_of_opening_it() {
        let error = UnknownBus::explain("can0", anyhow::anyhow!("permission denied"), bench());
        assert_eq!(error.to_string(), "permission denied");
    }

    #[test]
    fn bit_rates_are_spelled_as_in_a_name() {
        let rates = |nominal, data: Option<u32>| {
            AdapterRate::OfInterface(Some(BusBitRates {
                nominal: BitRate::new(nominal),
                data: data.map(BitRate::new),
            }))
        };
        assert_eq!(rates(500_000, None).text().as_deref(), Some("500k"));
        assert_eq!(rates(83_333, None).text().as_deref(), Some("83333"));
        assert_eq!(
            rates(1_000_000, Some(5_000_000)).text().as_deref(),
            Some("1M/5M")
        );
        assert_eq!(AdapterRate::InName.text(), None);
    }

    #[test]
    fn device_text_is_escaped() {
        let hostile = list(vec![usb("ww_can:\x1b[2J").label("\u{202e}x")]);
        let text = UnknownBus::explain("\x07", anyhow::anyhow!("no"), hostile).to_string();
        assert!(!text.contains(['\x1b', '\x07', '\u{202e}']), "{text}");
    }

    #[cfg(all(not(feature = "socketcan"), target_os = "linux"))]
    #[test]
    fn interfaces_are_found_by_their_type() {
        let net = std::env::temp_dir().join(format!("ww_can_net_{}", std::process::id()));
        for (name, kind) in [("can1", "280\n"), ("can0", "280\n"), ("eth0", "1\n")] {
            std::fs::create_dir_all(net.join(name)).unwrap();
            std::fs::write(net.join(name).join("type"), kind).unwrap();
        }
        assert_eq!(interfaces_without_socketcan(&net), ["can0", "can1"]);
        std::fs::remove_dir_all(&net).unwrap();
    }
}
