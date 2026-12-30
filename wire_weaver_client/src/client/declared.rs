//! The values a level's API declares safe (`#[safe(..)]`), as the bytes the device writes (SRV-122).

use crate::{DynResource, Error};
use std::fmt::{Display, Formatter};
use ww_self::{SafeEvent, ValueOwned};

/// A value the device writes to a property of a level by itself, as the API declares it. From [declared_safe].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct DeclaredSafe {
    /// The property of the level: its name, its type, and what reads it back.
    pub property: DynResource,
    /// When the device writes it.
    pub event: SafeEvent,
    /// The value as the API's author wrote it, a Rust expression: `false`, `Voltage::bounded(0)`.
    pub text: String,
    /// The value itself, or why nobody but the device knows it.
    pub value: Result<SafeValue, NotKnown>,
}

/// A declared safe value that was worked out.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SafeValue {
    /// The value, for people and for comparing it in the property's own unit.
    pub value: ValueOwned,
    /// The bytes the device writes, and answers when the property is read afterwards.
    pub bytes: Vec<u8>,
}

/// The declared text says no value that this client can work out: a const of the firmware's code, a calculation.
/// Whoever compares with the device says "not checked" here, never "passed".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotKnown {
    why: String,
}

impl NotKnown {
    /// Why, in one line for people.
    pub fn why(&self) -> &str {
        &self.why
    }
}

impl Display for NotKnown {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "not known: {}", self.why)
    }
}

impl std::error::Error for NotKnown {}

/// What the device writes to the properties of `level` when its arming or its hold ends, and when the device starts:
/// one entry for each property and event with a value, in the order of the API, and of [SafeEvent::NAMED] in a
/// property. Sends nothing: the API comes from the device's introspection data or from a snapshot, as `level` does.
///
/// Properties the device leaves out aren't listed, and neither are those of the levels inside: ask for each of them.
///
/// # Errors
///
/// When `level` is no trait level and not the root of the API.
pub fn declared_safe(level: &DynResource) -> Result<Vec<DeclaredSafe>, Error> {
    let mut declared = vec![];
    for item in level.level()?.items.iter() {
        let Some(safe) = item.safe() else { continue };
        let property = level.child(&item.ident)?;
        if property.is_omitted() {
            continue;
        }
        for (event, _) in SafeEvent::NAMED {
            let Some(text) = safe.at(event) else { continue };
            declared.push(DeclaredSafe {
                property: property.clone(),
                event,
                text: text.to_owned(),
                value: work_out(&property, text),
            });
        }
    }
    Ok(declared)
}

/// The value `text` says for `property`.
fn work_out(property: &DynResource, text: &str) -> Result<SafeValue, NotKnown> {
    let (ty, _) = property.property().map_err(not_known)?;
    let value = match text {
        "true" => ValueOwned::Bool(true),
        "false" => ValueOwned::Bool(false),
        _ => return Err(not_known(format!("`{text}` is no value this client reads"))),
    };
    let bytes = value.ser_shrink_wrap_dyn(ty, property.bundle());
    let bytes = bytes.map_err(not_known)?;
    Ok(SafeValue { value, bytes })
}

fn not_known(why: impl Display) -> NotKnown {
    NotKnown {
        why: format!("{why:#}"),
    }
}
