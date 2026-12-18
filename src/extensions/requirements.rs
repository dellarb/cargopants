//! Release extension requirements and promotion approval (D95).
//!
//! A release manifest may carry `"extensions": {"<id>": "required" | "optional"}`. The
//! declarations are part of the immutable release. This module compares a release's
//! declarations with the active release and with what the host allows (registered, available,
//! enabled, granted), and turns a promotion request's approvals into the grants to add when the
//! activation commits. It is pure: callers supply the standing of each extension, so it works
//! for any catalogue, including the synthetic one in the tests below.

use crate::error::ApiError;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Requirement {
    Required,
    Optional,
}
impl Requirement {
    pub fn as_str(self) -> &'static str {
        match self {
            Requirement::Required => "required",
            Requirement::Optional => "optional",
        }
    }
}

/// Extension ID to classification, as a release declares them.
pub type Declarations = BTreeMap<String, Requirement>;

/// The most declarations one manifest may carry.
pub const MAX_DECLARATIONS: usize = 32;

/// What this host says about one extension for one app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// Registered in the catalogue.
    pub known: bool,
    /// The worker passes the isolation preflight on this host.
    pub available: bool,
    /// Not switched off by the host.
    pub enabled: bool,
    /// Granted to this app by the host.
    pub granted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    New,
    Unchanged,
    NowRequired,
    NowOptional,
    Removed,
}
impl Change {
    pub fn as_str(self) -> &'static str {
        match self {
            Change::New => "new",
            Change::Unchanged => "unchanged",
            Change::NowRequired => "now_required",
            Change::NowOptional => "now_optional",
            Change::Removed => "removed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    /// This release's declaration; `None` for one the active release has and this one drops.
    pub requirement: Option<Requirement>,
    /// The active release's declaration.
    pub previous: Option<Requirement>,
    pub change: Change,
    pub standing: Standing,
}
impl Item {
    /// Why the host cannot provide this extension at all, whatever is approved.
    pub fn blocker(&self) -> Option<&'static str> {
        let s = self.standing;
        if !s.known {
            Some("unknown")
        } else if !s.available {
            Some("unavailable")
        } else if !s.enabled {
            Some("disabled")
        } else {
            None
        }
    }
    /// The release could call it once active.
    pub fn effective(&self) -> bool {
        self.requirement.is_some() && self.blocker().is_none() && self.standing.granted
    }
    /// A host must grant it before this release can be promoted.
    pub fn approval_required(&self) -> bool {
        self.requirement == Some(Requirement::Required)
            && self.standing.known
            && !self.standing.granted
    }
    fn warning(&self) -> Option<&'static str> {
        match (self.requirement, self.blocker()) {
            (Some(Requirement::Optional), Some("unknown")) => {
                Some("this host has no such extension; the release runs without it")
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Evaluation {
    pub items: Vec<Item>,
}

/// Compare `target` (the release being inspected or promoted) with `active` (the app's active
/// release, empty when none) under the host's current `standing`.
pub fn evaluate(
    target: &Declarations,
    active: &Declarations,
    standing: impl Fn(&str) -> Standing,
) -> Evaluation {
    let mut ids: Vec<&String> = target.keys().chain(active.keys()).collect();
    ids.sort();
    ids.dedup();
    let items = ids
        .into_iter()
        .map(|id| {
            let requirement = target.get(id).copied();
            let previous = active.get(id).copied();
            let change = match (previous, requirement) {
                (None, _) => Change::New,
                (Some(_), None) => Change::Removed,
                (Some(a), Some(b)) if a == b => Change::Unchanged,
                (Some(_), Some(Requirement::Required)) => Change::NowRequired,
                (Some(_), Some(_)) => Change::NowOptional,
            };
            Item {
                id: id.clone(),
                requirement,
                previous,
                change,
                standing: standing(id),
            }
        })
        .collect();
    Evaluation { items }
}

impl Evaluation {
    fn declared(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.requirement.is_some())
    }
    fn required(&self) -> impl Iterator<Item = &Item> {
        self.declared()
            .filter(|i| i.requirement == Some(Requirement::Required))
    }

    /// One summary for the releases table.
    pub fn status(&self) -> &'static str {
        if self.declared().next().is_none() {
            "none"
        } else if self.required().any(|i| i.blocker().is_some()) {
            "blocked"
        } else if self.required().any(Item::approval_required) {
            "approval_required"
        } else if self
            .declared()
            .any(|i| i.standing.known && !i.standing.granted)
        {
            "optional_not_granted"
        } else {
            "satisfied"
        }
    }

    /// Required extensions this app cannot use under the current host state.
    pub fn unsatisfied(&self) -> Vec<String> {
        self.required()
            .filter(|i| !i.effective())
            .map(|i| i.id.clone())
            .collect()
    }

    pub fn to_json(&self) -> Value {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|i| {
                let ext = super::find(&i.id);
                json!({
                    "id": i.id,
                    "name": ext.map(|e| e.name),
                    "description": ext.map(|e| e.description),
                    "requirement": i.requirement.map(Requirement::as_str),
                    "previous": i.previous.map(Requirement::as_str),
                    "change": i.change.as_str(),
                    "known": i.standing.known,
                    "available": i.standing.available,
                    "enabled": i.standing.enabled,
                    "granted": i.standing.granted,
                    "effective": i.effective(),
                    "approval_required": i.approval_required(),
                    "blocker": if i.requirement.is_some() { i.blocker() } else { None },
                    "warning": i.warning(),
                })
            })
            .collect();
        json!({"status": self.status(), "items": items})
    }

    /// Turn a promotion's approvals into the grants to record when the activation commits, or
    /// refuse it. `may_approve` is true only for a host caller: an app key can promote within
    /// existing grants and decline optional ones, never grant.
    pub fn plan(
        &self,
        approvals: &BTreeMap<String, bool>,
        may_approve: bool,
    ) -> Result<Vec<String>, ApiError> {
        for id in approvals.keys() {
            let declared = self.declared().any(|i| &i.id == id && i.standing.known);
            if !declared {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "extension_approval_invalid",
                    "an approval names an extension this release does not declare or this host does not have",
                )
                .details(json!({"extension": id})));
            }
        }
        if !may_approve && approvals.values().any(|v| *v) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden_scope",
                "only a host key can approve extension grants; an app key can promote within existing grants",
            ));
        }
        let approved = |id: &str| approvals.get(id).copied().unwrap_or(false);
        let mut required = Vec::new();
        let mut optional = Vec::new();
        let mut unavailable = Vec::new();
        let mut disabled = Vec::new();
        let mut unknown = Vec::new();
        let mut grants = Vec::new();
        for i in self.declared() {
            let is_required = i.requirement == Some(Requirement::Required);
            match i.blocker() {
                Some(b) if is_required => match b {
                    "unknown" => unknown.push(i.id.clone()),
                    "unavailable" => unavailable.push(i.id.clone()),
                    _ => disabled.push(i.id.clone()),
                },
                _ => {}
            }
            if !i.standing.known || i.standing.granted {
                continue;
            }
            if approved(&i.id) {
                grants.push(i.id.clone());
            } else if is_required {
                required.push(i.id.clone());
            } else {
                optional.push(i.id.clone());
            }
        }
        let details = json!({
            "required": required, "optional": optional,
            "unavailable": unavailable, "disabled": disabled, "unknown": unknown,
        });
        if !unavailable.is_empty() || !disabled.is_empty() || !unknown.is_empty() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "extension_unavailable",
                "a required extension is unknown, unavailable or disabled on this host; approval cannot override that",
            )
            .details(details));
        }
        if !required.is_empty() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "extension_approval_required",
                "this release requires extensions the app is not granted; a host key approves them with extension_approvals",
            )
            .details(details));
        }
        Ok(grants)
    }
}

/// The `extensions` object of a stored manifest (JSON text). Entries that do not parse are
/// ignored: every stored manifest was validated at upload.
pub fn from_manifest(manifest: &str) -> Declarations {
    serde_json::from_str::<Value>(manifest)
        .ok()
        .and_then(|v| v.get("extensions").cloned())
        .and_then(|v| serde_json::from_value::<Declarations>(v).ok())
        .unwrap_or_default()
}

/// Upload validation of a manifest's declarations: syntax only, so an unknown ID can be staged.
pub fn validate(declarations: &Declarations) -> Result<(), String> {
    if declarations.len() > MAX_DECLARATIONS {
        return Err(format!(
            "extensions holds at most {MAX_DECLARATIONS} entries"
        ));
    }
    if let Some(id) = declarations.keys().find(|id| !super::valid_id(id)) {
        let shown: String = id.chars().take(64).collect();
        return Err(format!(
            "extensions: `{shown}` is not a valid extension ID (lowercase letters, digits and single hyphens, starting with a letter, at most 64 characters)"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decl(pairs: &[(&str, Requirement)]) -> Declarations {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }
    use Requirement::{Optional, Required};

    /// A synthetic host with a second extension of a different shape; never in the catalogue.
    fn host(granted: &[&str], disabled: &[&str]) -> impl Fn(&str) -> Standing {
        let granted: Vec<String> = granted.iter().map(|s| s.to_string()).collect();
        let disabled: Vec<String> = disabled.iter().map(|s| s.to_string()).collect();
        move |id: &str| Standing {
            known: matches!(id, "pdfium" | "synthetic-ocr" | "synthetic-broken"),
            available: id != "synthetic-broken",
            enabled: !disabled.iter().any(|d| d == id),
            granted: granted.iter().any(|g| g == id),
        }
    }

    #[test]
    fn no_declarations_need_nothing() {
        let e = evaluate(&decl(&[]), &decl(&[]), host(&[], &[]));
        assert_eq!(e.status(), "none");
        assert_eq!(
            e.plan(&BTreeMap::new(), false).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_new_required_grant_needs_a_host_approval() {
        let e = evaluate(&decl(&[("pdfium", Required)]), &decl(&[]), host(&[], &[]));
        assert_eq!(e.status(), "approval_required");
        let err = e.plan(&BTreeMap::new(), true).unwrap_err();
        assert_eq!(err.code, "extension_approval_required");
        let approve = BTreeMap::from([("pdfium".to_string(), true)]);
        assert_eq!(e.plan(&approve, true).unwrap(), ["pdfium"]);
        // An app key cannot approve, even with a matching release.
        assert_eq!(e.plan(&approve, false).unwrap_err().code, "forbidden_scope");
    }

    #[test]
    fn existing_grants_need_no_duplicate_approval() {
        let e = evaluate(
            &decl(&[("pdfium", Required)]),
            &decl(&[("pdfium", Optional)]),
            host(&["pdfium"], &[]),
        );
        assert_eq!(e.status(), "satisfied");
        assert_eq!(e.items[0].change, Change::NowRequired);
        assert!(e.plan(&BTreeMap::new(), false).unwrap().is_empty());
    }

    #[test]
    fn optional_extensions_never_block_and_can_be_declined() {
        let e = evaluate(
            &decl(&[("pdfium", Optional), ("synthetic-ocr", Optional)]),
            &decl(&[]),
            host(&[], &[]),
        );
        assert_eq!(e.status(), "optional_not_granted");
        // An automated deploy (app key) declines both.
        let decline = BTreeMap::from([("pdfium".to_string(), false)]);
        assert!(e.plan(&decline, false).unwrap().is_empty());
        // A host accepts one and declines the other.
        let mixed = BTreeMap::from([
            ("pdfium".to_string(), true),
            ("synthetic-ocr".to_string(), false),
        ]);
        assert_eq!(e.plan(&mixed, true).unwrap(), ["pdfium"]);
    }

    #[test]
    fn host_disablement_and_unavailability_cannot_be_approved_away() {
        let approve = BTreeMap::from([("pdfium".to_string(), true)]);
        let e = evaluate(
            &decl(&[("pdfium", Required)]),
            &decl(&[]),
            host(&[], &["pdfium"]),
        );
        assert_eq!(e.status(), "blocked");
        let err = e.plan(&approve, true).unwrap_err();
        assert_eq!(err.code, "extension_unavailable");
        let e = evaluate(
            &decl(&[("synthetic-broken", Required)]),
            &decl(&[]),
            host(&["synthetic-broken"], &[]),
        );
        assert_eq!(
            e.plan(&BTreeMap::new(), true).unwrap_err().code,
            "extension_unavailable"
        );
        // Optional and disabled does not block.
        let e = evaluate(
            &decl(&[("pdfium", Optional)]),
            &decl(&[]),
            host(&["pdfium"], &["pdfium"]),
        );
        assert!(e.plan(&BTreeMap::new(), false).is_ok());
    }

    #[test]
    fn unknown_required_blocks_and_unknown_optional_warns() {
        let e = evaluate(
            &decl(&[("office-oxide", Required)]),
            &decl(&[]),
            host(&[], &[]),
        );
        assert_eq!(e.status(), "blocked");
        assert_eq!(
            e.plan(&BTreeMap::new(), true).unwrap_err().code,
            "extension_unavailable"
        );
        let e = evaluate(
            &decl(&[("office-oxide", Optional)]),
            &decl(&[]),
            host(&[], &[]),
        );
        assert!(e.plan(&BTreeMap::new(), false).unwrap().is_empty());
        assert!(e.to_json()["items"][0]["warning"].is_string());
        // An approval for it is refused rather than silently ignored.
        let approve = BTreeMap::from([("office-oxide".to_string(), true)]);
        assert_eq!(
            e.plan(&approve, true).unwrap_err().code,
            "extension_approval_invalid"
        );
    }

    #[test]
    fn approvals_must_name_a_declared_extension() {
        let e = evaluate(&decl(&[("pdfium", Optional)]), &decl(&[]), host(&[], &[]));
        let stray = BTreeMap::from([("synthetic-ocr".to_string(), true)]);
        assert_eq!(
            e.plan(&stray, true).unwrap_err().code,
            "extension_approval_invalid"
        );
    }

    #[test]
    fn removed_declarations_are_reported_and_never_effective() {
        let e = evaluate(
            &decl(&[]),
            &decl(&[("pdfium", Required)]),
            host(&["pdfium"], &[]),
        );
        assert_eq!(e.status(), "none");
        assert_eq!(e.items[0].change, Change::Removed);
        assert!(!e.items[0].effective());
        assert!(e.unsatisfied().is_empty());
    }

    #[test]
    fn unsatisfied_lists_required_extensions_the_app_cannot_use() {
        let e = evaluate(
            &decl(&[("pdfium", Required), ("synthetic-ocr", Optional)]),
            &decl(&[]),
            host(&["pdfium"], &["pdfium"]),
        );
        assert_eq!(e.unsatisfied(), ["pdfium"]);
    }

    #[test]
    fn manifest_declarations_validate_syntax_only() {
        assert!(validate(&decl(&[("office-oxide", Optional)])).is_ok());
        assert!(validate(&decl(&[("Bad_ID", Required)])).is_err());
        let many: Declarations = (0..33).map(|i| (format!("x{i}"), Optional)).collect();
        assert!(validate(&many).is_err());
        assert_eq!(
            from_manifest(r#"{"version":"1","extensions":{"pdfium":"required"}}"#),
            decl(&[("pdfium", Required)])
        );
        assert!(from_manifest("{}").is_empty());
    }
}
