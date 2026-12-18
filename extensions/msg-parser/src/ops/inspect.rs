//! `inspect`: the structured metadata of one MSG message, bounded and exact.
//!
//! Every field is present with `null` when the message does not carry it; an empty list is a
//! recipient list the message has with no members (which the upstream API cannot distinguish
//! from a missing one: MSG stores recipients individually, so an empty list is reported as
//! `null`). Nothing is inferred.

use super::message::{Warnings, parse, summary};
use crate::{Fail, Limits, Output};
use serde_json::Value;

/// Options of `inspect`: none. Unknown options are refused.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectO {}

pub fn inspect(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let _: InspectO = crate::opts(options)?;
    let msg = parse(&data, limits)?;
    let mut warnings = Warnings::default();
    Ok(Output::json(summary(&msg, limits, &mut warnings)))
}

/// The metadata block (named for the other operations' imports).
pub fn summary_of(msg: &msg_parser::Outlook, limits: &Limits, warnings: &mut Warnings) -> Value {
    summary(msg, limits, warnings)
}
