//! Host management of trusted extensions (D95): the catalogue with host enablement, per-app
//! grants and status, and the snapshot every release view, promotion and app view evaluates
//! against. Only a host caller changes anything here; app keys read their own app's status.

use super::requirements::{self, Declarations, Evaluation, Requirement, Standing};
use super::{CATALOGUE, find};
use crate::{db, error::ApiError, logs::Level, platform::Platform};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

/// The host's extension state at one moment: enablement, grants and active declarations from
/// the DB, plus each registered worker's isolation preflight.
#[derive(Debug, Default, Clone)]
pub struct Snapshot {
    pub enabled: HashMap<String, bool>,
    pub grants: BTreeSet<(String, String)>,
    pub active: BTreeMap<String, Declarations>,
    pub available: HashMap<&'static str, bool>,
}

impl Snapshot {
    /// The DB part, read in one closure.
    pub fn load(c: &Connection) -> rusqlite::Result<Snapshot> {
        Ok(Snapshot {
            enabled: db::extension_settings(c)?,
            grants: db::all_extension_grants(c)?.into_iter().collect(),
            active: db::all_active_declarations(c)?.into_iter().collect(),
            available: HashMap::new(),
        })
    }

    /// The DB part for one app only (its grants and active declarations).
    pub fn load_app(c: &Connection, app: &str) -> rusqlite::Result<Snapshot> {
        Ok(Snapshot {
            enabled: db::extension_settings(c)?,
            grants: db::extension_grants(c, app)?
                .into_keys()
                .map(|e| (app.to_string(), e))
                .collect(),
            active: BTreeMap::from([(app.to_string(), db::active_declarations(c, app)?)]),
            available: HashMap::new(),
        })
    }

    pub fn enabled(&self, id: &str) -> bool {
        self.enabled.get(id).copied().unwrap_or(true)
    }

    pub fn granted(&self, app: &str, id: &str) -> bool {
        self.grants.contains(&(app.to_string(), id.to_string()))
    }

    pub fn standing(&self, app: &str, id: &str) -> Standing {
        Standing {
            known: find(id).is_some(),
            available: self.available.get(id).copied().unwrap_or(false),
            enabled: self.enabled(id),
            granted: self.granted(app, id),
        }
    }

    pub fn active(&self, app: &str) -> Declarations {
        self.active.get(app).cloned().unwrap_or_default()
    }

    /// `target` against the app's active release.
    pub fn evaluate(&self, app: &str, target: &Declarations) -> Evaluation {
        requirements::evaluate(target, &self.active(app), |id| self.standing(app, id))
    }

    /// Required extensions the app's active release cannot use right now (degraded state).
    pub fn unsatisfied(&self, app: &str) -> Vec<String> {
        let active = self.active(app);
        self.evaluate(app, &active).unsatisfied()
    }

    /// Apps whose active release requires `id`.
    pub fn requiring(&self, id: &str) -> Vec<String> {
        self.active
            .iter()
            .filter(|(_, d)| d.get(id) == Some(&Requirement::Required))
            .map(|(app, _)| app.clone())
            .collect()
    }
}

impl Platform {
    /// A full snapshot (DB plus preflight).
    pub async fn extension_snapshot(&self) -> Result<Snapshot, ApiError> {
        let mut snap = self.db.run(|c| Snapshot::load(c)).await?;
        for ext in CATALOGUE {
            snap.available
                .insert(ext.id, self.extensions.available(ext));
        }
        Ok(snap)
    }

    /// Each release's extension evaluation against the app's active release, in row order.
    pub async fn release_extension_views(
        &self,
        id: &str,
        versions: Vec<String>,
    ) -> Result<Vec<Value>, ApiError> {
        let snap = self.extension_snapshot().await?;
        let idc = id.to_string();
        let declared = self
            .db
            .run(move |c| {
                versions
                    .iter()
                    .map(|v| db::release_declarations(c, &idc, v).map(Option::unwrap_or_default))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        Ok(declared
            .iter()
            .map(|d| snap.evaluate(id, d).to_json())
            .collect())
    }

    /// One app's view of every registered extension, plus any its active release declares that
    /// this host does not have.
    fn app_extensions_json(
        &self,
        snap: &Snapshot,
        app: &str,
        granted_at: &BTreeMap<String, String>,
    ) -> Value {
        let active = snap.active(app);
        let mut items: Vec<Value> = CATALOGUE
            .iter()
            .map(|ext| {
                let s = snap.standing(app, ext.id);
                let declared = active.get(ext.id).copied();
                let mut v = json!({
                    "id": ext.id,
                    "name": ext.name,
                    "description": ext.description,
                    "formats": ext.formats.iter().map(|f| json!({"name": f.name, "mime": f.mime})).collect::<Vec<_>>(),
                    "experimental": ext.experimental,
                });
                status_fields(&mut v, s, declared, granted_at.get(ext.id));
                v
            })
            .collect();
        for (id, req) in active.iter().filter(|(id, _)| find(id).is_none()) {
            let mut v = json!({
                "id": id, "name": Value::Null, "description": Value::Null,
                "formats": [], "experimental": false,
            });
            status_fields(&mut v, snap.standing(app, id), Some(*req), None);
            items.push(v);
        }
        json!({"extensions": items, "unsatisfied": snap.unsatisfied(app)})
    }
}

/// The per-app status fields shared by the app view and grant responses.
fn status_fields(
    v: &mut Value,
    s: Standing,
    declared: Option<Requirement>,
    granted_at: Option<&String>,
) {
    let effective = declared.is_some() && s.known && s.available && s.enabled && s.granted;
    let state = if !s.known {
        "unknown"
    } else if !s.enabled && (declared.is_some() || s.granted) {
        "disabled"
    } else {
        match declared {
            Some(Requirement::Required) if !s.available => "required_unavailable",
            Some(Requirement::Required) if !s.granted => "required_not_granted",
            Some(Requirement::Required) => "required_granted",
            Some(Requirement::Optional) if !s.available => "optional_unavailable",
            Some(Requirement::Optional) if s.granted => "optional_granted",
            Some(Requirement::Optional) => "optional_not_granted",
            None if s.granted => "granted_not_declared",
            None => "not_declared",
        }
    };
    v["available"] = json!(s.available);
    v["enabled"] = json!(s.enabled);
    v["granted"] = json!(s.granted);
    v["granted_at"] = json!(granted_at);
    v["declared"] = json!(declared.map(Requirement::as_str));
    v["effective"] = json!(effective);
    v["state"] = json!(state);
}

fn unknown_extension(id: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "extension_not_found",
        "no such extension in this host's catalogue",
    )
    .details(json!({"extension": id}))
}

/// `GET /api/v1/extensions` (host).
pub async fn list(State(p): State<Arc<Platform>>) -> Result<Response, ApiError> {
    let snap = p.extension_snapshot().await?;
    let list: Vec<Value> = CATALOGUE
        .iter()
        .map(|ext| {
            let granted: Vec<&String> = snap
                .grants
                .iter()
                .filter(|(_, e)| e == ext.id)
                .map(|(app, _)| app)
                .collect();
            let declaring: Vec<Value> = snap
                .active
                .iter()
                .filter_map(|(app, d)| {
                    d.get(ext.id)
                        .map(|r| json!({"app": app, "requirement": r.as_str(), "granted": snap.granted(app, ext.id)}))
                })
                .collect();
            let mut v = ext.describe();
            v["available"] = json!(snap.available.get(ext.id).copied().unwrap_or(false));
            v["enabled"] = json!(snap.enabled(ext.id));
            v["granted_apps"] = json!(granted);
            v["declaring_apps"] = json!(declaring);
            v
        })
        .collect();
    Ok(Json(json!({"extensions": list})).into_response())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnablementReq {
    enabled: bool,
    /// Required to disable an extension that running releases require.
    #[serde(default)]
    confirm: bool,
}

/// `PATCH /api/v1/extensions/{extension}` (host): switch an extension on or off for the host.
pub async fn set_enabled(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    crate::api::JsonBody(req): crate::api::JsonBody<EnablementReq>,
) -> Result<Response, ApiError> {
    let ext = find(&id).ok_or_else(|| unknown_extension(&id))?;
    let snap = p.extension_snapshot().await?;
    let affected = snap.requiring(ext.id);
    let was = snap.enabled(ext.id);
    if !req.enabled && was && !affected.is_empty() && !req.confirm {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "extension_in_use",
            "active releases require this extension; resend with confirm: true to disable it anyway (those apps keep running and their calls are refused)",
        )
        .details(json!({"extension": ext.id, "apps": affected})));
    }
    let enabled = req.enabled;
    p.db.run(move |c| db::set_extension_enabled(c, ext.id, enabled))
        .await?;
    if was != enabled {
        let word = if enabled { "enabled" } else { "disabled" };
        eprintln!("extensions: {} {word} by the host", ext.id);
        // Recorded in the log of every app that declares or holds it.
        let mut apps: BTreeSet<String> = snap
            .active
            .iter()
            .filter(|(_, d)| d.contains_key(ext.id))
            .map(|(a, _)| a.clone())
            .collect();
        apps.extend(
            snap.grants
                .iter()
                .filter(|(_, e)| e == ext.id)
                .map(|(a, _)| a.clone()),
        );
        for app in apps {
            p.extensions.logs.lifecycle(
                &app,
                if enabled { Level::Info } else { Level::Warn },
                format!("Extension {word} on this host"),
                json!({"extension": ext.id, "enabled": enabled}),
            );
        }
    }
    Ok(Json(json!({
        "id": ext.id,
        "enabled": enabled,
        "affected_apps": if enabled { Vec::new() } else { affected },
    }))
    .into_response())
}

/// `GET /api/v1/apps/{id}/extensions` (host, or an app key with a release view permission).
pub async fn app_view(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    p.app_row(&id).await?;
    let snap = p.extension_snapshot().await?;
    let idc = id.clone();
    let granted_at = p.db.run(move |c| db::extension_grants(c, &idc)).await?;
    Ok(Json(p.app_extensions_json(&snap, &id, &granted_at)).into_response())
}

/// `PUT /api/v1/apps/{id}/extensions/{extension}` (host): grant.
pub async fn grant(
    State(p): State<Arc<Platform>>,
    Path((id, ext_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    change_grant(p, id, ext_id, true).await
}

/// `DELETE /api/v1/apps/{id}/extensions/{extension}` (host): revoke.
pub async fn revoke(
    State(p): State<Arc<Platform>>,
    Path((id, ext_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    change_grant(p, id, ext_id, false).await
}

/// Grant changes hold the app's operation lock, so they never interleave with a promotion that
/// is evaluating or committing this app's grants. Revocation applies to the next call.
async fn change_grant(
    p: Arc<Platform>,
    id: String,
    ext_id: String,
    grant: bool,
) -> Result<Response, ApiError> {
    let app = p.app_row(&id).await?;
    // A revocation is accepted for any stored ID (cleanup); a grant only for a registered one.
    let ext = find(&ext_id);
    if grant && ext.is_none() || !crate::extensions::valid_id(&ext_id) {
        return Err(unknown_extension(&ext_id));
    }
    let rt = p.runtime_for(&app.id, app.port);
    let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
        return Err(p.busy(&id).await);
    };
    let (idc, e) = (id.clone(), ext_id.clone());
    let changed =
        p.db.run(move |c| {
            if db::get_app(c, &idc)?.is_none_or(|a| a.lifecycle == "deleting") {
                return Ok(None);
            }
            if grant {
                db::grant_extension(c, &idc, &e).map(Some)
            } else {
                db::revoke_extension(c, &idc, &e).map(Some)
            }
        })
        .await?
        .ok_or_else(ApiError::app_not_found)?;
    if changed {
        p.extensions.logs.lifecycle(
            &id,
            Level::Info,
            if grant {
                "Extension granted"
            } else {
                "Extension revoked"
            }
            .into(),
            json!({"extension": ext_id}),
        );
    }
    let snap = p.extension_snapshot().await?;
    let idc = id.clone();
    let granted_at = p.db.run(move |c| db::extension_grants(c, &idc)).await?;
    let view = p.app_extensions_json(&snap, &id, &granted_at);
    let item = view["extensions"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["id"] == ext_id.as_str()).cloned())
        .unwrap_or_else(|| json!({"id": ext_id, "granted": false}));
    Ok(
        Json(json!({"changed": changed, "extension": item, "unsatisfied": view["unsatisfied"]}))
            .into_response(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_states_cover_every_combination_the_ui_distinguishes() {
        let st = |known, available, enabled, granted, declared| {
            let mut v = json!({});
            status_fields(
                &mut v,
                Standing {
                    known,
                    available,
                    enabled,
                    granted,
                },
                declared,
                None,
            );
            v["state"].as_str().unwrap().to_string()
        };
        use Requirement::*;
        assert_eq!(
            st(true, true, true, true, Some(Required)),
            "required_granted"
        );
        assert_eq!(
            st(true, false, true, true, Some(Required)),
            "required_unavailable"
        );
        assert_eq!(
            st(true, true, true, false, Some(Required)),
            "required_not_granted"
        );
        assert_eq!(
            st(true, true, true, true, Some(Optional)),
            "optional_granted"
        );
        assert_eq!(
            st(true, true, true, false, Some(Optional)),
            "optional_not_granted"
        );
        assert_eq!(st(true, true, true, true, None), "granted_not_declared");
        assert_eq!(st(true, true, false, true, Some(Required)), "disabled");
        assert_eq!(st(true, true, false, false, None), "not_declared");
        assert_eq!(st(false, false, true, false, Some(Optional)), "unknown");
    }

    #[test]
    fn snapshots_report_degraded_apps_and_dependants() {
        let mut snap = Snapshot::default();
        snap.available.insert("pdfium", true);
        snap.active.insert(
            "alpha".into(),
            BTreeMap::from([("pdfium".to_string(), Requirement::Required)]),
        );
        snap.active.insert(
            "beta".into(),
            BTreeMap::from([("pdfium".to_string(), Requirement::Optional)]),
        );
        assert_eq!(snap.unsatisfied("alpha"), ["pdfium"]);
        snap.grants.insert(("alpha".into(), "pdfium".into()));
        assert!(snap.unsatisfied("alpha").is_empty());
        assert_eq!(snap.requiring("pdfium"), ["alpha"]);
        snap.enabled.insert("pdfium".into(), false);
        assert_eq!(snap.unsatisfied("alpha"), ["pdfium"]);
        assert!(snap.unsatisfied("beta").is_empty());
    }
}
