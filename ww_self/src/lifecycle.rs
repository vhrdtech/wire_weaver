//! What a trait level does when nobody watches it any more: `#[lifecycle(..)]` on a trait or a `ww_impl!`, and
//! `#[safe(..)]` on its properties (API-85), as [Meta](crate::Meta) holds them.

use exact_units::Millis;
use shrink_wrap::prelude::*;

/// `#[lifecycle(..)]` of a trait level: whether it can be held, for how long, and how it goes to its safe values.
/// Evolvable.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq, Default),
    elide_defaults
)]
pub struct LifecycleDecl<'i> {
    /// `hold = required` or `optional`, `None`: the level can't be held, its values apply when the device goes down
    /// and starts.
    #[default = None]
    pub hold: Option<HoldDecl>,
    /// `steps = ".."`: what the driver does on the way to the safe values, as text for people. `Some` makes the
    /// server implement `Lifecycle` for the level.
    #[default = None]
    pub steps: Option<StepsDecl<'i>>,
    /// `none = ".."`: the level needs no declaration, and why. Nothing else is set then.
    #[default = None]
    pub none: Option<&'i str>,
}

/// The terms of a hold as the API's author wrote them. Evolvable.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct HoldDecl {
    /// `hold = required`: actuating calls and writes on the level are refused without a hold.
    pub required: bool,
    /// `keep_going = allowed`: a person may choose that the level keeps its outputs without a host.
    pub keep_going: bool,
    /// `time = ".."`: how long the device waits for a sign of life. The author always gives it.
    pub time: Millis<UNib32>,
    /// `time_max = ".."`: the longest time a program may ask for, `None`: [HoldDecl::time].
    pub time_max: Option<Millis<UNib32>>,
}

/// The steps of a level on its way to the safe values. Evolvable.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq, Eq)
)]
pub struct StepsDecl<'i> {
    /// `steps = ".."`: what they do.
    pub what: &'i str,
    /// `limit = ".."`: how long they may take. The safe values are written at the latest then.
    pub limit: Millis<UNib32>,
}

/// `#[safe(..)]` of a property: the value the device writes at each event, as the Rust expression in the API.
/// `#[safe(x)]` sets `lost` and `start`. Evolvable.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq, Eq, Default),
    elide_defaults
)]
pub struct SafeDecl<'i> {
    /// The host is gone.
    #[default = None]
    pub lost: Option<&'i str>,
    /// The host ended its hold, `None`: the value of `lost`.
    #[default = None]
    pub closed: Option<&'i str>,
    /// The device is about to restart or to lose its power, `None`: the value of `lost`.
    #[default = None]
    pub going_down: Option<&'i str>,
    /// The device started, `None`: nothing is written.
    #[default = None]
    pub start: Option<&'i str>,
}

/// An event a [SafeDecl] has a value for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeEvent {
    /// The host is gone.
    Lost,
    /// The host ended its hold.
    Closed,
    /// The device is about to restart or to lose its power.
    GoingDown,
    /// The device started.
    Start,
}

impl SafeEvent {
    /// Every event, with its name as `#[safe(..)]` writes it.
    pub const NAMED: [(SafeEvent, &'static str); 4] = [
        (SafeEvent::Lost, "lost"),
        (SafeEvent::Closed, "closed"),
        (SafeEvent::GoingDown, "going_down"),
        (SafeEvent::Start, "start"),
    ];
}

impl HoldDecl {
    /// The longest hold time a program may ask for.
    pub fn longest(&self) -> Millis<UNib32> {
        self.time_max.unwrap_or(self.time)
    }
}

#[cfg(feature = "std")]
impl SafeDeclOwned {
    /// The value written at `event`, `closed` and `going_down` falling back to `lost`.
    pub fn at(&self, event: SafeEvent) -> Option<&str> {
        let lost = self.lost.as_deref();
        match event {
            SafeEvent::Lost => lost,
            SafeEvent::Closed => self.closed.as_deref().or(lost),
            SafeEvent::GoingDown => self.going_down.as_deref().or(lost),
            SafeEvent::Start => self.start.as_deref(),
        }
    }
}

/// `hold = required, time = "500 ms", time_max = "1 s"`, as `#[lifecycle(..)]` writes it.
#[cfg(feature = "std")]
impl core::fmt::Display for LifecycleDeclOwned {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let ms = |t: Millis<UNib32>| t.get().0;
        let mut parts = vec![];
        if let Some(hold) = &self.hold {
            let kind = if hold.required {
                "required"
            } else {
                "optional"
            };
            parts.push(format!("hold = {kind}"));
            parts.push(format!("time = \"{} ms\"", ms(hold.time)));
            if let Some(max) = hold.time_max {
                parts.push(format!("time_max = \"{} ms\"", ms(max)));
            }
        }
        if let Some(steps) = &self.steps {
            parts.push(format!("steps = {:?}", steps.what));
            parts.push(format!("limit = \"{} ms\"", ms(steps.limit)));
        }
        if self.hold.as_ref().is_some_and(|h| h.keep_going) {
            parts.push("keep_going = allowed".into());
        }
        if let Some(why) = &self.none {
            parts.push(format!("none = {why:?}"));
        }
        f.write_str(&parts.join(", "))
    }
}

/// `lost = false, start = false`, as `#[safe(..)]` writes it.
#[cfg(feature = "std")]
impl core::fmt::Display for SafeDeclOwned {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let values = [&self.lost, &self.closed, &self.going_down, &self.start];
        let parts: Vec<_> = SafeEvent::NAMED
            .iter()
            .zip(values)
            .filter_map(|((_, name), value)| Some(format!("{name} = {}", value.as_ref()?)))
            .collect();
        f.write_str(&parts.join(", "))
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn closed_and_going_down_fall_back_to_lost() {
        let safe = SafeDeclOwned {
            lost: Some("0".into()),
            going_down: Some("1".into()),
            ..Default::default()
        };
        let at = SafeEvent::NAMED.map(|(event, _)| safe.at(event));
        assert_eq!(at, [Some("0"), Some("0"), Some("1"), None]);
        assert_eq!(safe.to_string(), "lost = 0, going_down = 1");
    }
}
