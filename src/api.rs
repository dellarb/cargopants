//! The management API (`/api/v1/*` plus discovery). Every route is registered through
//! `Routes::add` with its scopes, and the scope check runs centrally in one middleware
//! before any handler (D5, I2): a route without declared scopes cannot exist.

use crate::{
    crypto, db,
    error::ApiError,
    keys::{self, AppPermission, AppPermissions},
    naming::{
        CSRF_HEADER, INFO_PATH, NOTES_HEADER, OPENAPI_PATH, PRODUCT_NAME, RESERVED_VAR_PREFIX,
        SKILL_PATH, SKILL_REFERENCE_PATH,
    },
    platform::*,
    sessions, validate,
};
use axum::{
    Extension, Json, Router,
    body::to_bytes,
    extract::{FromRequest, Path, Query, RawPathParams, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, delete, get, patch, post, put},
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Anonymous,
    Host,
    App,
}
use Scope::{Anonymous, App, Host};

#[derive(Clone, Debug)]
pub enum Caller {
    Anonymous,
    Host {
        key_id: String,
        expires_at: Option<String>,
        /// Set when the caller authenticated with a dashboard session cookie (D10).
        session: Option<SessionAuth>,
    },
    App {
        key_id: String,
        app: String,
        permissions: u8,
        expires_at: Option<String>,
    },
    /// D60: one credential with an explicit app set, each app carrying its own permission
    /// bits. Only the addressed app's entry counts, so duties never add up across apps.
    Apps {
        key_id: String,
        scopes: Vec<db::KeyAppScope>,
        /// D64: whether this key may create or delete apps, loaded with the scope list.
        management: db::KeyAppManagement,
        expires_at: Option<String>,
    },
}

impl Caller {
    pub fn key_id(&self) -> Option<&str> {
        match self {
            Caller::Host { key_id, .. }
            | Caller::App { key_id, .. }
            | Caller::Apps { key_id, .. } => Some(key_id),
            Caller::Anonymous => None,
        }
    }

    /// The permission bits this caller holds for one app, or `None` when the app is not in
    /// its scope (D60: fail closed, never the union of several entries). A found entry with
    /// no bits is `Some(0)`: addressed but not permitted.
    fn permission_for(&self, app: &str) -> Option<u8> {
        match self {
            Caller::App {
                app: bound,
                permissions,
                ..
            } if bound == app => Some(*permissions),
            Caller::Apps { scopes, .. } => {
                scopes.iter().find(|s| s.app == app).map(|s| s.permissions)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SessionAuth {
    pub id: String,
    pub csrf_token: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteInfo {
    pub method: &'static str,
    pub path: &'static str,
    pub scopes: Vec<Scope>,
    pub app_permission: Option<AppPermission>,
    /// D85: a second permission that also opens a read route (Upload Releases reads what
    /// Deploy reads on the release views); never required in addition.
    pub also_permission: Option<AppPermission>,
    /// D64: a route an app-set key reaches through an app-management duty instead of a
    /// per-app permission.
    pub capability: Option<AppCapability>,
    /// D92: the route is served to app keys for the host's own hostnames only (the
    /// generated name and the host's app base); every other name is refused at the route.
    pub host_only_names: bool,
}

/// D64: the two app-management duties of an app-set key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppCapability {
    CreateApps,
    DeleteApps,
}

#[derive(Clone)]
struct AuthState {
    p: Arc<Platform>,
    scopes: &'static [Scope],
    app_permission: Option<AppPermission>,
    also_permission: Option<AppPermission>,
    capability: Option<AppCapability>,
    host_only_names: bool,
}

struct Routes {
    p: Arc<Platform>,
    router: Router,
    table: Vec<RouteInfo>,
}
impl Routes {
    fn add(
        &mut self,
        method: &'static str,
        path: &'static str,
        scopes: &'static [Scope],
        handler: MethodRouter,
    ) {
        let permission = (scopes.contains(&App) && path != INFO_PATH && path != "/api/v1/apps")
            .then_some(AppPermission::Deploy);
        self.add_permission(
            method,
            path,
            scopes,
            (permission, None),
            None,
            false,
            handler,
        );
    }

    /// D92: the D51 hostname operations open to Deploy on the addressed app, for names
    /// outside the host's generated/app-base range only (checked by the handler).
    fn add_hostname_op(&mut self, method: &'static str, path: &'static str, handler: MethodRouter) {
        self.add_permission(
            method,
            path,
            &[Host, App],
            (Some(AppPermission::Deploy), None),
            None,
            true,
            handler,
        );
    }

    /// D85: a release route with its own permission (`also` opens it too, for read views).
    fn add_release(
        &mut self,
        method: &'static str,
        path: &'static str,
        permission: AppPermission,
        also: Option<AppPermission>,
        handler: MethodRouter,
    ) {
        self.add_permission(
            method,
            path,
            &[Host, App],
            (Some(permission), also),
            None,
            false,
            handler,
        );
    }

    /// D64: a route open to app-set keys through an app-management duty (checked by the
    /// handler against the stored duty), not through a per-app permission.
    fn add_capability(
        &mut self,
        method: &'static str,
        path: &'static str,
        capability: AppCapability,
        handler: MethodRouter,
    ) {
        self.add_permission(
            method,
            path,
            &[Host, App],
            (None, None),
            Some(capability),
            false,
            handler,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn add_permission(
        &mut self,
        method: &'static str,
        path: &'static str,
        scopes: &'static [Scope],
        // D85: the route's permission and the one other permission that also opens it.
        (app_permission, also_permission): (Option<AppPermission>, Option<AppPermission>),
        capability: Option<AppCapability>,
        host_only_names: bool,
        handler: MethodRouter,
    ) {
        let st = AuthState {
            p: self.p.clone(),
            scopes,
            app_permission,
            also_permission,
            capability,
            host_only_names,
        };
        let guarded = handler.layer(middleware::from_fn_with_state(st, auth));
        self.router = std::mem::take(&mut self.router).route(path, guarded);
        self.table.push(RouteInfo {
            method,
            path,
            scopes: scopes.to_vec(),
            app_permission,
            also_permission,
            capability,
            host_only_names,
        });
    }
}

/// The management router and the table of what it serves (compared with the contract in tests).
pub fn router(p: Arc<Platform>) -> (Router, Vec<RouteInfo>) {
    let mut r = Routes {
        p: p.clone(),
        router: Router::new(),
        table: Vec::new(),
    };
    r.add(
        "GET",
        INFO_PATH,
        &[Anonymous, Host, App],
        get(info).with_state(p.clone()),
    );
    r.add(
        "GET",
        OPENAPI_PATH,
        &[Anonymous],
        get(openapi).with_state(p.clone()),
    );
    r.add(
        "GET",
        SKILL_PATH,
        &[Anonymous],
        get(skill).with_state(p.clone()),
    );
    r.add(
        "GET",
        SKILL_REFERENCE_PATH,
        &[Anonymous],
        get(skill_reference).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/sessions",
        &[Anonymous],
        post(create_session).with_state(p.clone()),
    );
    r.add(
        "DELETE",
        "/api/v1/sessions/current",
        &[Host],
        delete(delete_session).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/host/settings",
        &[Host],
        get(get_host_settings).with_state(p.clone()),
    );
    r.add(
        "PATCH",
        "/api/v1/host/settings",
        &[Host],
        patch(patch_host_settings).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/host/notifications",
        &[Host],
        get(get_notifications).with_state(p.clone()),
    );
    r.add(
        "PATCH",
        "/api/v1/host/notifications",
        &[Host],
        patch(patch_notifications).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/host/notifications/test",
        &[Host],
        post(test_notification).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/host/mail",
        &[Host],
        get(get_host_mail).with_state(p.clone()),
    );
    r.add(
        "PATCH",
        "/api/v1/host/mail",
        &[Host],
        patch(patch_host_mail).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/host/mail/test",
        &[Host],
        post(test_host_mail).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/apps/{id}/mail",
        &[Host],
        get(get_app_mail).with_state(p.clone()),
    );
    r.add(
        "PUT",
        "/api/v1/apps/{id}/mail",
        &[Host],
        put(put_app_mail).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/host/logs",
        &[Host],
        get(get_host_logs).with_state(p.clone()),
    );
    r.add(
        "DELETE",
        "/api/v1/host/logs",
        &[Host],
        delete(clear_host_logs).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/host/status",
        &[Host],
        get(host_status).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/keys",
        &[Host],
        get(list_keys).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/keys",
        &[Host],
        post(create_key).with_state(p.clone()),
    );
    // D159: redeem a one-time claim code; the handler reads the code itself.
    r.add(
        "POST",
        "/api/v1/keys/claim",
        &[Anonymous],
        post(claim_key).with_state(p.clone()),
    );
    r.add(
        "DELETE",
        "/api/v1/keys/{key_id}",
        &[Host],
        delete(revoke_key).with_state(p.clone()),
    );
    // D67: change a live key's settings in place; the credential itself never changes.
    r.add(
        "PATCH",
        "/api/v1/keys/{key_id}",
        &[Host],
        patch(update_key).with_state(p.clone()),
    );
    // D65: the same URL, a different operation (rotate the credential in place).
    r.add(
        "POST",
        "/api/v1/keys/{key_id}/rotate",
        &[Host],
        post(rotate_key).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/apps",
        &[Host, App],
        get(list_apps).with_state(p.clone()),
    );
    r.add_capability(
        "POST",
        "/api/v1/apps",
        AppCapability::CreateApps,
        post(create_app).with_state(p.clone()),
    );
    r.add_release(
        "GET",
        "/api/v1/apps/{id}",
        AppPermission::Deploy,
        Some(AppPermission::UploadReleases),
        get(get_app).with_state(p.clone()),
    );
    r.add_capability(
        "DELETE",
        "/api/v1/apps/{id}",
        AppCapability::DeleteApps,
        delete(delete_app).with_state(p.clone()),
    );
    r.add_hostname_op(
        "POST",
        "/api/v1/apps/{id}/hostnames",
        post(add_hostname).with_state(p.clone()),
    );
    r.add_hostname_op(
        "DELETE",
        "/api/v1/apps/{id}/hostnames/{hostname}",
        delete(remove_hostname).with_state(p.clone()),
    );
    r.add_hostname_op(
        "PUT",
        "/api/v1/apps/{id}/primary-hostname",
        put(set_primary_hostname).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/apps/{id}/restart",
        &[Host, App],
        post(restart_app).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/apps/{id}/preview",
        &[Host],
        post(crate::preview::start).with_state(p.clone()),
    );
    r.add(
        "DELETE",
        "/api/v1/apps/{id}/preview",
        &[Host],
        delete(crate::preview::stop).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/apps/{id}/start",
        &[Host, App],
        post(start_app).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/apps/{id}/stop",
        &[Host, App],
        post(stop_app).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/apps/{id}/enable",
        &[Host, App],
        post(enable_app).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/apps/{id}/disable",
        &[Host, App],
        post(disable_app).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/apps/{id}/logs",
        &[Host, App],
        get(get_logs).with_state(p.clone()),
    );
    r.add(
        "DELETE",
        "/api/v1/apps/{id}/logs",
        &[Host, App],
        delete(clear_logs).with_state(p.clone()),
    );
    // D74: PocketBase's own log table, host-only and read-only.
    r.add(
        "GET",
        "/api/v1/apps/{id}/pocketbase-logs",
        &[Host],
        get(pocketbase_logs).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/apps/{id}/variables",
        &[Host, App],
        get(list_variables).with_state(p.clone()),
    );
    r.add(
        "PATCH",
        "/api/v1/apps/{id}/variables",
        &[Host, App],
        patch(patch_variables).with_state(p.clone()),
    );
    r.add_release(
        "GET",
        "/api/v1/apps/{id}/releases",
        AppPermission::Deploy,
        Some(AppPermission::UploadReleases),
        get(list_releases).with_state(p.clone()),
    );
    // D85: upload needs Upload Releases alone; Deploy no longer implies it on a new key.
    r.add_release(
        "POST",
        "/api/v1/apps/{id}/releases",
        AppPermission::UploadReleases,
        None,
        post(upload_release).with_state(p.clone()),
    );
    // D143: reading the code back needs either permission that can already write it.
    r.add_release(
        "GET",
        "/api/v1/apps/{id}/releases/{version}/download",
        AppPermission::Deploy,
        Some(AppPermission::UploadReleases),
        get(download_release).with_state(p.clone()),
    );
    r.add(
        "DELETE",
        "/api/v1/apps/{id}/releases/{version}",
        &[Host, App],
        delete(delete_release).with_state(p.clone()),
    );
    r.add_release(
        "GET",
        "/api/v1/apps/{id}/active",
        AppPermission::Deploy,
        Some(AppPermission::UploadReleases),
        get(get_active).with_state(p.clone()),
    );
    r.add(
        "PUT",
        "/api/v1/apps/{id}/active",
        &[Host, App],
        put(activate).with_state(p.clone()),
    );
    // D127: all backup and restore operations require host authority.
    r.add(
        "GET",
        "/api/v1/backups",
        &[Host],
        get(crate::backup::history).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/backup-schedules",
        &[Host],
        get(crate::backup::list_schedules).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/backup-schedules/preview",
        &[Host],
        get(crate::backup::preview_schedule).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/backup-schedules",
        &[Host],
        post(crate::backup::create_schedule).with_state(p.clone()),
    );
    r.add(
        "PATCH",
        "/api/v1/backup-schedules/{schedule}",
        &[Host],
        patch(crate::backup::patch_schedule).with_state(p.clone()),
    );
    r.add(
        "DELETE",
        "/api/v1/backup-schedules/{schedule}",
        &[Host],
        delete(crate::backup::delete_schedule).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/backup-schedules/{schedule}/run",
        &[Host],
        post(crate::backup::run_schedule_now).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/backup-destination",
        &[Host],
        get(crate::backup::restic::get).with_state(p.clone()),
    );
    r.add(
        "PATCH",
        "/api/v1/backup-destination",
        &[Host],
        patch(crate::backup::restic::patch).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/backup-snapshots",
        &[Host],
        get(crate::backup::restic::list).with_state(p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/backup-snapshots/{backup}/import",
        &[Host],
        post(crate::backup::restic::recover).with_state(p.clone()),
    );
    r.add(
        "GET",
        "/api/v1/backup-deploy",
        &[Host],
        get(crate::backup::get_deploy).with_state(p.clone()),
    );
    r.add(
        "PATCH",
        "/api/v1/backup-deploy",
        &[Host],
        patch(crate::backup::patch_deploy).with_state(p.clone()),
    );
    for (method, path, handler) in [
        (
            "GET",
            "/api/v1/apps/{id}/backups",
            get(crate::backup::view).with_state(p.clone()),
        ),
        (
            "POST",
            "/api/v1/apps/{id}/backups",
            post(crate::backup::create).with_state(p.clone()),
        ),
        (
            "POST",
            "/api/v1/apps/{id}/backups/import",
            post(crate::backup::import).with_state(p.clone()),
        ),
        (
            "PATCH",
            "/api/v1/apps/{id}/backups/{backup}",
            patch(crate::backup::patch_notes).with_state(p.clone()),
        ),
        (
            "GET",
            "/api/v1/apps/{id}/backups/{backup}/download",
            get(crate::backup::download).with_state(p.clone()),
        ),
        (
            "DELETE",
            "/api/v1/apps/{id}/backups/{backup}",
            delete(crate::backup::delete).with_state(p.clone()),
        ),
        (
            "POST",
            "/api/v1/apps/{id}/restores",
            post(crate::backup::restore).with_state(p.clone()),
        ),
    ] {
        r.add(method, path, &[Host], handler);
    }
    r.add_capability(
        "POST",
        "/api/v1/imports",
        AppCapability::CreateApps,
        post(crate::portability::import).with_state(p),
    );
    // D136: Deploy on the addressed app also upgrades its runtime.
    r.add(
        "POST",
        "/api/v1/apps/{id}/runtime-upgrade",
        &[Host, App],
        post(crate::backup::runtime_upgrade).with_state(r.p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/apps/{id}/superusers",
        &[Host],
        post(create_superuser).with_state(r.p.clone()),
    );
    r.add(
        "POST",
        "/api/v1/apps/{id}/admin-access",
        &[Host],
        post(mint_admin_access).with_state(r.p.clone()),
    );
    r.add(
        "PUT",
        "/api/v1/apps/{id}/managed-access",
        &[Host],
        put(put_managed_access).with_state(r.p.clone()),
    );
    r.add(
        "PUT",
        "/api/v1/apps/{id}/custom-runtime",
        &[Host],
        put(put_custom_runtime).with_state(r.p.clone()),
    );
    use crate::delegated;
    r.add(
        "POST",
        "/api/v1/apps/{id}/pocketbase/identity/rotate",
        &[Host],
        post(delegated::rotate).with_state(r.p.clone()),
    );
    for (method, path, filter, target) in [
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/collections",
            axum::routing::MethodFilter::GET,
            delegated::Target::Collections,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/records/{collection}",
            axum::routing::MethodFilter::GET,
            delegated::Target::Records,
        ),
        (
            "POST",
            "/api/v1/apps/{id}/pocketbase/records/{collection}",
            axum::routing::MethodFilter::POST,
            delegated::Target::Records,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/records/{collection}/{record}",
            axum::routing::MethodFilter::GET,
            delegated::Target::Records,
        ),
        (
            "PATCH",
            "/api/v1/apps/{id}/pocketbase/records/{collection}/{record}",
            axum::routing::MethodFilter::PATCH,
            delegated::Target::Records,
        ),
        (
            "DELETE",
            "/api/v1/apps/{id}/pocketbase/records/{collection}/{record}",
            axum::routing::MethodFilter::DELETE,
            delegated::Target::Records,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/users",
            axum::routing::MethodFilter::GET,
            delegated::Target::Users,
        ),
        (
            "POST",
            "/api/v1/apps/{id}/pocketbase/users",
            axum::routing::MethodFilter::POST,
            delegated::Target::Users,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/users/{record}",
            axum::routing::MethodFilter::GET,
            delegated::Target::Users,
        ),
        (
            "PATCH",
            "/api/v1/apps/{id}/pocketbase/users/{record}",
            axum::routing::MethodFilter::PATCH,
            delegated::Target::Users,
        ),
        (
            "DELETE",
            "/api/v1/apps/{id}/pocketbase/users/{record}",
            axum::routing::MethodFilter::DELETE,
            delegated::Target::Users,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/accounts",
            axum::routing::MethodFilter::GET,
            delegated::Target::AccountCollections,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/accounts/{collection}",
            axum::routing::MethodFilter::GET,
            delegated::Target::Accounts,
        ),
        (
            "POST",
            "/api/v1/apps/{id}/pocketbase/accounts/{collection}",
            axum::routing::MethodFilter::POST,
            delegated::Target::Accounts,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/accounts/{collection}/{record}",
            axum::routing::MethodFilter::GET,
            delegated::Target::Accounts,
        ),
        (
            "PATCH",
            "/api/v1/apps/{id}/pocketbase/accounts/{collection}/{record}",
            axum::routing::MethodFilter::PATCH,
            delegated::Target::Accounts,
        ),
        (
            "DELETE",
            "/api/v1/apps/{id}/pocketbase/accounts/{collection}/{record}",
            axum::routing::MethodFilter::DELETE,
            delegated::Target::Accounts,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/superusers",
            axum::routing::MethodFilter::GET,
            delegated::Target::Superusers,
        ),
        (
            "POST",
            "/api/v1/apps/{id}/pocketbase/superusers",
            axum::routing::MethodFilter::POST,
            delegated::Target::Superusers,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/superusers/{record}",
            axum::routing::MethodFilter::GET,
            delegated::Target::Superusers,
        ),
        (
            "PATCH",
            "/api/v1/apps/{id}/pocketbase/superusers/{record}",
            axum::routing::MethodFilter::PATCH,
            delegated::Target::Superusers,
        ),
        (
            "DELETE",
            "/api/v1/apps/{id}/pocketbase/superusers/{record}",
            axum::routing::MethodFilter::DELETE,
            delegated::Target::Superusers,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/settings",
            axum::routing::MethodFilter::GET,
            delegated::Target::Settings,
        ),
        (
            "PATCH",
            "/api/v1/apps/{id}/pocketbase/settings",
            axum::routing::MethodFilter::PATCH,
            delegated::Target::Settings,
        ),
    ] {
        let data = matches!(
            target,
            delegated::Target::Collections | delegated::Target::Records
        );
        r.add_permission(
            method,
            path,
            if data { &[Host, App] } else { &[Host] },
            (data.then_some(AppPermission::DataAccess), None),
            None,
            false,
            axum::routing::on(filter, delegated::handle)
                .layer(Extension(target))
                .with_state(r.p.clone()),
        );
    }
    // Static dashboard documents (not API operations, so not in the route table):
    // attached here so the management router's JSON fallback still applies to
    // everything else, and app hostnames never reach them (host dispatch).
    let router = crate::dashboard::attach(r.router)
        .fallback(|| async {
            ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
        })
        .layer(middleware::map_response(json_405));
    (router, r.table)
}

/// axum answers an unsupported method with an empty 405; keep the single error shape.
async fn json_405(resp: Response) -> Response {
    if resp.status() == StatusCode::METHOD_NOT_ALLOWED
        && !resp.headers().contains_key(header::CONTENT_TYPE)
    {
        let allow = resp.headers().get(header::ALLOW).cloned();
        let mut out = ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "method not allowed for this endpoint",
        )
        .into_response();
        if let Some(a) = allow {
            out.headers_mut().insert(header::ALLOW, a);
        }
        return out;
    }
    resp
}

// ---------------------------------------------------------------- authentication

async fn auth(
    State(st): State<AuthState>,
    params: RawPathParams,
    mut req: Request,
    next: Next,
) -> Response {
    let passive = req.method() == Method::GET
        && req.uri().path() == "/api/v1/apps"
        && req
            .headers()
            .get("x-session-activity")
            .is_some_and(|v| v == "passive");
    match authorize(&st, &params, req.method(), req.headers(), passive).await {
        Ok(caller) => {
            req.extensions_mut().insert(caller);
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

async fn authorize(
    st: &AuthState,
    params: &RawPathParams,
    method: &Method,
    headers: &HeaderMap,
    passive: bool,
) -> Result<Caller, ApiError> {
    let p = &st.p;
    let allows = |s: Scope| st.scopes.contains(&s);
    // Static documents ignore credentials entirely.
    if st.scopes == [Anonymous] {
        return Ok(Caller::Anonymous);
    }
    // D10: a bearer key wins and the cookie is then ignored entirely.
    let caller = match headers.get(header::AUTHORIZATION) {
        Some(h) => resolve_key(p, h.to_str().unwrap_or("")).await?,
        None => match sessions::token_from_cookies(headers, p.cfg.cookie_secure) {
            Some(token) => resolve_session(p, &token, method, headers, passive).await?,
            None => Caller::Anonymous,
        },
    };
    if matches!(caller, Caller::Anonymous) && !allows(Anonymous) {
        if !p.bootstrapped.load(std::sync::atomic::Ordering::Acquire) {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "not_bootstrapped",
                "no key has been registered yet; start the platform with the management key variable set",
            ));
        }
        return Err(ApiError::unauthorized(
            "unauthorized",
            "an Authorization: Bearer <key> header or a dashboard session is required",
        ));
    }
    match &caller {
        Caller::Host { .. } if !allows(Host) => return Err(ApiError::forbidden_scope()),
        Caller::App { .. } | Caller::Apps { .. } if !allows(App) => {
            return Err(ApiError::forbidden_scope());
        }
        caller @ (Caller::App { .. } | Caller::Apps { .. }) => {
            if let Some((_, id)) = params.iter().find(|(k, _)| *k == "id") {
                // D60: the addressed app's own entry decides. An app outside the scope is
                // indistinguishable from a missing one (no inventory disclosure).
                let Some(permissions) = caller.permission_for(id) else {
                    return Err(ApiError::app_not_found());
                };
                if st.app_permission.is_some_and(|permission| {
                    permissions & (permission as u8 | st.also_permission.map_or(0, |a| a as u8))
                        == 0
                }) {
                    return Err(ApiError::forbidden_scope());
                }
            }
            // D64: create/delete need the stored duty of an app-set key, checked before the
            // body is read; the handler checks the stored row again when it acts.
            if let Some(capability) = st.capability {
                let held = match caller {
                    Caller::Apps { management, .. } => match capability {
                        AppCapability::CreateApps => management.create,
                        AppCapability::DeleteApps => management.delete,
                    },
                    _ => false,
                };
                if !held {
                    return Err(ApiError::forbidden_scope());
                }
            }
            // D92: the hostname operations reach only names outside the host's own range
            // (the effective app base and its subdomains). A scoped caller asking for one
            // there is refused before the handler runs.
            if st.host_only_names
                && let Some((_, name)) = params.iter().find(|(k, _)| *k == "hostname")
                && crate::validate::normalise_fqdn(name).is_ok_and(|h| p.in_host_range(&h))
            {
                return Err(hostname_host_range());
            }
        }
        _ => {}
    }
    Ok(caller)
}

pub(crate) fn key_error(error: db::KeyError) -> ApiError {
    let (code, message) = match error {
        db::KeyError::Invalid => ("invalid_key", "the key is not valid"),
        db::KeyError::Revoked => ("key_revoked", "the key has been revoked"),
        db::KeyError::Expired => ("key_expired", "the key has expired"),
        db::KeyError::Disabled => ("key_disabled", "the key is disabled"),
        db::KeyError::Forbidden => return ApiError::forbidden_scope(),
    };
    ApiError::unauthorized(code, message)
}

async fn resolve_key(p: &Arc<Platform>, header_value: &str) -> Result<Caller, ApiError> {
    let invalid = || key_error(db::KeyError::Invalid);
    let token = header_value
        .split_once(' ')
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, t)| t.trim())
        .ok_or_else(invalid)?;
    // Generated keys look like `<prefix>_<43 chars>`; the operator-chosen bootstrap key is any
    // 32-256 character string, so only the character set and length are checked here.
    if !keys::plausible_token(token) {
        return Err(invalid());
    }
    let hash = keys::hash(token);
    let row =
        p.db.run(move |c| db::key_by_hash(c, &hash))
            .await?
            .ok_or_else(invalid)?;
    row.check_active().map_err(key_error)?;
    // Coarse last-used tracking: at most one write per minute per key.
    let stale = row
        .last_used_at
        .as_deref()
        .and_then(db::parse_time)
        .is_none_or(|t| db::now() - t >= time::Duration::seconds(60));
    if stale {
        let id = row.id.clone();
        let _ =
            p.db.run(move |c| db::touch_key(c, &id, &db::now_string()))
                .await;
    }
    Ok(match (row.scope_type.as_str(), row.app_id) {
        ("apps", _) => {
            // D60: the explicit set is loaded once per request; an empty set (every app
            // deleted) leaves the key with no authority at all.
            let id = row.id.clone();
            let (scopes, management) =
                p.db.run(move |c| {
                    Ok::<_, rusqlite::Error>((
                        db::key_app_scopes(c, &id)?,
                        db::key_app_management(c, &id)?,
                    ))
                })
                .await?;
            Caller::Apps {
                key_id: row.id,
                scopes,
                management,
                expires_at: row.expires_at,
            }
        }
        ("app", Some(app)) => Caller::App {
            key_id: row.id,
            app,
            permissions: row.app_permissions,
            expires_at: row.expires_at,
        },
        ("host", None) => Caller::Host {
            key_id: row.id,
            expires_at: row.expires_at,
            session: None,
        },
        // The schema's CHECK cannot produce another shape. If one ever appeared it would be
        // refused rather than read as a host key.
        _ => return Err(invalid()),
    })
}

/// 401 for a session that is unknown, expired, idle, or whose key is gone; the stale
/// cookie is cleared in the same response.
fn session_gone(p: &Platform) -> ApiError {
    ApiError::unauthorized(
        "session_expired",
        "the dashboard session has ended; sign in again",
    )
    .header("set-cookie", sessions::clear_cookie(p.cfg.cookie_secure))
}

/// D10: resolve a session cookie to a host caller; cookie-authenticated writes also
/// need the CSRF token and, when an `Origin` is sent, the management origin.
async fn resolve_session(
    p: &Arc<Platform>,
    token: &str,
    method: &Method,
    headers: &HeaderMap,
    passive: bool,
) -> Result<Caller, ApiError> {
    if !sessions::plausible_token(token) {
        return Err(session_gone(p));
    }
    let hash = sessions::hash(token);
    let row =
        p.db.run(move |c| db::session_by_hash(c, &hash))
            .await?
            .ok_or_else(|| session_gone(p))?;
    let now = db::now();
    let expires = db::parse_time(&row.expires_at);
    let last_seen = db::parse_time(&row.last_seen_at);
    let idle = time::Duration::seconds(sessions::IDLE_TIMEOUT_SECONDS);
    let alive = expires.is_some_and(|t| t > now)
        && last_seen.is_some_and(|t| t + idle > now)
        && row.key.scope_type == "host"
        && row.key.check_active().is_ok();
    if !alive {
        let id = row.id.clone();
        p.db.run(move |c| db::delete_session(c, &id)).await?;
        return Err(session_gone(p));
    }
    if !matches!(*method, Method::GET | Method::HEAD) {
        let csrf = sessions::csrf_token(token);
        let sent = headers
            .get(CSRF_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let origin_ok = match headers.get(header::ORIGIN) {
            None => true,
            // D152: the origin must be the dashboard name this request was addressed to.
            Some(o) => o.to_str().is_ok_and(|o| {
                let host = crate::proxy::parse_host(headers)
                    .ok()
                    .filter(|h| p.is_management_host(h))
                    .unwrap_or_else(|| p.cfg.management_host.clone());
                sessions::origin_ok(o, &host, p.cfg.cookie_secure)
            }),
        };
        if !sessions::ct_eq(sent, &csrf) || !origin_ok {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "csrf_failed",
                format!(
                    "a cookie-authenticated change needs the {CSRF_HEADER} header from this session and, if an Origin is sent, the management origin"
                ),
            ));
        }
    }
    let stale = time::Duration::seconds(sessions::TOUCH_INTERVAL_SECONDS);
    if !passive && last_seen.is_some_and(|t| t + stale <= now) {
        let id = row.id.clone();
        p.db.run(move |c| db::touch_session(c, &id, &db::fmt(now)))
            .await?;
    }
    Ok(Caller::Host {
        key_id: row.key.id,
        expires_at: row.key.expires_at,
        session: Some(SessionAuth {
            id: row.id,
            csrf_token: sessions::csrf_token(token),
            expires_at: row.expires_at,
        }),
    })
}

// ---------------------------------------------------------------- request helpers

pub const MAX_JSON_BODY: usize = 1024 * 1024;

pub struct JsonBody<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for JsonBody<T> {
    type Rejection = ApiError;
    async fn from_request(req: Request, _: &S) -> Result<Self, ApiError> {
        let ct = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let media = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if media != "application/json" {
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "send Content-Type: application/json",
            ));
        }
        let body = tokio::time::timeout(
            Duration::from_secs(10),
            to_bytes(req.into_body(), MAX_JSON_BODY),
        )
        .await
        .map_err(|_| ApiError::bad_request("the request body was not received within 10 s"))?
        .map_err(|_| {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "JSON bodies are limited to 1 MiB",
            )
        })?;
        serde_json::from_slice(&body)
            .map(JsonBody)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {}", e.classify_msg())))
    }
}

trait ClassifyMsg {
    fn classify_msg(&self) -> String;
}
impl ClassifyMsg for serde_json::Error {
    /// serde's messages can quote input; keep only the category and position.
    fn classify_msg(&self) -> String {
        use serde_json::error::Category::*;
        let what = match self.classify() {
            Io => "read error",
            Syntax => "syntax error",
            Data => "unexpected or missing field or wrong type",
            Eof => "unexpected end of input",
        };
        format!("{what} at line {} column {}", self.line(), self.column())
    }
}

fn ok(v: Value) -> Response {
    Json(v).into_response()
}

// ---------------------------------------------------------------- discovery

async fn info(State(p): State<Arc<Platform>>, Extension(caller): Extension<Caller>) -> Response {
    let mut v = json!({
        "product": PRODUCT_NAME,
        "api_version": "1",
        "platform_version": env!("CARGO_PKG_VERSION"),
        // D84: the default runtime for a new app, and every supported one.
        "pocketbase_version": crate::runtime::latest(),
        "pocketbase_versions": crate::runtime::supported(),
        // D62: derived from the same catalogue, so it cannot go stale.
        "pocketbase_reference": crate::runtime::reference(crate::runtime::latest()),
        "links": {"openapi": OPENAPI_PATH, "skill": SKILL_PATH},
    });
    // D144: the dashboard shows every time in this zone, for whoever is signed in.
    if !matches!(caller, Caller::Anonymous) {
        v["timezone"] = json!(p.zone().as_ref().and_then(|z| z.iana_name()));
    }
    match caller {
        Caller::Anonymous => {}
        Caller::Host {
            key_id,
            expires_at,
            session,
        } => {
            v["caller"] = json!({"key_id": key_id, "scope": {"type": "host"}, "expires_at": expires_at, "via": "bearer"});
            if let Some(s) = session {
                // The HttpOnly cookie proves the session; this lets a reloaded dashboard
                // recover the CSRF token it can no longer hold in memory.
                v["caller"]["via"] = json!("session");
                v["caller"]["csrf_token"] = json!(s.csrf_token);
                v["caller"]["session_expires_at"] = json!(s.expires_at);
            }
        }
        Caller::App {
            key_id,
            app,
            permissions,
            expires_at,
        } => {
            v["caller"] = json!({"key_id": key_id, "scope": app_key_scope(&app, permissions), "expires_at": expires_at, "via": "bearer"});
            // D61: what this key may actually do, so a legacy key (which stores no
            // `scope.permissions`) can pre-flight without probing for 403s.
            v["caller"]["effective_permissions"] =
                permissions_json(permissions & !AppPermissions::GRANULAR);
        }
        Caller::Apps {
            key_id,
            scopes,
            management,
            expires_at,
        } => {
            v["caller"] = json!({"key_id": key_id, "scope": apps_key_scope(&scopes, &management), "expires_at": expires_at, "via": "bearer"});
            v["caller"]["effective_apps"] = v["caller"]["scope"]["apps"].clone();
        }
    }
    ok(v)
}

async fn openapi(State(p): State<Arc<Platform>>) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        p.openapi.clone(),
    )
        .into_response()
}

async fn skill(State(p): State<Arc<Platform>>) -> Response {
    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        p.skill.clone(),
    )
        .into_response()
}

async fn skill_reference(State(p): State<Arc<Platform>>) -> Response {
    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        p.skill_reference.clone(),
    )
        .into_response()
}

// ---------------------------------------------------------------- host settings

/// D150, D151: the read-only fields come from the process configuration, not the database.
fn settings_json(s: &db::HostSettings, custom_gate: bool, cfg: &crate::config::Config) -> Value {
    json!({
        "custom_runtimes_available": custom_gate,
        "allow_custom_runtimes": custom_gate && s.allow_custom_runtimes,
        "management_host": cfg.management_host,
        "management_host_defaulted": cfg.management_host_defaulted,
        "base_domain_supplied": cfg.base_domain.is_some(),
        "app_base": db::effective_base(s.base_domain.as_deref(), &cfg.management_host),
        "application_defaults": {
            "egress": s.application_defaults.egress,
            "lan_egress": s.application_defaults.lan_egress,
            "admin_ui": s.application_defaults.admin_ui,
            "managed_access": s.application_defaults.managed_access,
            "mode": s.application_defaults.mode,
            "idle_timeout": s.application_defaults.idle_timeout,
            "exec_timeout": s.application_defaults.exec_timeout,
            "storage_allowance": s.application_defaults.storage_allowance,
            "memory_limit": s.application_defaults.memory_limit,
        },
        "base_domain": s.base_domain,
        "max_active_workers": s.max_active_workers,
        "storage_floor_bytes": s.storage_floor_bytes,
        "request_body_max_bytes": s.request_body_max_bytes,
        "log_max_bytes": s.log_max_bytes,
        "log_max_age_days": s.log_max_age_days,
        "scheduled_jobs_may_sleep": s.scheduled_jobs_may_sleep,
        "timezone": s.timezone,
        "unknown_app_redirect_url": s.unknown_app_redirect_url,
        "unknown_host_redirect_url": s.unknown_host_redirect_url,
    })
}

/// D152: a signed-in dashboard (session cookie, not a bearer key) read at a private IPv4
/// address makes that address the temporary app base. The browser's `Host` is its
/// `window.location.hostname`; nothing else (no body, no forwarded header) is read.
async fn get_host_settings(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let s = p.db.run(|c| db::host_settings(c)).await?;
    let session = caller.key_id().is_some() && !headers.contains_key(header::AUTHORIZATION);
    let seen = crate::proxy::parse_host(&headers)
        .ok()
        .and_then(|h| crate::config::private_ipv4(&h))
        .map(crate::config::lan_base);
    let policy = p.unknown_hosts.read().expect("unknown hosts").clone();
    if session
        && policy.automatic
        && let Some(base) = seen
        && policy.lan_base.as_ref() != Some(&base)
    {
        p.db.run(move |c| db::set_lan_base(c, &base)).await?;
        p.reload_routes().await?;
    }
    let lan_base = p
        .unknown_hosts
        .read()
        .expect("unknown hosts")
        .lan_base
        .clone();
    let mut body = settings_json(&s, p.custom_gate(), &p.cfg);
    body["lan_base"] = json!(lan_base);
    Ok(ok(body))
}

async fn patch_host_settings(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> Result<Response, ApiError> {
    if body.is_empty() {
        return Err(ApiError::bad_request("at least one setting is required"));
    }
    let changed: Vec<String> = body.keys().cloned().collect();
    let by = caller.key_id().map(str::to_string);
    let mut patch = db::SettingsPatch {
        application_defaults: None,
        base_domain: None,
        max_active_workers: None,
        storage_floor_bytes: None,
        request_body_max_bytes: None,
        log_max_bytes: None,
        log_max_age_days: None,
        scheduled_jobs_may_sleep: None,
        allow_custom_runtimes: None,
        timezone: None,
        unknown_app_redirect_url: None,
        unknown_host_redirect_url: None,
    };
    let bounded = |k: &str, v: &Value, lo: u64, hi: u64| -> Result<u64, ApiError> {
        let n = v
            .as_u64()
            .ok_or_else(|| ApiError::bad_request(format!("{k} must be a non-negative integer")))?;
        if !(lo..=hi).contains(&n) {
            return Err(
                ApiError::validation(format!("{k} must be between {lo} and {hi}"))
                    .details(json!({"field": k})),
            );
        }
        Ok(n)
    };
    for (k, v) in &body {
        match k.as_str() {
            "application_defaults" => {
                let obj = v.as_object().ok_or_else(|| {
                    ApiError::bad_request("application_defaults must be an object")
                })?;
                let mut d =
                    p.db.run(|c| Ok::<_, ApiError>(db::host_settings(c)?.application_defaults))
                        .await?;
                for (field, value) in obj {
                    match field.as_str() {
                        "egress" => {
                            d.egress = value
                                .as_bool()
                                .ok_or_else(|| ApiError::bad_request("egress must be boolean"))?
                        }
                        "lan_egress" => {
                            d.lan_egress = value.as_bool().ok_or_else(|| {
                                ApiError::bad_request("lan_egress must be boolean")
                            })?
                        }
                        "admin_ui" => {
                            d.admin_ui = value
                                .as_bool()
                                .ok_or_else(|| ApiError::bad_request("admin_ui must be boolean"))?
                        }
                        "managed_access" => {
                            d.managed_access = value.as_bool().ok_or_else(|| {
                                ApiError::bad_request("managed_access must be boolean")
                            })?
                        }
                        "mode" => {
                            let x = value
                                .as_str()
                                .ok_or_else(|| ApiError::bad_request("mode must be a string"))?;
                            if Mode::parse(x).is_none() {
                                return Err(ApiError::validation(
                                    "mode must be on-demand, always-on or disabled",
                                ));
                            }
                            d.mode = x.into();
                        }
                        "idle_timeout" => d.idle_timeout = bounded(field, value, 1, 86400)?,
                        "exec_timeout" => d.exec_timeout = bounded(field, value, 1, 600)?,
                        "storage_allowance" | "memory_limit" => {
                            let x = value.as_str().ok_or_else(|| {
                                ApiError::bad_request(format!("{field} must be a string"))
                            })?;
                            let valid = if field == "storage_allowance" {
                                valid_allowance(x)
                            } else {
                                valid_memory_limit(x)
                            };
                            if !valid {
                                return Err(ApiError::validation(format!(
                                    "{field} is outside its supported range"
                                )));
                            }
                            if field == "storage_allowance" {
                                d.storage_allowance = x.into();
                            } else {
                                d.memory_limit = x.into();
                            }
                        }
                        _ => {
                            return Err(ApiError::bad_request(format!(
                                "unknown application default {field:?}"
                            )));
                        }
                    }
                }
                patch.application_defaults = Some(d);
            }
            "base_domain" => {
                patch.base_domain = Some(match v {
                    Value::Null => None,
                    Value::String(s) => Some(validate::base_domain(s).map_err(|m| {
                        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_hostname", m)
                    })?),
                    _ => {
                        return Err(ApiError::bad_request(
                            "base_domain must be a string or null",
                        ));
                    }
                });
                // D152: a stored base ends automatic mode, and with it the address this
                // request came in on; refuse rather than lock the caller out.
                if matches!(patch.base_domain, Some(Some(_)))
                    && crate::proxy::parse_host(&headers)
                        .is_ok_and(|h| h != p.cfg.management_host && p.is_management_host(&h))
                {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "temporary_address",
                        format!(
                            "a base domain would stop the dashboard answering at this address; set BASE_DOMAIN in the environment, or change it from {}",
                            p.cfg.management_host
                        ),
                    ));
                }
                // D151: the variable would undo any other value at the next start.
                if p.cfg.base_domain.is_some()
                    && patch.base_domain != Some(p.cfg.base_domain.clone())
                {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "supplied_base_domain",
                        "BASE_DOMAIN is set in the environment; change it there and restart",
                    ));
                }
            }
            "max_active_workers" => {
                // D54: null unsets the cap (no platform-imposed limit).
                if v.is_null() {
                    patch.max_active_workers = Some(None);
                } else {
                    let n = v.as_i64().ok_or_else(|| {
                        ApiError::bad_request("max_active_workers must be an integer")
                    })?;
                    if !(1..=256).contains(&n) {
                        return Err(ApiError::validation(
                            "max_active_workers must be between 1 and 256",
                        )
                        .details(json!({"field": k})));
                    }
                    patch.max_active_workers = Some(Some(n));
                }
            }
            "storage_floor_bytes" => {
                patch.storage_floor_bytes = Some(bounded(k, v, 0, 1 << 50)?);
            }
            "request_body_max_bytes" => {
                patch.request_body_max_bytes = Some(bounded(
                    k,
                    v,
                    crate::platform::MIN_REQUEST_BODY_BYTES,
                    crate::platform::MAX_REQUEST_BODY_BYTES,
                )?);
            }
            "log_max_bytes" => {
                patch.log_max_bytes = Some(bounded(
                    k,
                    v,
                    crate::logs::MIN_MAX_BYTES,
                    crate::logs::MAX_MAX_BYTES,
                )?);
            }
            "log_max_age_days" => {
                patch.log_max_age_days = Some(bounded(k, v, 1, 3650)?);
            }
            "scheduled_jobs_may_sleep" => {
                patch.scheduled_jobs_may_sleep = Some(v.as_bool().ok_or_else(|| {
                    ApiError::bad_request("scheduled_jobs_may_sleep must be a boolean")
                })?);
            }
            "allow_custom_runtimes" => {
                if !p.custom_gate() {
                    return Err(
                        ApiError::validation("custom runtimes are off on this server")
                            .details(json!({"field": k})),
                    );
                }
                patch.allow_custom_runtimes = Some(v.as_bool().ok_or_else(|| {
                    ApiError::bad_request("allow_custom_runtimes must be a boolean")
                })?);
            }
            "timezone" => {
                patch.timezone = Some(match v {
                    Value::Null => None,
                    Value::String(name) => Some(
                        crate::backup::zone(name)
                            .and_then(|z| z.iana_name().map(str::to_string))
                            .ok_or_else(|| {
                                ApiError::validation("timezone is not a known IANA zone name")
                                    .details(json!({"field": k}))
                            })?,
                    ),
                    _ => return Err(ApiError::bad_request("timezone must be a string or null")),
                });
            }
            "unknown_app_redirect_url" | "unknown_host_redirect_url" => {
                // D88: null unsets (404); otherwise a fixed absolute http(s) URL.
                let url = match v {
                    Value::Null => None,
                    Value::String(s) => Some(validate::redirect_url(s).map_err(|m| {
                        ApiError::validation(format!("{k} {m}")).details(json!({"field": k}))
                    })?),
                    _ => {
                        return Err(ApiError::bad_request(format!(
                            "{k} must be a string or null"
                        )));
                    }
                };
                if k == "unknown_app_redirect_url" {
                    patch.unknown_app_redirect_url = Some(url);
                } else {
                    patch.unknown_host_redirect_url = Some(url);
                }
            }
            other => return Err(ApiError::bad_request(format!("unknown setting {other:?}"))),
        }
    }
    tokio::spawn(async move {
        let mgmt = p.cfg.management_host.clone();
        let custom = patch.allow_custom_runtimes;
        match p.db.run(move |c| db::update_host_settings(c, &patch, &mgmt)).await {
            Ok(s) => {
                p.reload_routes().await?;
                p.hostlog.event(
                    crate::hostlog::SETTINGS_CHANGED,
                    crate::logs::Level::Info,
                    format!("host settings changed: {}", changed.join(", ")),
                    json!({"changed": changed, "key_id": by}),
                );
                if let Some(allow) = custom {
                    apply_custom_switch(&p, allow).await?;
                }
                Ok(ok(settings_json(&s, p.custom_gate(), &p.cfg)))
            }
            Err(db::SettingsError::HostnameConflict(conflicts)) => Err(ApiError::new(
                StatusCode::CONFLICT,
                "hostname_conflict",
                "the new app base would derive a hostname that is invalid, reserved or already routed to another app; nothing was changed, every current route is kept",
            )
            .details(conflicts_json(&conflicts))),
            Err(db::SettingsError::Db(e)) => Err(e.into()),
        }
    })
    .await
    .map_err(|e| ApiError::internal("host settings task", e))?
}

// ---------------------------------------------------------------- status, restart, logs

/// A key's creation or revocation in the host log: labels and scope, never the token or its hash.
fn log_key_event(p: &Platform, event: &'static str, verb: &str, key: &db::KeyRow) {
    let mut fields = json!({
        "key_id": key.id,
        "key_name": key.name,
        "scope_type": key.scope_type,
        "app_id": key.app_id,
        "expires_at": key.expires_at,
    });
    if let Some(at) = &key.revoked_at {
        fields["revoked_at"] = json!(at);
    }
    if key.app_permissions & crate::keys::AppPermissions::GRANULAR != 0 {
        fields["permissions"] = json!(crate::keys::AppPermissions::from_bits(key.app_permissions));
    }
    p.hostlog.event(
        event,
        crate::logs::Level::Info,
        format!("key {} ({}) {verb}", key.id, key.name),
        fields,
    );
}

// ---------------------------------------------------------------- notifications (D41)

async fn get_notifications(State(p): State<Arc<Platform>>) -> Result<Response, ApiError> {
    Ok(ok(p.notifications_json().await?))
}

async fn patch_notifications(
    State(p): State<Arc<Platform>>,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> Result<Response, ApiError> {
    // Like the host-settings patch, the work runs as a detached task so a
    // client disconnect cannot cancel a half-applied change; the merge,
    // validation and seal all happen inside one DB transaction (D41).
    tokio::spawn(async move { p.update_notification_settings(Value::Object(body)).await })
        .await
        .map_err(|e| ApiError::internal("notification settings task", e))?
        .map(ok)
}

async fn test_notification(
    State(p): State<Arc<Platform>>,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> Result<Response, ApiError> {
    if body.len() != 1 {
        return Err(ApiError::bad_request(
            "expected {\"channel\": \"webhook\" | \"telegram\" | \"email\"} and nothing else",
        ));
    }
    let channel = body
        .get("channel")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("channel must be a string"))?;
    let channel = crate::notify::Channel::parse(channel).ok_or_else(|| {
        ApiError::validation("unknown notification channel").details(json!({"field": "channel"}))
    })?;
    Ok(ok(p.test_notification(channel).await?))
}

async fn get_host_mail(State(p): State<Arc<Platform>>) -> Result<Response, ApiError> {
    Ok(ok(crate::mail::get_host(&p).await?))
}

async fn patch_host_mail(
    State(p): State<Arc<Platform>>,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> Result<Response, ApiError> {
    Ok(ok(crate::mail::patch_host(&p, body).await?))
}

async fn test_host_mail(
    State(p): State<Arc<Platform>>,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> Result<Response, ApiError> {
    let to = (body.len() == 1)
        .then(|| body.get("to").and_then(Value::as_str))
        .flatten()
        .ok_or_else(|| {
            ApiError::bad_request("expected {\"to\": \"<address>\"} and nothing else")
        })?;
    Ok(ok(crate::mail::test_host(&p, to).await?))
}

async fn get_app_mail(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(ok(crate::mail::get_app(&p, &id).await?))
}

async fn put_app_mail(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> Result<Response, ApiError> {
    Ok(ok(crate::mail::put_app(&p, &id, &caller, body).await?))
}

async fn host_status(State(p): State<Arc<Platform>>) -> Result<Response, ApiError> {
    let apps =
        p.db.run(|c| db::list_apps(c))
            .await?
            .iter()
            .filter(|a| a.lifecycle != "deleting")
            .count();
    let p2 = p.clone();
    let status = tokio::task::spawn_blocking(move || p2.host_status_json(apps))
        .await
        .map_err(|e| ApiError::internal("host status task", e))?;
    Ok(ok(status))
}

async fn restart_app(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    // The restart keeps its operation lock even if the client goes away.
    let task = tokio::spawn(async move { p.explicit_restart(&id).await });
    task.await
        .map_err(|e| ApiError::internal("restart task", e))?
        .map(ok)
}

fn app_exists_error() -> ApiError {
    ApiError::app_not_found()
}

/// D53: start and stop leave mode unchanged. Only a start attempt updates health.
async fn start_app(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    require_app(&p, &id).await?;
    let route = p.route_for_app(&id).await.ok_or_else(app_exists_error)?;
    let task = tokio::spawn({
        let p = p.clone();
        async move { p.start_now(route).await }
    });
    task.await
        .map_err(|e| ApiError::internal("start task", e))??;
    Ok(ok(p.state_of(&id).await.unwrap_or(Value::Null)))
}

async fn stop_app(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    require_app(&p, &id).await?;
    let route = p.route_for_app(&id).await.ok_or_else(app_exists_error)?;
    let task = tokio::spawn({
        let p = p.clone();
        async move { p.stop_now(route).await }
    });
    task.await
        .map_err(|e| ApiError::internal("stop task", e))??;
    Ok(ok(p.state_of(&id).await.unwrap_or(Value::Null)))
}

/// D79: enable or disable an app. Disabling is `PLATFORM_MODE=disabled` (D30); enabling sets
/// it back to `on-demand`. Both are idempotent and reuse the variables path (op lock, drain,
/// worker stop), so they behave exactly like patching the mode.
async fn set_enabled(
    p: Arc<Platform>,
    id: String,
    caller: Caller,
    enable: bool,
) -> Result<Response, ApiError> {
    require_app(&p, &id).await?;
    let (_, rows) = load_vars(&p, &id).await?;
    let current = rows
        .iter()
        .find(|r| r.name == "PLATFORM_MODE")
        .and_then(|r| r.value.as_deref())
        .and_then(Mode::parse)
        .unwrap_or(Mode::OnDemand);
    if enable == (current != Mode::Disabled) {
        return Ok(ok(p.state_of(&id).await.unwrap_or(Value::Null)));
    }
    let value = if enable { "on-demand" } else { "disabled" };
    let change = db::VarChange {
        name: "PLATFORM_MODE".into(),
        op: db::VarOp::Set {
            value: Some(value.into()),
            sealed: None,
            secret: false,
            plain_len: value.len(),
        },
    };
    tokio::spawn(apply_app_variables(
        p.clone(),
        id.clone(),
        vec![change],
        app_key_of(&caller),
    ))
    .await
    .map_err(|e| ApiError::internal("enable task", e))??;
    Ok(ok(p.state_of(&id).await.unwrap_or(Value::Null)))
}

async fn enable_app(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    set_enabled(p, id, caller, true).await
}

async fn disable_app(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    set_enabled(p, id, caller, false).await
}

async fn require_app(p: &Platform, id: &str) -> Result<(), ApiError> {
    let idc = id.to_string();
    match p.db.run(move |c| db::get_app(c, &idc)).await? {
        Some(a) if a.lifecycle != "deleting" => Ok(()),
        _ => Err(app_exists_error()),
    }
}

#[derive(serde::Deserialize, Default)]
struct LogParams {
    since: Option<String>,
    until: Option<String>,
    level: Option<String>,
    source: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
}

async fn get_logs(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    axum::extract::Query(params): axum::extract::Query<LogParams>,
) -> Result<Response, ApiError> {
    require_app(&p, &id).await?;
    let query = parse_log_query(&params)?;
    run_log_query(p.logs.clone(), id, query).await
}

/// D120: the host log, same filters and paging as an app's log. Host only.
async fn get_host_logs(
    State(p): State<Arc<Platform>>,
    axum::extract::Query(params): axum::extract::Query<LogParams>,
) -> Result<Response, ApiError> {
    let query = parse_log_query(&params)?;
    run_log_query(
        p.hostlog.store().clone(),
        crate::hostlog::HOST_ID.to_string(),
        query,
    )
    .await
}

/// D120: clears the host log and leaves one `host.logs_cleared` entry.
async fn clear_host_logs(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    let key_id = caller.key_id().map(str::to_string);
    let store = p.hostlog.store().clone();
    tokio::task::spawn_blocking(move || {
        store.clear_blocking(crate::hostlog::HOST_ID, key_id.as_deref())
    })
    .await
    .map_err(|e| ApiError::internal("host log clear task", e))?
    .map_err(|e| ApiError::internal("host log clear", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn parse_log_query(params: &LogParams) -> Result<crate::logs::Query, ApiError> {
    let bad = |m: &str| ApiError::bad_request(m.to_string());
    let time = |name: &str, v: &Option<String>| -> Result<Option<u64>, ApiError> {
        match v {
            None => Ok(None),
            Some(s) => crate::logs::rfc3339_to_micros(s)
                .map(Some)
                .ok_or_else(|| bad(&format!("{name} must be an RFC 3339 timestamp"))),
        }
    };
    let limit = match &params.limit {
        None => 200,
        Some(l) => l
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=1000).contains(n))
            .ok_or_else(|| bad("limit must be an integer from 1 to 1000"))?,
    };
    Ok(crate::logs::Query {
        since: time("since", &params.since)?,
        until: time("until", &params.until)?,
        level: match &params.level {
            None => None,
            Some(l) => Some(
                crate::logs::Level::parse(l)
                    .ok_or_else(|| bad("level must be debug, info, warn or error"))?,
            ),
        },
        source: match &params.source {
            None => None,
            Some(s) => Some(
                crate::logs::Source::parse(s)
                    .ok_or_else(|| bad("source must be app or lifecycle"))?,
            ),
        },
        limit,
        before: match &params.cursor {
            None => None,
            Some(c) => Some(
                c.parse::<u64>()
                    .map_err(|_| bad("cursor is not a cursor this API issued"))?,
            ),
        },
    })
}

async fn run_log_query(
    store: Arc<crate::logs::LogStore>,
    id: String,
    query: crate::logs::Query,
) -> Result<Response, ApiError> {
    let task = tokio::task::spawn_blocking(move || store.query_blocking(&id, &query));
    // D23: a logs query is bounded at 5 s.
    let (entries, next) = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "app_unavailable",
                "the log query took too long; narrow it with since/until",
            )
        })?
        .map_err(|e| ApiError::internal("log query task", e))?;
    Ok(ok(json!({"entries": entries, "next_cursor": next})))
}

#[derive(serde::Deserialize, Default)]
struct NativeLogParams {
    since: Option<String>,
    until: Option<String>,
    level: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
}

/// D74. PocketBase's native log (`_logs` in the app's `pb_data/auxiliary.db`): host-only and
/// read-only. The platform never writes, checkpoints or prunes it, and this query never wakes,
/// starts or stops a worker, so a dormant, disabled or crashed app's retained log is still
/// readable.
async fn pocketbase_logs(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    axum::extract::Query(params): axum::extract::Query<NativeLogParams>,
) -> Result<Response, ApiError> {
    require_app(&p, &id).await?;
    let app = p.app_row(&id).await?;
    let bad = |m: &str| ApiError::bad_request(m.to_string());
    // Both bounds are compared lexicographically against PocketBase's stored
    // `YYYY-MM-DD HH:MM:SS.sssZ`, so they are normalised to exactly that form here.
    let stamp = |name: &str, v: &Option<String>| -> Result<Option<String>, ApiError> {
        let Some(s) = v else { return Ok(None) };
        let micros = crate::logs::rfc3339_to_micros(s)
            .ok_or_else(|| bad(&format!("{name} must be an RFC 3339 timestamp")))?;
        Ok(Some(pocketbase_stamp(micros)))
    };
    let limit = match &params.limit {
        None => 200,
        Some(l) => l
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=crate::native_logs::MAX_LIMIT).contains(n))
            .ok_or_else(|| bad("limit must be an integer from 1 to 1000"))?,
    };
    let query = crate::native_logs::Query {
        since: stamp("since", &params.since)?,
        until: stamp("until", &params.until)?,
        level: match &params.level {
            None => None,
            Some(l) => Some(
                crate::logs::Level::parse(l)
                    .ok_or_else(|| bad("level must be debug, info, warn or error"))?,
            ),
        },
        limit,
        before: match &params.cursor {
            None => None,
            Some(c) => Some(
                crate::native_logs::decode_cursor(c)
                    .ok_or_else(|| bad("cursor is not a cursor this API issued"))?,
            ),
        },
        check: false,
    };
    // D74: bounded concurrency; a read past the cap is refused, not queued.
    let slot = crate::native_logs::Slot::try_acquire().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "app_unavailable",
            "too many PocketBase log reads are running; retry shortly",
        )
    })?;
    // D31/D74: the same decrypted secret values the worker was started with are redacted out of
    // everything PocketBase stored, so a value a release logged is not served here.
    let (_, secrets) = p
        .worker_env(&id)
        .await
        .map_err(|e| ApiError::internal("native log secrets", e))?;
    let dir = p.app_dir(&id).join("pb_data");
    // D74: the read runs as the app's own identity, never as the gateway. Opening a WAL
    // database creates its `-wal`/`-shm` side files, owned by whoever opened it; a gateway
    // read while the app was dormant left them gateway-owned and the app's next write failed
    // with SQLITE_CANTOPEN. Running the query as the app makes every file that open creates
    // the app's own, exactly as the worker's own opens do.
    let gateway =
        std::env::current_exe().map_err(|e| ApiError::internal("native log reader", e))?;
    let reader = crate::native_logs::Reader::new(
        app.uid,
        &dir,
        &p.paths.launcher,
        &gateway,
        p.isolation.landlock,
    )
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "app_unavailable",
            "the app has no isolation identity yet; retry after the next gateway restart",
        )
    })?;
    let page = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        crate::native_logs::query(&reader, &query, &secrets)
    })
    .await
    .map_err(|e| ApiError::internal("native log task", e))?;
    let page = match page {
        Ok(page) => page,
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "app_unavailable",
                "PocketBase's log database is busy, unreadable or too slow; retry, or narrow the query with since/until",
            ));
        }
    };
    let entries: Vec<serde_json::Value> = page
        .entries
        .into_iter()
        .map(|e| {
            json!({
                "time": e.time,
                "level": e.level.map(|l| l.as_str()),
                "message": e.message,
                "data": e.data,
            })
        })
        .collect();
    Ok(ok(json!({
        "entries": entries,
        "next_cursor": page.next,
        "retention": {"max_days": page.max_days, "oldest": page.oldest},
    })))
}

/// Microseconds since the epoch as PocketBase stores `created`:
/// `YYYY-MM-DD HH:MM:SS.sssZ` (three fractional digits, `Z`, a space instead of `T`).
fn pocketbase_stamp(micros: u64) -> String {
    let t = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(micros) * 1000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
        t.millisecond()
    )
}

async fn clear_logs(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    require_app(&p, &id).await?;
    let key_id = caller.key_id().map(str::to_string);
    let store = p.logs.clone();
    let (app, by) = (id.clone(), key_id.clone());
    tokio::task::spawn_blocking(move || store.clear_blocking(&id, key_id.as_deref()))
        .await
        .map_err(|e| ApiError::internal("log clear task", e))?
        .map_err(|e| ApiError::internal("log clear", e))?;
    p.hostlog.event(
        crate::hostlog::APP_LOGS_CLEARED,
        crate::logs::Level::Info,
        format!("{app}: app logs cleared"),
        json!({"app_id": app, "key_id": by}),
    );
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------- sessions (D10)

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionCreateReq {
    key: String,
}

async fn create_session(
    State(p): State<Arc<Platform>>,
    JsonBody(req): JsonBody<SessionCreateReq>,
) -> Result<Response, ApiError> {
    let hostlog = p.hostlog.clone();
    let result = create_session_inner(p, req).await;
    if let Err(e) = &result {
        // D120: anyone can repeat this, so it is written at most once a minute.
        hostlog.event_throttled(
            crate::hostlog::LOGIN_FAILED,
            crate::logs::Level::Warn,
            "dashboard sign-in refused",
            json!({"code": e.code}),
        );
    }
    result
}

async fn create_session_inner(
    p: Arc<Platform>,
    req: SessionCreateReq,
) -> Result<Response, ApiError> {
    if !keys::plausible_token(&req.key) {
        return Err(key_error(db::KeyError::Invalid));
    }
    let hash = keys::hash(&req.key);
    let row =
        p.db.run(move |c| db::key_by_hash(c, &hash))
            .await?
            .ok_or_else(|| key_error(db::KeyError::Invalid))?;
    row.check_active().map_err(key_error)?;
    // Sessions are host scope only; an app key or an app-set key never becomes one
    // (D60: `apps` keys have no single `app_id`, so the scope type decides).
    if row.scope_type != "host" {
        return Err(ApiError::forbidden_scope());
    }
    let token = sessions::new_token();
    let id = sessions::new_id();
    let expires = db::now() + time::Duration::seconds(sessions::ABSOLUTE_LIFETIME_SECONDS);
    let expires_at = db::fmt(expires);
    let (i, h, k, e) = (
        id,
        sessions::hash(&token),
        row.id.clone(),
        expires_at.clone(),
    );
    p.db.run(move |c| db::insert_session(c, &i, &h, &k, &e))
        .await?;
    p.hostlog.event(
        crate::hostlog::LOGIN_SUCCEEDED,
        crate::logs::Level::Info,
        "dashboard sign-in",
        json!({"key_id": row.id, "key_name": row.name}),
    );
    let body = json!({
        "csrf_token": sessions::csrf_token(&token),
        "expires_at": expires_at,
        "idle_timeout_seconds": sessions::IDLE_TIMEOUT_SECONDS,
    });
    let mut resp = (StatusCode::CREATED, Json(body)).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::SET_COOKIE,
        sessions::set_cookie(&token, p.cfg.cookie_secure)
            .parse()
            .expect("cookie header is ASCII"),
    );
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    Ok(resp)
}

async fn delete_session(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    let Caller::Host {
        key_id,
        session: Some(s),
        ..
    } = caller
    else {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "no dashboard session cookie on this request",
        ));
    };
    p.db.run(move |c| db::delete_session(c, &s.id)).await?;
    p.hostlog.event(
        crate::hostlog::LOGOUT,
        crate::logs::Level::Info,
        "dashboard sign-out",
        json!({"key_id": key_id}),
    );
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        sessions::clear_cookie(p.cfg.cookie_secure)
            .parse()
            .expect("cookie header is ASCII"),
    );
    Ok(resp)
}

// ---------------------------------------------------------------- keys

fn permissions_json(permissions: u8) -> Value {
    json!(AppPermissions::from_bits(permissions))
}

fn app_key_scope(app: &str, permissions: u8) -> Value {
    let mut scope = json!({"type": "app", "app": app});
    if permissions & AppPermissions::GRANULAR != 0 {
        scope["permissions"] = permissions_json(permissions);
    }
    scope
}

/// D60: the explicit app set as the contract states it: one entry per app, each with the
/// permissions chosen for that app alone.
fn apps_key_scope(scopes: &[db::KeyAppScope], management: &db::KeyAppManagement) -> Value {
    let mut scope = json!({
        "type": "apps",
        "apps": scopes
            .iter()
            .map(|s| json!({"app": s.app, "permissions": permissions_json(s.permissions)}))
            .collect::<Vec<_>>(),
    });
    // D64: stated only when the key holds a duty, so a pre-D64 key's scope is unchanged.
    if !management.is_none() {
        scope["app_management"] = json!({
            "create_apps": management.create,
            "max_apps": management.max_apps,
            "unlimited": management.create && management.max_apps.is_none(),
            "delete_apps": management.delete,
        });
    }
    scope
}

fn key_json(
    k: &db::KeyRow,
    scopes: &[db::KeyAppScope],
    management: &db::KeyAppManagement,
    supplied: bool,
) -> Value {
    let scope = match k.scope_type.as_str() {
        "apps" => apps_key_scope(scopes, management),
        _ => match &k.app_id {
            Some(a) => app_key_scope(a, k.app_permissions),
            None => json!({"type": "host"}),
        },
    };
    json!({
        "id": k.id, "name": k.name, "scope": scope, "created_at": k.created_at,
        "expires_at": k.expires_at, "revoked_at": k.revoked_at, "last_used_at": k.last_used_at,
        "supplied": supplied, "enabled": k.enabled,
    })
}

#[derive(serde::Deserialize)]
struct KeysQuery {
    app: Option<String>,
}

async fn list_keys(
    State(p): State<Arc<Platform>>,
    Query(q): Query<KeysQuery>,
) -> Result<Response, ApiError> {
    if let Some(app) = &q.app {
        validate::app_id(app).map_err(ApiError::bad_request)?;
    }
    let (rows, supplied) =
        p.db.run(move |c| {
            let supplied = db::supplied_key_id(c)?;
            let rows = db::list_keys(c, q.app.as_deref())?;
            let mut with_scopes = Vec::with_capacity(rows.len());
            for r in rows {
                let (scopes, management) = match r.scope_type.as_str() {
                    "apps" => (
                        db::key_app_scopes(c, &r.id)?,
                        db::key_app_management(c, &r.id)?,
                    ),
                    _ => Default::default(),
                };
                with_scopes.push((r, scopes, management));
            }
            Ok::<_, rusqlite::Error>((with_scopes, supplied))
        })
        .await?;
    Ok(ok(json!({
        "keys": rows
            .iter()
            .map(|(k, scopes, management)| {
                key_json(k, scopes, management, supplied.as_deref() == Some(k.id.as_str()))
            })
            .collect::<Vec<_>>()
    })))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyScopeAppReq {
    app: String,
    #[serde(default, deserialize_with = "app_permissions_object")]
    permissions: Option<AppPermissions>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyScopeReq {
    #[serde(rename = "type")]
    kind: String,
    app: Option<String>,
    #[serde(default, deserialize_with = "app_permissions_object")]
    permissions: Option<AppPermissions>,
    /// D60: the explicit app set. Present only on an `apps` key; nothing is implied.
    apps: Option<Vec<KeyScopeAppReq>>,
    /// D64: optional app creation and deletion duties; only on an `apps` key.
    app_management: Option<AppManagementReq>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AppManagementReq {
    #[serde(default)]
    create_apps: bool,
    max_apps: Option<u64>,
    #[serde(default)]
    unlimited: bool,
    #[serde(default)]
    delete_apps: bool,
}

/// D64: the cap is a count of apps one key reaches; an absurd value is a typo, not a policy.
const MAX_APP_CAP: u64 = 1_000_000;

fn app_management_from(req: Option<AppManagementReq>) -> Result<db::KeyAppManagement, ApiError> {
    let field = |name: &str| json!({"field": name});
    let Some(m) = req else {
        return Ok(db::KeyAppManagement::default());
    };
    let max_apps = if m.create_apps {
        match (m.max_apps, m.unlimited) {
            (Some(n), false) if (1..=MAX_APP_CAP).contains(&n) => Some(n as u32),
            (None, true) => None,
            (Some(_), false) => {
                return Err(ApiError::validation(format!(
                    "max_apps must be between 1 and {MAX_APP_CAP}"
                ))
                .details(field("scope.app_management.max_apps")));
            }
            _ => {
                return Err(ApiError::validation(
                    "create_apps needs exactly one of a positive max_apps or unlimited: true",
                )
                .details(field("scope.app_management.max_apps")));
            }
        }
    } else if m.max_apps.is_some() || m.unlimited {
        return Err(ApiError::validation(
            "max_apps and unlimited apply only when create_apps is true",
        )
        .details(field("scope.app_management.create_apps")));
    } else {
        None
    };
    Ok(db::KeyAppManagement {
        create: m.create_apps,
        max_apps,
        delete: m.delete_apps,
    })
}
fn app_permissions_object<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AppPermissions>, D::Error> {
    <AppPermissions as serde::Deserialize>::deserialize(deserializer).map(Some)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyCreateReq {
    name: String,
    scope: KeyScopeReq,
    #[serde(default)]
    expires_at: Option<String>,
}

/// A validated scope, ready to be stored on a key row. Shared by create and the D67
/// in-place update so the two can never accept different shapes.
struct ParsedScope {
    kind: String,
    app_id: Option<String>,
    app_permissions: u8,
    scopes: Vec<db::KeyAppScope>,
    management: db::KeyAppManagement,
}

fn parse_key_scope(scope: KeyScopeReq) -> Result<ParsedScope, ApiError> {
    let field = |name: &str| json!({"field": name});
    if scope.kind != "apps" && scope.apps.is_some() {
        return Err(
            ApiError::validation("scope.apps requires scope.type `apps`")
                .details(field("scope.apps")),
        );
    }
    if scope.kind != "apps" && scope.app_management.is_some() {
        return Err(
            ApiError::validation("scope.app_management requires scope.type `apps`")
                .details(field("scope.app_management")),
        );
    }
    let management = app_management_from(scope.app_management)?;
    if scope.kind == "apps" && (scope.app.is_some() || scope.permissions.is_some()) {
        return Err(
            ApiError::validation("an apps key takes scope.apps only, not scope.app")
                .details(field("scope.apps")),
        );
    }
    let mut app_scopes: Vec<db::KeyAppScope> = Vec::new();
    if let Some(list) = scope.apps {
        // D64: there is no fixed ceiling; a key that may create apps may also start empty.
        if list.is_empty() && !management.create {
            return Err(ApiError::validation(
                "scope.apps must name at least one app unless the key may create apps",
            )
            .details(field("scope.apps")));
        }
        for entry in &list {
            validate::app_id(&entry.app)
                .map_err(|m| ApiError::validation(m).details(field("scope.apps")))?;
            if app_scopes.iter().any(|s| s.app == entry.app) {
                return Err(ApiError::validation(format!(
                    "scope.apps lists {} more than once",
                    entry.app
                ))
                .details(field("scope.apps")));
            }
            // D60: each app carries its own permission set; an omitted set keeps the
            // legacy deploy bundle, and an explicit empty set is a deliberate no-duty entry.
            let permissions = entry
                .permissions
                .map_or(AppPermissions::DEPLOY_BUNDLE, |p| p.bits());
            app_scopes.push(db::KeyAppScope {
                app: entry.app.clone(),
                permissions,
            });
        }
        app_scopes.sort_by(|a, b| a.app.cmp(&b.app));
    }
    if let Some(max) = management.max_apps
        && app_scopes.len() as u64 > u64::from(max)
    {
        return Err(ApiError::validation(format!(
            "scope.apps names {} apps but max_apps is {max}; the cap counts every app the key reaches",
            app_scopes.len()
        ))
        .details(field("scope.app_management.max_apps")));
    }
    let app_id = match (scope.kind.as_str(), scope.app) {
        ("host", None) => None,
        ("host", Some(_)) => {
            return Err(ApiError::validation("a host key has no app").details(field("scope.app")));
        }
        ("app", Some(a)) => {
            validate::app_id(&a)
                .map_err(|m| ApiError::validation(m).details(field("scope.app")))?;
            Some(a)
        }
        ("app", None) => {
            return Err(
                ApiError::validation("an app key needs scope.app").details(field("scope.app"))
            );
        }
        ("apps", None) if !app_scopes.is_empty() || management.create => None,
        ("apps", _) => {
            return Err(ApiError::validation(
                "an apps key needs scope.apps: a non-empty list of {app, permissions} entries",
            )
            .details(field("scope.apps")));
        }
        _ => {
            return Err(
                ApiError::validation("scope.type must be `host`, `app` or `apps`")
                    .details(field("scope.type")),
            );
        }
    };
    let app_permissions = match (app_id.is_some(), scope.permissions) {
        (true, Some(permissions)) => permissions.bits() | AppPermissions::GRANULAR,
        (true, None) => AppPermissions::DEPLOY_BUNDLE,
        (false, None) => 0,
        (false, Some(_)) => return Err(ApiError::validation("permissions require an app key")),
    };
    Ok(ParsedScope {
        kind: scope.kind,
        app_id,
        app_permissions,
        scopes: app_scopes,
        management,
    })
}

/// Shared by create and update: an absent expiry means no expiry; a present one must be
/// in the future and at most ten years out.
fn parse_expiry(expires_at: Option<String>) -> Result<Option<String>, ApiError> {
    match expires_at {
        None => Ok(None),
        Some(text) => {
            let t = db::parse_time(&text).ok_or_else(|| {
                ApiError::validation("expires_at must be an RFC 3339 timestamp")
                    .details(json!({"field": "expires_at"}))
            })?;
            let now = db::now();
            if t <= now || t > now + db::ten_years() {
                return Err(ApiError::validation("expires_at must be in the future and at most 10 years away; omit it or use null for no expiry")
                    .details(json!({"field": "expires_at"})));
            }
            Ok(Some(db::fmt(t.to_offset(time::UtcOffset::UTC))))
        }
    }
}

/// D67: the shared body of a settings change, used by both create and the in-place update.
fn apply_parsed_scope(
    row: &mut db::KeyRow,
    parsed: ParsedScope,
) -> (Vec<db::KeyAppScope>, db::KeyAppManagement) {
    row.scope_type = if parsed.kind == "apps" {
        "apps"
    } else if parsed.app_id.is_some() {
        "app"
    } else {
        "host"
    }
    .into();
    row.app_id = parsed.app_id;
    row.app_permissions = parsed.app_permissions;
    (parsed.scopes, parsed.management)
}

async fn create_key(
    State(p): State<Arc<Platform>>,
    JsonBody(req): JsonBody<KeyCreateReq>,
) -> Result<Response, ApiError> {
    validate::key_name(&req.name)
        .map_err(|m| ApiError::validation(m).details(json!({"field": "name"})))?;
    let parsed = parse_key_scope(req.scope)?;
    let expires_at = parse_expiry(req.expires_at)?;
    let mut row = db::KeyRow {
        id: String::new(),
        name: req.name,
        token_hash: String::new(),
        scope_type: String::new(),
        app_id: None,
        created_at: db::now_string(),
        expires_at,
        revoked_at: None,
        last_used_at: None,
        app_permissions: 0,
        enabled: true,
    };
    let (app_scopes, management) = apply_parsed_scope(&mut row, parsed);
    row.id = keys::new_key_id();
    let token = keys::new_token();
    row.token_hash = keys::hash(&token);
    let r = row.clone();
    let scopes = app_scopes.clone();
    let mgmt = management;
    let code = keys::new_token();
    let code_hash = keys::hash(&code);
    let inserted =
        p.db.run(move |c| {
            // D60: every named app must exist and not be mid-deletion; a missing one makes
            // the whole request a 404, exactly like a single-app key for a missing app.
            let named: Vec<&String> = match &r.app_id {
                Some(app) => vec![app],
                None => scopes.iter().map(|s| &s.app).collect(),
            };
            for app in named {
                match db::get_app(c, app)? {
                    Some(a) if a.lifecycle != "deleting" => {}
                    _ => return Ok(None),
                }
            }
            if r.scope_type == "apps" {
                db::insert_scoped_key(c, &r, &scopes, &mgmt)?;
            } else {
                db::insert_key(c, &r)?;
            }
            Ok::<_, rusqlite::Error>(Some(db::issue_claim(c, &r.id, &code_hash)?))
        })
        .await?;
    let Some(claim_expires_at) = inserted else {
        return Err(ApiError::app_not_found());
    };
    log_key_event(&p, crate::hostlog::KEY_CREATED, "created", &row);
    let mut v = key_json(&row, &app_scopes, &management, false);
    v["token"] = Value::String(token);
    add_claim(&mut v, code, claim_expires_at);
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

async fn revoke_key(
    State(p): State<Arc<Platform>>,
    Path(key_id): Path<String>,
    Query(q): Query<PurgeQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    if !keys::valid_key_id(&key_id) {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "key_not_found",
            "no such key",
        ));
    }
    // D63: `purge=true` removes an already dead row instead of revoking a live one. It is
    // the same authority and the same URL, so a caller that forgets the flag can only ever
    // revoke, never lose a row it meant to keep.
    if q.purge.unwrap_or(false) {
        return purge_key(p, &key_id).await;
    }
    // D65: `{"rotate":true}` replaces the credential in the same transaction that revokes
    // the key, so a key being retired cannot be left live with the token it had. An empty
    // body is the ordinary revoke: the flag is the only field and both are optional, so a
    // client that sends nothing (or `{}`) can only ever revoke.
    let rotate = match req.headers().get(header::CONTENT_TYPE) {
        None => false,
        Some(_) => JsonBody::<KeyChangeReq>::from_request(req, &p)
            .await
            .map(|JsonBody(b)| b.rotate)
            .map_err(|_| {
                ApiError::bad_request(
                    "the optional body of a key revocation must be JSON: `{\"rotate\": true}` or an empty object",
                )
            })?,
    };
    let replacement = rotate.then(keys::new_token);
    revoke_or_keep(p, &key_id, replacement).await
}

/// D65: `POST /api/v1/keys/{key_id}/rotate`. The key keeps its id, name, scope and expiry;
/// only the token changes, and it is returned once like a create response so the caller
/// can store it before using it. Sessions minted from the old token end at once (D10).
async fn rotate_key(
    State(p): State<Arc<Platform>>,
    Path(key_id): Path<String>,
) -> Result<Response, ApiError> {
    if !keys::valid_key_id(&key_id) {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "key_not_found",
            "no such key",
        ));
    }
    let token = keys::new_token();
    let hash = keys::hash(&token);
    let id = key_id.clone();
    let code = keys::new_token();
    let code_hash = keys::hash(&code);
    let outcome =
        p.db.run(move |c| db::rotate_key(c, &id, &hash, &code_hash))
            .await?;
    let (id, claim_expires_at) = match outcome {
        db::RotationOutcome::Rotated {
            id,
            claim_expires_at,
            ..
        } => (id, claim_expires_at),
        db::RotationOutcome::NotFound { .. } => {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "key_not_found",
                "no such key",
            ));
        }
        db::RotationOutcome::Supplied { id, name } => {
            return Err(supplied_rotation_error(&id, &name));
        }
    };
    let mut v = rotated_json(&p, &id, token).await?;
    add_claim(&mut v, code, claim_expires_at);
    Ok(ok(v))
}

/// D159: the claim code appears once, beside the token, and only when one was stored.
fn add_claim(v: &mut Value, code: String, expires_at: Option<String>) {
    if let Some(expires_at) = expires_at {
        v["claim"] = json!({"code": code, "expires_at": expires_at});
    }
}

/// D159: `POST /api/v1/keys/claim`. The claim code is the bearer value and authorizes nothing
/// else; the body of the answer is the secondary key alone, so a client can write it to a file.
async fn claim_key(State(p): State<Arc<Platform>>, req: Request) -> Result<Response, ApiError> {
    let invalid = || {
        ApiError::unauthorized(
            "invalid_claim",
            "the claim code is not valid: it was used, replaced or has expired; rotate the key for a new one",
        )
    };
    let code = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, code)| code.trim())
        .filter(|code| keys::plausible_token(code))
        .ok_or_else(invalid)?;
    let code_hash = keys::hash(code);
    let token = keys::new_token();
    let hash = keys::hash(&token);
    match p
        .db
        .run(move |c| db::redeem_claim(c, &code_hash, &hash))
        .await?
    {
        db::ClaimOutcome::Claimed(row) => {
            log_key_event(&p, crate::hostlog::KEY_CLAIMED, "claimed", &row);
            Ok(([(header::CACHE_CONTROL, "no-store")], token).into_response())
        }
        db::ClaimOutcome::Invalid => Err(invalid()),
        db::ClaimOutcome::Refused(e) => Err(key_error(e)),
    }
}

/// D45/D65: the environment re-applies this credential on every start, so a rotation of it
/// would last until the next start and then silently revert. Refuse and say what to do.
fn supplied_rotation_error(id: &str, name: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "supplied_key",
        format!(
            "key {id} ({name:?}) is supplied by the environment (the configured management key); set a new value for that variable and restart the platform instead of rotating it here"
        ),
    )
}

/// The key's current metadata plus the one-time token, in the shape of a create response.
async fn rotated_json(p: &Arc<Platform>, id: &str, token: String) -> Result<Value, ApiError> {
    p.hostlog.event(
        crate::hostlog::KEY_ROTATED,
        crate::logs::Level::Info,
        format!("key {id} rotated"),
        json!({"key_id": id}),
    );
    let idc = id.to_string();
    let (row, supplied) =
        p.db.run(move |c| {
            let supplied = db::is_supplied_key(c, &idc)?;
            Ok::<_, rusqlite::Error>(db::key_by_id(c, &idc)?.map(|row| (row, supplied)))
        })
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "key_not_found", "no such key"))?;
    let (scopes, management) = if row.scope_type == "apps" {
        let idc = row.id.clone();
        p.db.run(move |c| {
            Ok::<_, rusqlite::Error>((
                db::key_app_scopes(c, &idc)?,
                db::key_app_management(c, &idc)?,
            ))
        })
        .await?
    } else {
        Default::default()
    };
    let mut v = key_json(&row, &scopes, &management, supplied);
    v["token"] = Value::String(token);
    Ok(v)
}

/// `None` revokes; `Some(token)` revokes and replaces the credential with `token`.
async fn revoke_or_keep(
    p: Arc<Platform>,
    key_id: &str,
    replacement: Option<String>,
) -> Result<Response, ApiError> {
    // D120: revoking an already-revoked key is an idempotent no-op and
    // logs nothing; only the actual transition does.
    let idc = key_id.to_string();
    let (already_revoked, supplied) =
        p.db.run(move |c| {
            let active = db::key_by_id(c, &idc)?
                .map(|k| k.revoked_at.is_some())
                .unwrap_or(false);
            Ok::<_, rusqlite::Error>((active, db::is_supplied_key(c, &idc)?))
        })
        .await?;
    // D45: the environment owns this row. A rotation would be undone at the next start,
    // but a revoke is still refused exactly as before (`409 supplied_key` below).
    let hash = replacement.as_deref().map(keys::hash);
    let idc = key_id.to_string();
    let hash2 = hash.clone();
    let outcome =
        p.db.run(move |c| db::revoke_and_rotate(c, &idc, hash2.as_deref()))
            .await?;
    match outcome {
        // `Supplied` is refused above, so this row is never the environment-owned one.
        db::RevokeOutcome::Revoked(k) => {
            if !already_revoked {
                log_key_event(&p, crate::hostlog::KEY_REVOKED, "revoked", &k);
            }
            if let Some(token) = replacement {
                return Ok(ok(rotated_json(&p, &k.id, token).await?));
            }
            let (scopes, management) = if k.scope_type == "apps" {
                let id = k.id.clone();
                p.db.run(move |c| {
                    Ok::<_, rusqlite::Error>((
                        db::key_app_scopes(c, &id)?,
                        db::key_app_management(c, &id)?,
                    ))
                })
                .await?
            } else {
                Default::default()
            };
            Ok(ok(key_json(&k, &scopes, &management, supplied)))
        }
        db::RevokeOutcome::NotFound => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "key_not_found",
            "no such key",
        )),
        db::RevokeOutcome::Supplied => Err(ApiError::new(
            StatusCode::CONFLICT,
            "supplied_key",
            "this key is supplied by the environment (the configured management key); change or remove that variable and restart the platform instead",
        )),
        db::RevokeOutcome::LastHostKey => Err(ApiError::new(
            StatusCode::CONFLICT,
            "last_host_key",
            "this is the last active host key without an expiry; create another non-expiring host key first",
        )),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyChangeReq {
    /// D65: replace the credential while revoking, so the retired token is unusable.
    #[serde(default)]
    rotate: bool,
}

/// D67: `PATCH /api/v1/keys/{key_id}` replaces a live key's settings. Every field is
/// optional, but the body is a full statement where present: `scope`, once sent, is the
/// key's whole scope (an omitted `apps` list means an empty set), never a merge. Nothing
/// here changes the token, the id or the creation time.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyUpdateReq {
    name: Option<String>,
    /// `null` clears the expiry; absent leaves it as it is.
    #[serde(default, deserialize_with = "double_option")]
    expires_at: Option<Option<String>>,
    scope: Option<KeyScopeReq>,
    /// D77: switch the key off or on without revoking it.
    enabled: Option<bool>,
}

/// Distinguishes `"expires_at": null` (`Some(None)`: clear it) from the key being absent
/// (`None`: leave it as it is).
fn double_option<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    use serde::Deserialize as _;
    // An explicit `null` arrives as a present field whose value is none: `Some(None)`
    // clears the expiry. An absent field never reaches this function and stays `None`.
    Option::<String>::deserialize(deserializer).map(Some)
}

/// D67: change one live key's name, expiry and scope in place. Host authority only, like
/// every other key operation; the credential itself never changes, so a client keeps
/// authenticating with the token it already has.
async fn update_key(
    State(p): State<Arc<Platform>>,
    Path(key_id): Path<String>,
    JsonBody(req): JsonBody<KeyUpdateReq>,
) -> Result<Response, ApiError> {
    let not_found = || ApiError::new(StatusCode::NOT_FOUND, "key_not_found", "no such key");
    if !keys::valid_key_id(&key_id) {
        return Err(not_found());
    }
    let idc = key_id.clone();
    let existing =
        p.db.run(move |c| db::key_by_id(c, &idc))
            .await?
            .ok_or_else(not_found)?;
    // D45: the environment re-applies this row on every start, so an edit would revert.
    {
        let idc = existing.id.clone();
        if p.db.run(move |c| db::is_supplied_key(c, &idc)).await? {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "supplied_key",
                format!(
                    "key {} ({:?}) is supplied by the environment (the configured management key); change that variable and restart the platform instead of editing it here",
                    existing.id, existing.name
                ),
            ));
        }
    }
    if let Some(name) = &req.name {
        validate::key_name(name)
            .map_err(|m| ApiError::validation(m).details(json!({"field": "name"})))?;
    }
    if req.name.is_none()
        && req.expires_at.is_none()
        && req.scope.is_none()
        && req.enabled.is_none()
    {
        return Err(ApiError::validation(
            "send name, expires_at, scope or enabled to change; an empty body changes nothing",
        ));
    }
    let parsed = match req.scope {
        Some(scope) => Some(parse_key_scope(scope)?),
        None => None,
    };
    // An unchanged expiry is re-validated by the parser only when sent, so a key edited
    // after its expiry was set to "never" keeps its own value either way.
    let mut row = existing.clone();
    if let Some(name) = req.name {
        row.name = name;
    }
    if let Some(expires_at) = req.expires_at {
        row.expires_at = parse_expiry(expires_at)?;
    }
    if let Some(enabled) = req.enabled {
        row.enabled = enabled;
    }
    let (scopes, management) = match parsed {
        Some(parsed) => apply_parsed_scope(&mut row, parsed),
        None => {
            let idc = existing.id.clone();
            let (scopes, management) =
                p.db.run(move |c| {
                    Ok::<_, rusqlite::Error>(if existing.scope_type == "apps" {
                        (
                            db::key_app_scopes(c, &idc)?,
                            db::key_app_management(c, &idc)?,
                        )
                    } else {
                        Default::default()
                    })
                })
                .await?;
            (scopes, management)
        }
    };
    let target = row.clone();
    let scopes_c = scopes.clone();
    let mgmt = management;
    let outcome =
        p.db.run(move |c| {
            // D60: a named app must exist and not be mid-deletion, exactly as on create.
            let named: Vec<&String> = match &target.app_id {
                Some(app) => vec![app],
                None => scopes_c.iter().map(|s| &s.app).collect(),
            };
            for app in named {
                match db::get_app(c, app)? {
                    Some(a) if a.lifecycle != "deleting" => {}
                    _ => return Ok(db::UpdateOutcome::NotFound),
                }
            }
            db::update_key_scope(c, &target.id, &target, &scopes_c, &mgmt)
        })
        .await?;
    match outcome {
        db::UpdateOutcome::Updated => {}
        db::UpdateOutcome::NotFound => return Err(ApiError::app_not_found()),
        db::UpdateOutcome::Supplied => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "supplied_key",
                format!(
                    "key {} ({:?}) is supplied by the environment (the configured management key); change that variable and restart the platform instead of editing it here",
                    existing.id, existing.name
                ),
            ));
        }
        db::UpdateOutcome::Dead => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "key_not_revoked",
                format!(
                    "key {} ({:?}) is revoked or expired, so its settings cannot change; issue a new key instead",
                    existing.id, existing.name
                ),
            ));
        }
        // D3/D67: the same refusal revocation gives, so an edit cannot lock the host out.
        db::UpdateOutcome::LastHostKey => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "last_host_key",
                "this is the last active host key without an expiry; create another non-expiring host key first",
            ));
        }
    }
    // The saved row, read back: what the dashboard shows is what was stored.
    let idc = existing.id.clone();
    let (saved, supplied, scopes, management) =
        p.db.run(move |c| {
            let saved = db::key_by_id(c, &idc)?;
            let supplied = db::is_supplied_key(c, &idc)?;
            let (scopes, management) = match saved.as_ref().map(|k| k.scope_type.as_str()) {
                Some("apps") => (
                    db::key_app_scopes(c, &idc)?,
                    db::key_app_management(c, &idc)?,
                ),
                _ => Default::default(),
            };
            Ok::<_, rusqlite::Error>((saved, supplied, scopes, management))
        })
        .await?;
    let saved = saved.ok_or_else(not_found)?;
    Ok(ok(key_json(&saved, &scopes, &management, supplied)))
}

#[derive(serde::Deserialize)]
struct PurgeQuery {
    purge: Option<bool>,
}

/// D63: permanently remove a revoked (or expired) key row: the audit stub is dropped, so a
/// later listing no longer shows it. Live keys are refused (`409 key_not_revoked`), which
/// keeps revocation and permanent removal as two separate, deliberate steps.
async fn purge_key(p: Arc<Platform>, key_id: &str) -> Result<Response, ApiError> {
    let now = db::now_string();
    let id = key_id.to_string();
    match p.db.run(move |c| db::purge_key(c, &id, &now)).await? {
        db::PurgeOutcome::Purged(_) => Ok(ok(json!({
            "id": key_id,
            "deleted": true,
        }))),
        db::PurgeOutcome::NotFound => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "key_not_found",
            "no such key",
        )),
        db::PurgeOutcome::Supplied => Err(ApiError::new(
            StatusCode::CONFLICT,
            "supplied_key",
            "this key is supplied by the environment (the configured management key); change or remove that variable and restart the platform instead",
        )),
        db::PurgeOutcome::Live => Err(ApiError::new(
            StatusCode::CONFLICT,
            "key_not_revoked",
            "only a revoked or expired key may be deleted; revoke this key first",
        )),
    }
}

// ---------------------------------------------------------------- apps

async fn list_apps(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    let (rows, mut settings, staged, mut pending) =
        p.db.run(|c| {
            let rows = db::list_apps(c)?;
            let pending: HashMap<String, Value> = rows
                .iter()
                .map(|r| (r.id.clone(), crate::delegated::pending_json(c, &r.id)))
                .collect();
            Ok::<_, rusqlite::Error>((
                rows,
                db::all_platform_settings(c)?,
                db::staged_release_counts(c)?,
                pending,
            ))
        })
        .await?;
    let apps: Vec<Value> = rows
        .iter()
        .filter(|r| match &caller {
            // D60: an app-scoped key sees the apps its own credential names, in the same
            // shape a single-app key sees its one app.
            Caller::App { app, .. } => &r.id == app,
            Caller::Apps { scopes, .. } => scopes.iter().any(|s| s.app == r.id),
            _ => true,
        })
        .map(|r| {
            let n = staged.get(&r.id).copied().unwrap_or(0);
            let pend = pending.remove(&r.id).unwrap_or(Value::Null);
            let mut app = p.app_json(r, settings.remove(&r.id).as_ref(), n, pend);
            if matches!(caller, Caller::Host { .. }) {
                p.include_preview(&r.id, &mut app);
            }
            app
        })
        .collect();
    Ok(ok(json!({"apps": apps})))
}

async fn get_app(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let mut app = p
        .load_app_json(&id)
        .await?
        .ok_or_else(ApiError::app_not_found)?;
    if matches!(caller, Caller::Host { .. }) {
        p.include_preview(&id, &mut app);
    }
    Ok(ok(app))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SuperuserReq {
    pub email: String,
    pub password: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AppCreateReq {
    id: String,
    /// D51: optional custom FQDNs, routed beside the generated name.
    hostnames: Option<Vec<String>>,
    mode: Option<String>,
    superuser: Option<SuperuserReq>,
    /// D84: the exact PocketBase runtime; default the newest supported.
    pocketbase: Option<String>,
    /// D110: the app's managed-access choice; default is the host's application default.
    managed_access: Option<bool>,
}

/// D84: an exact runtime of this image's catalogue, or `422 unsupported_runtime`.
pub(crate) fn supported_runtime(version: &str) -> Result<String, ApiError> {
    if crate::runtime::is_supported(version) {
        Ok(version.to_string())
    } else {
        Err(unsupported_runtime(version))
    }
}

pub(crate) fn unsupported_runtime(version: &str) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "unsupported_runtime",
        "that PocketBase version is not a supported runtime of this platform",
    )
    .details(json!({
        "requested": version.chars().take(64).collect::<String>(),
        "supported": crate::runtime::supported(),
    }))
}

/// A hostname given by the caller: normalised, or `422 invalid_hostname`.
pub(crate) fn custom_hostnames(names: &[String]) -> Result<Vec<String>, ApiError> {
    if names.len() > db::MAX_APP_HOSTNAMES {
        return Err(ApiError::validation(format!(
            "supply at most {} hostname entries",
            db::MAX_APP_HOSTNAMES
        )));
    }
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let h = validate::normalise_fqdn(n).map_err(|m| {
            ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_hostname", m)
                .details(json!({"hostname": n}))
        })?;
        if !out.contains(&h) {
            out.push(h);
        }
    }
    Ok(out)
}

/// D51: the conflict list for a host-level caller. Ownership is named here because the
/// caller is the authorised operator; anonymous callers never reach these responses.
pub(crate) fn conflicts_json(conflicts: &[db::NameConflict]) -> Value {
    json!({"conflicts": conflicts.iter().map(|c| {
        let (reason, owner) = match &c.reason {
            db::ConflictReason::Management => ("management_host", None),
            db::ConflictReason::Owned(o) => ("owned_by_app", Some(o.clone())),
            db::ConflictReason::LimitReached => ("hostname_limit", None),
            db::ConflictReason::Invalid(_) => ("invalid_hostname", None),
        };
        json!({"app": c.app, "hostname": c.hostname, "reason": reason, "owner": owner})
    }).collect::<Vec<_>>()})
}

fn conflict_message(conflicts: &[db::NameConflict]) -> String {
    let parts: Vec<String> = conflicts
        .iter()
        .map(|c| match &c.reason {
            db::ConflictReason::Management => {
                format!("{} is reserved for management", c.hostname)
            }
            db::ConflictReason::Owned(o) => {
                format!("{} is already routed to app {o:?}", c.hostname)
            }
            db::ConflictReason::LimitReached => format!("{} would exceed the {}-hostname limit for app {:?}; remove an unused hostname first", c.hostname, db::MAX_APP_HOSTNAMES, c.app),
            db::ConflictReason::Invalid(m) => format!("{}: {m}", c.hostname),
        })
        .collect();
    format!("{}; nothing was changed", parts.join("; "))
}

/// The error for a name that cannot be claimed (create, import, add).
pub(crate) fn hostname_conflict_error(conflicts: &[db::NameConflict]) -> ApiError {
    let invalid = conflicts
        .iter()
        .all(|c| matches!(c.reason, db::ConflictReason::Invalid(_)));
    ApiError::new(
        if invalid {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::CONFLICT
        },
        if invalid {
            "invalid_hostname"
        } else {
            "hostname_taken"
        },
        conflict_message(conflicts),
    )
    .details(conflicts_json(conflicts))
}

/// D64: a slot or delete refusal as the API states it.
pub(crate) fn slot_error(e: db::SlotError) -> ApiError {
    match e {
        db::SlotError::Key(k) => key_error(k),
        db::SlotError::NotAllowed => ApiError::forbidden_scope(),
        db::SlotError::LimitReached(max) => ApiError::new(
            StatusCode::CONFLICT,
            "app_limit_reached",
            format!(
                "this key already reaches its limit of {max} apps; delete one it may delete, or ask a host key holder to raise the limit by issuing a new key"
            ),
        ),
    }
}

async fn create_app(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    JsonBody(req): JsonBody<AppCreateReq>,
) -> Result<Response, ApiError> {
    // D64: host keys create as before. An app-set key needs the create duty, and even then
    // custom hostnames and direct superuser provisioning stay host-only.
    let creator = match &caller {
        Caller::Host { .. } => None,
        Caller::Apps {
            key_id, management, ..
        } if management.create => {
            if req.superuser.is_some() || req.hostnames.is_some() || req.managed_access.is_some() {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "forbidden_scope",
                    "an app-creating key cannot set hostnames, provision a superuser or choose managed access; those are host-only",
                ));
            }
            Some(key_id.clone())
        }
        _ => return Err(ApiError::forbidden_scope()),
    };
    validate::app_id(&req.id)
        .map_err(|m| ApiError::validation(m).details(json!({"field": "id"})))?;
    let host_default_mode = if req.mode.is_none() {
        p.db.run(|c| Ok::<_, ApiError>(db::host_settings(c)?.application_defaults.mode))
            .await?
    } else {
        String::new()
    };
    let mode = req.mode.unwrap_or(host_default_mode);
    if Mode::parse(&mode).is_none() {
        return Err(
            ApiError::validation("mode must be on-demand, always-on or disabled")
                .details(json!({"field": "mode"})),
        );
    }
    if let Some(su) = &req.superuser {
        validate::email(&su.email)
            .and_then(|_| validate::superuser_password(&su.password))
            .map_err(|m| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "superuser_invalid", m))?;
    }
    let pocketbase = match &req.pocketbase {
        Some(v) => supported_runtime(v)?,
        None => crate::runtime::latest().to_string(),
    };
    // Creation is detached: a dropped client connection must not leave a half-built app.
    let hostnames = custom_hostnames(&req.hostnames.unwrap_or_default())?;
    let created = tokio::spawn(async move {
        create_app_inner(
            p,
            req.id,
            hostnames,
            mode,
            pocketbase,
            req.superuser,
            creator,
            req.managed_access,
        )
        .await
    });
    created
        .await
        .map_err(|e| ApiError::internal("create app task", e))?
}

/// Reject known conflicts before spending a non-reusable D49 identity on
/// provisioning. Publication rechecks every claim inside its transaction.
pub(crate) async fn reserve_new_app_uid(
    p: &Platform,
    id: &str,
    hostnames: &[String],
) -> Result<u32, ApiError> {
    let (id, names, mgmt) = (
        id.to_owned(),
        hostnames.to_vec(),
        p.cfg.management_host.clone(),
    );
    p.db.run(move |c| {
        db::check_available(c, &id, &names, &mgmt)?;
        db::reserve_app_uid(c)?.ok_or(db::CreateError::NoIdentity)
    })
    .await
    .map_err(create_error)
}

#[allow(clippy::too_many_arguments)]
async fn create_app_inner(
    p: Arc<Platform>,
    id: String,
    hostnames: Vec<String>,
    mode: String,
    pocketbase: String,
    su: Option<SuperuserReq>,
    creator: Option<String>,
    managed_access: Option<bool>,
) -> Result<Response, ApiError> {
    // D110: the explicit choice, else the host default, decided once and snapshotted.
    let managed_access = match managed_access {
        Some(choice) => choice,
        None => {
            p.db.run(|c| {
                Ok::<_, ApiError>(db::host_settings(c)?.application_defaults.managed_access)
            })
            .await?
        }
    };
    // D137: only provisioning needs the runtime now; it is fetched outside the creation lock.
    if su.is_some() || managed_access {
        p.preflight_runtime(&id, &pocketbase, None).await?;
    }
    let _serial = p.create_lock.lock().await;
    // D64: refuse a full or revoked key before any provisioning work is spent; the same
    // check runs again in the publishing transaction.
    if let Some(key) = creator.clone() {
        p.db.run(move |c| Ok::<_, ApiError>(db::check_app_slot(c, &key)))
            .await?
            .map_err(slot_error)?;
    }
    let uid = reserve_new_app_uid(&p, &id, &hostnames).await?;
    // Nothing owns this directory: no DB row exists (checked above, under the creation lock),
    // so a leftover is debris of a crashed creation and is moved aside.
    if let Err(e) = p.create_app_dirs(&id, uid) {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            p.discard_app_dir(&id);
            return Err(ApiError::internal("create app directories", e));
        }
        p.discard_app_dir(&id);
        if let Err(e) = p.create_app_dirs(&id, uid) {
            p.discard_app_dir(&id);
            return Err(ApiError::internal("create app directories", e));
        }
    }
    let human_email = if let Some(su) = su {
        let result = p
            .provisioner
            .provision(
                &p,
                ProvisionRequest {
                    app_id: &id,
                    uid,
                    pocketbase: &pocketbase,
                    email: &su.email,
                    password: &su.password,
                },
            )
            .await;
        if let Err(e) = result {
            drop(su.password);
            p.discard_app_dir(&id);
            return Err(match e {
                ProvisionError::Rejected(m) => {
                    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "superuser_invalid", m)
                }
                ProvisionError::Failed(m) => {
                    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "provisioning_failed", m)
                }
                ProvisionError::Storage(e) => e,
                ProvisionError::Exists | ProvisionError::Required | ProvisionError::Drift => {
                    ApiError::internal("create app", "unexpected provisioning outcome")
                }
            });
        }
        Some((su.email, su.password))
    } else {
        None
    };
    // D110: with managed access on, the app gets its own managed identity at creation; with
    // it off, PocketBase starts stock and no managed account or settings key exists.
    let managed = if managed_access {
        match crate::delegated::provision_new_identity(&p, &id, uid, &pocketbase, &p.app_dir(&id))
            .await
        {
            Ok(sealed) => Some(sealed),
            Err(e) => {
                p.discard_app_dir(&id);
                return Err(e);
            }
        }
    } else {
        None
    };
    let logged_mode = mode.clone();
    let (idc, mgmt) = (id.clone(), p.cfg.management_host.clone());
    let inserted =
        p.db.run(move |c| {
            // The app base may have changed, or another app claimed a name, while PocketBase
            // provisioned the app: the whole routing set is judged again in this transaction.
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let row = db::insert_app_rows(
                &tx,
                &idc,
                &hostnames,
                &mode,
                &mgmt,
                db::AppInsertOptions {
                    uid,
                    pocketbase: &pocketbase,
                    apply_host_defaults: true,
                },
            )
            .map_err(create_error)?;
            if let Some(sealed) = &managed {
                crate::delegated::insert_new_identity(&tx, &idc, sealed)?;
            }
            db::set_managed_access(&tx, &idc, managed_access)?;
            // D64: the app and the creating key's grant publish together or not at all.
            if let Some(key) = &creator {
                db::grant_created_app(&tx, key, &idc).map_err(slot_error)?;
            }
            tx.commit()?;
            Ok::<_, ApiError>(row)
        })
        .await;
    if let Err(e) = inserted {
        p.discard_app_dir(&id);
        return Err(e);
    }
    // D105: the committed app keeps its named superuser sealed.
    let human_email = match human_email {
        Some((email, mut password)) => {
            crate::admin_handoff::remember(&p, &id, &email, &password).await;
            zeroize::Zeroize::zeroize(&mut password);
            Some(email)
        }
        None => None,
    };
    p.reload_routes().await?;
    let mut v = p
        .load_app_json(&id)
        .await?
        .ok_or_else(|| ApiError::internal("created app vanished", id.as_str()))?;
    p.hostlog.event(
        crate::hostlog::APP_CREATED,
        crate::logs::Level::Info,
        format!("{id}: app created"),
        json!({"app_id": id, "mode": logged_mode}),
    );
    if let Some(email) = human_email {
        v["superuser"] = json!({"email": email, "created": true});
    }
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ManagedAccessReq {
    enabled: bool,
}

/// D110: create or remove the app's platform-managed PocketBase access (host only).
async fn put_managed_access(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
    JsonBody(req): JsonBody<ManagedAccessReq>,
) -> Result<Response, ApiError> {
    p.app_row(&id).await?;
    // Detached: the account change and its recorded choice must finish even if the client leaves.
    let (p2, id2) = (p.clone(), id.clone());
    tokio::spawn(
        async move { crate::delegated::change_access(&p2, &id2, req.enabled, &caller).await },
    )
    .await
    .map_err(|e| ApiError::internal("managed access task", e))??;
    p.load_app_json(&id)
        .await?
        .map(ok)
        .ok_or_else(ApiError::app_not_found)
}

/// D135: after a host switch change. Off stops every custom worker, concurrently so
/// one busy app does not keep the others running; on forgets the refused starts.
async fn apply_custom_switch(p: &Arc<Platform>, allow: bool) -> Result<(), ApiError> {
    let apps = p.db.run(|c| db::list_apps(c)).await?;
    let mut tasks = tokio::task::JoinSet::new();
    for app in apps.into_iter().filter(|a| a.custom_runtime) {
        if allow {
            clear_cooldown(p, &app.id, app.port);
            continue;
        }
        let p = p.clone();
        tasks.spawn(async move { p.stop_disallowed_custom(&app.id).await });
    }
    while let Some(done) = tasks.join_next().await {
        match done.map_err(|e| ApiError::internal("custom runtime stop", e))? {
            // A deleted app has no worker left.
            Err(e) if e.code != "app_not_found" => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Refusals while custom runtimes were off must not delay the next start.
fn clear_cooldown(p: &Platform, id: &str, port: u16) {
    p.runtime_for(id, port)
        .cooldown
        .lock()
        .expect("cooldown")
        .clear();
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomRuntimeReq {
    enabled: bool,
}

/// D135: the app's custom-runtime switch (host only).
async fn put_custom_runtime(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
    JsonBody(req): JsonBody<CustomRuntimeReq>,
) -> Result<Response, ApiError> {
    let app = p.app_row(&id).await?;
    if !p.custom_available() {
        return Err(ApiError::validation(
            "custom runtimes are off for this server",
        ));
    }
    // Detached: a disable must finish stopping the worker even if the client leaves.
    tokio::spawn(async move {
        let (idc, on) = (id.clone(), req.enabled);
        p.db.run(move |c| db::set_custom_runtime(c, &idc, on))
            .await?;
        p.hostlog.event(
            crate::hostlog::SETTINGS_CHANGED,
            crate::logs::Level::Info,
            format!(
                "app {id}: custom runtimes {}",
                if on { "on" } else { "off" }
            ),
            json!({"changed": ["custom_runtime"], "app": id, "key_id": caller.key_id()}),
        );
        if on {
            clear_cooldown(&p, &id, app.port);
        } else {
            p.stop_disallowed_custom(&id).await?;
        }
        p.load_app_json(&id)
            .await?
            .map(ok)
            .ok_or_else(ApiError::app_not_found)
    })
    .await
    .map_err(|e| ApiError::internal("custom runtime task", e))?
}

/// D76: a host's dashboard session asks for a one-time code that opens that app's native
/// admin on the app hostname. The code is shown once and only its hash is stored.
async fn mint_admin_access(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    let Caller::Host {
        session: Some(session),
        ..
    } = caller
    else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden_scope",
            "opening the native admin needs a dashboard session, not a bearer key",
        ));
    };
    p.app_row(&id).await?;
    crate::delegated::require_access(&p, &id).await?;
    let code = sessions::new_token();
    let (hash, grant_id, app, session_id) = (
        sessions::hash(&code),
        sessions::new_grant_id(),
        id.clone(),
        session.id,
    );
    let expires = db::fmt(db::now() + time::Duration::seconds(sessions::GRANT_CODE_SECONDS));
    p.db.run(move |c| db::insert_admin_grant(c, &grant_id, &hash, &app, &session_id, &expires))
        .await?;
    eprintln!("app {id}: native admin grant minted");
    let mut resp = (
        StatusCode::CREATED,
        Json(json!({
            "path": format!("{}{code}", sessions::GRANT_PATH_PREFIX),
            "expires_in": sessions::GRANT_CODE_SECONDS,
        })),
    )
        .into_response();
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    Ok(resp)
}

async fn create_superuser(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    JsonBody(mut su): JsonBody<SuperuserReq>,
) -> Result<Response, ApiError> {
    validate::email(&su.email)
        .and_then(|_| validate::superuser_password(&su.password))
        .map_err(|m| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "superuser_invalid", m))?;
    tokio::spawn(async move {
        use zeroize::Zeroize;
        let before = p.app_row(&id).await?;
        let rt = p.runtime_for(&id, before.port);
        let Ok(_op) = rt.op_lock.try_lock() else {
            return Err(p.busy(&id).await);
        };
        let app = p.app_row(&id).await?;
        if app.created_at != before.created_at || app.port != before.port {
            return Err(ApiError::app_not_found());
        }
        if app.lifecycle == "maintenance" {
            return Err(p.busy(&id).await);
        }
        p.preflight_runtime(&id, &app.pocketbase, app.active_version.as_deref())
            .await?;
        let mut worker = rt.worker.lock().await;
        p.drain(&rt).await;
        if let Some(w) = worker.take() {
            drop(p.stop_worker(&rt, w, "superuser_provisioning").await);
        }
        let uid = app
            .uid
            .ok_or_else(|| ApiError::internal("superuser", "missing app identity"))?;
        // An app from before default provisioning gets its managed identity here, once.
        // D71: verified drift of that identity does not block this operation — a host
        // creating a human account does not need the managed credential. The drift was
        // reported and the stored identity is untouched; a rotation repairs it.
        let settings_key = crate::delegated::ensure_identity(&p, &id, uid).await?;
        let result = crate::lifecycle::provision_additional_superuser(
            &p,
            &id,
            uid,
            &app.pocketbase,
            &p.app_dir(&id),
            &su.email,
            &su.password,
            settings_key.as_deref().map(String::as_str),
        )
        .await;
        if result.is_ok() {
            // D105: the latest named superuser is kept sealed.
            crate::admin_handoff::remember(&p, &id, &su.email, &su.password).await;
        }
        su.password.zeroize();
        result.map_err(|e| match e {
            ProvisionError::Exists => ApiError::new(
                StatusCode::CONFLICT,
                "superuser_exists",
                "the native superuser email already exists",
            ),
            ProvisionError::Rejected(m) => {
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "superuser_invalid", m)
            }
            ProvisionError::Storage(e) => e,
            ProvisionError::Required | ProvisionError::Failed(_) => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "provisioning_failed",
                "could not provision the superuser",
            ),
            // D71: drift is reported for the managed identity only. The human step never
            // answers it, so if it ever did the operation failed as a whole.
            ProvisionError::Drift => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "provisioning_failed",
                "could not provision the superuser",
            ),
        })?;
        Ok((
            StatusCode::CREATED,
            Json(json!({"email": su.email, "created": true})),
        )
            .into_response())
    })
    .await
    .map_err(|e| ApiError::internal("superuser task", e))?
}

// ---------------------------------------------------------------- hostnames (D51)

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HostnameReq {
    hostname: String,
}

/// D92: the refusal for a scoped caller that named a host in the host's own range (the
/// effective app base and its subdomains: the generated names and the host's own).
fn hostname_host_range() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "forbidden_scope",
        "a scoped key cannot change a hostname in the app base domain (the generated hostname and its subdomains are the host's own); choose an external name",
    )
}

/// D92: refuse a hostname change by a scoped caller on a name inside the host's range.
/// A host key or dashboard session is never refused here.
fn scoped_hostname_guard(p: &Platform, caller: &Caller, host: &str) -> Result<(), ApiError> {
    match caller {
        Caller::Host { .. } => Ok(()),
        _ if p.in_host_range(host) => Err(hostname_host_range()),
        _ => Ok(()),
    }
}

fn hostname_op_error(e: db::HostnameOpError) -> ApiError {
    use db::HostnameOpError::*;
    match e {
        AppNotFound => ApiError::app_not_found(),
        NotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "hostname_not_found",
            "this hostname is not one of the app's hostnames",
        ),
        Conflict(c) => hostname_conflict_error(&[c]),
        IsPrimary => ApiError::new(
            StatusCode::CONFLICT,
            "hostname_primary",
            "the primary hostname cannot be removed; make another hostname primary first",
        ),
        NotHostRange => hostname_host_range(),
        IsGenerated => ApiError::new(
            StatusCode::CONFLICT,
            "hostname_generated",
            "the generated hostname always routes; change the app base to move it",
        ),
        TooMany => ApiError::validation(format!(
            "an app routes at most {} hostnames",
            db::MAX_APP_HOSTNAMES
        )),
        Db(e) => ApiError::internal("database", e),
    }
}

/// Run one hostname change as a detached task (a dropped client cannot cancel it half
/// way), swap the routing table, and answer with the app. The operation
/// reports whether anything actually changed (D120: an idempotent re-add
/// or re-primary is a no-op and logs nothing).
async fn hostname_change<F>(
    p: Arc<Platform>,
    id: String,
    op: F,
) -> Result<(Response, bool), ApiError>
where
    F: FnOnce(&mut rusqlite::Connection) -> Result<bool, db::HostnameOpError> + Send + 'static,
{
    tokio::spawn(async move {
        let changed = p.db.run(op).await.map_err(hostname_op_error)?;
        p.reload_routes().await?;
        let v = p
            .load_app_json(&id)
            .await?
            .ok_or_else(ApiError::app_not_found)?;
        Ok((ok(v), changed))
    })
    .await
    .map_err(|e| ApiError::internal("hostname task", e))?
}

/// D134: a change to an app's hostnames or variables, in the host log. Names only, never a value.
fn log_app_updated(p: &Platform, id: &str, mut fields: Value) {
    fields["app_id"] = json!(id);
    let what = fields["change"]
        .as_str()
        .unwrap_or_default()
        .replace('_', " ");
    p.hostlog.event(
        crate::hostlog::APP_UPDATED,
        crate::logs::Level::Info,
        format!("{id}: app updated ({what})"),
        fields,
    );
}

async fn add_hostname(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<HostnameReq>,
) -> Result<Response, ApiError> {
    let host = custom_hostnames(&[req.hostname])?.remove(0);
    scoped_hostname_guard(&p, &caller, &host)?;
    let mgmt = p.cfg.management_host.clone();
    let idc = id.clone();
    let host_for_op = host.clone();
    let (resp, changed) = hostname_change(p.clone(), id.clone(), move |c| {
        db::add_hostname(c, &idc, &host_for_op, &mgmt)
    })
    .await?;
    if changed {
        log_app_updated(
            &p,
            &id,
            json!({"change": "hostname_added", "hostname": host}),
        );
    }
    Ok(resp)
}

async fn remove_hostname(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    Path((id, hostname)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let host = validate::normalise_fqdn(&hostname).map_err(|_| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "hostname_not_found",
            "this hostname is not one of the app's hostnames",
        )
    })?;
    scoped_hostname_guard(&p, &caller, &host)?;
    let scoped = !matches!(caller, Caller::Host { .. });
    let idc = id.clone();
    let host_for_op = host.clone();
    let platform = p.clone();
    let (resp, changed) = hostname_change(p.clone(), id.clone(), move |c| {
        db::remove_hostname(c, &idc, &host_for_op, scoped, |h| platform.in_host_range(h))
    })
    .await?;
    if changed {
        log_app_updated(
            &p,
            &id,
            json!({"change": "hostname_removed", "hostname": host}),
        );
    }
    Ok(resp)
}

async fn set_primary_hostname(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<HostnameReq>,
) -> Result<Response, ApiError> {
    let host = custom_hostnames(&[req.hostname])?.remove(0);
    scoped_hostname_guard(&p, &caller, &host)?;
    let scoped = !matches!(caller, Caller::Host { .. });
    let idc = id.clone();
    let host_for_op = host.clone();
    let platform = p.clone();
    let (resp, changed) = hostname_change(p.clone(), id.clone(), move |c| {
        db::set_primary_hostname(c, &idc, &host_for_op, scoped, |h| platform.in_host_range(h))
    })
    .await?;
    if changed {
        log_app_updated(
            &p,
            &id,
            json!({"change": "primary_hostname_changed", "hostname": host}),
        );
    }
    Ok(resp)
}

pub(crate) fn create_error(e: db::CreateError) -> ApiError {
    match e {
        db::CreateError::AppExists => ApiError::new(
            StatusCode::CONFLICT,
            "app_exists",
            "an app with this id already exists",
        ),
        db::CreateError::Hostnames(conflicts) => hostname_conflict_error(&conflicts),
        db::CreateError::TooManyHostnames => ApiError::validation(format!(
            "an app routes at most {} hostnames",
            db::MAX_APP_HOSTNAMES
        )),
        db::CreateError::NoIdentity => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "no app identity is available (D49 range exhausted)",
        ),
        db::CreateError::NoPort => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "no worker port is available",
        ),
        db::CreateError::Db(e) => ApiError::internal("database", e),
    }
}

#[derive(serde::Deserialize)]
struct DeleteQuery {
    confirm: Option<String>,
}

async fn delete_app(
    State(p): State<Arc<Platform>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<DeleteQuery>,
) -> Result<Response, ApiError> {
    // D64: an app-set key deletes only an app it reaches and only with the delete duty.
    let deleter = match &caller {
        Caller::Host { .. } => None,
        Caller::Apps {
            key_id, management, ..
        } if management.delete => Some(key_id.clone()),
        _ => return Err(ApiError::forbidden_scope()),
    };
    let by = caller.key_id().map(str::to_string);
    let idc = id.clone();
    if p.db.run(move |c| db::get_app(c, &idc)).await?.is_none() {
        return Err(ApiError::app_not_found());
    }
    if q.confirm.as_deref() != Some(id.as_str()) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "confirmation_mismatch",
            "pass ?confirm=<id> with the exact app id to confirm permanent deletion",
        ));
    }
    let task = tokio::spawn(async move {
        let _serial = p.create_lock.lock().await;
        let row =
            p.db.run({
                let id = id.clone();
                move |c| db::get_app(c, &id)
            })
            .await?
            .ok_or_else(ApiError::app_not_found)?;
        let rt = p.runtime_for(&row.id, row.port);
        let Ok(_guard) = rt.op_lock.clone().try_lock_owned() else {
            return Err(ApiError::busy(
                p.load_app_json(&id)
                    .await?
                    .and_then(|v| v.get("state").cloned()),
            ));
        };
        let idc = id.clone();
        // D64: re-check the key against the stored row in the same step that starts deletion.
        p.db.run(move |c| {
            if let Some(key) = &deleter {
                db::check_app_delete(c, key, &idc).map_err(slot_error)?;
            }
            db::mark_deleting(c, &idc)?;
            Ok::<_, ApiError>(())
        })
        .await?;
        p.reload_routes().await?;
        let done = p.finish_deletion(&id).await?;
        p.hostlog.event(
            crate::hostlog::APP_DELETED,
            crate::logs::Level::Info,
            format!("{id}: app deleted"),
            json!({"app_id": id, "key_id": by}),
        );
        Ok(ok(
            json!({"id": id, "deleted": true, "worker_stopped": done.worker_stopped, "keys_removed": done.keys_removed}),
        ))
    });
    task.await
        .map_err(|e| ApiError::internal("delete app task", e))?
}

// ---------------------------------------------------------------- variables

const SETTINGS_NOW: &[&str] = &[
    "PLATFORM_MODE",
    "PLATFORM_IDLE_TIMEOUT",
    "PLATFORM_EXEC_TIMEOUT",
    "PLATFORM_ADMIN_UI",
    "PLATFORM_STORAGE_ALLOWANCE",
    "PLATFORM_EGRESS",
    "PLATFORM_LAN_EGRESS",
    "PLATFORM_MEMORY_LIMIT",
    "PLATFORM_NOTIFY",
];
/// D11/D35/D37/D66: settings that change how a worker is started, so a running worker
/// restarts. LAN egress restarts too: established connections are dropped and the next
/// connect is decided by the new policy, both for a grant and for a revocation.
const RUNTIME_SETTINGS: &[&str] = &[
    "PLATFORM_EGRESS",
    "PLATFORM_LAN_EGRESS",
    "PLATFORM_MEMORY_LIMIT",
];
const MIN_ALLOWANCE: u64 = 1024 * 1024;
/// D37: 64 MiB (PocketBase idles at ~30 MiB RSS) to 1 TiB, or `unlimited`.
const MIN_MEMORY_LIMIT: u64 = 64 * 1024 * 1024;

fn valid_memory_limit(v: &str) -> bool {
    v == "unlimited"
        || (!v.starts_with('+')
            && v.parse::<u64>()
                .is_ok_and(|n| (MIN_MEMORY_LIMIT..=(1u64 << 40)).contains(&n)))
}

fn valid_allowance(v: &str) -> bool {
    v == "unlimited"
        || (!v.starts_with('+')
            && v.parse::<u64>()
                .is_ok_and(|n| (MIN_ALLOWANCE..=(1u64 << 50)).contains(&n)))
}
fn variables_json(p: &Platform, app: &db::AppRow, rows: &[db::VarRow]) -> Vec<Value> {
    let _ = p;
    let by_name: HashMap<&str, &db::VarRow> = rows.iter().map(|r| (r.name.as_str(), r)).collect();
    let mut out = Vec::new();
    for name in SETTINGS_NOW.iter().copied() {
        let (value, at) = match by_name.get(name) {
            Some(r) => (r.value.clone().unwrap_or_default(), r.updated_at.clone()),
            None => (
                match name {
                    "PLATFORM_MODE" => "on-demand".into(),
                    "PLATFORM_EXEC_TIMEOUT" => DEFAULT_EXEC_SECONDS.to_string(),
                    "PLATFORM_ADMIN_UI" => "off".into(),
                    "PLATFORM_STORAGE_ALLOWANCE" | "PLATFORM_MEMORY_LIMIT" => "unlimited".into(),
                    "PLATFORM_EGRESS" | "PLATFORM_LAN_EGRESS" => "off".into(),
                    "PLATFORM_NOTIFY" => "on".into(),
                    _ => DEFAULT_IDLE_SECONDS.to_string(),
                },
                app.created_at.clone(),
            ),
        };
        out.push(json!({"name": name, "secret": false, "value": value, "reserved": true, "read_only": false, "updated_at": at}));
    }
    // D72: the platform-set public URL is shown, never writable (`read_only`). Its value is what
    // the next start publishes; `null` when no valid primary was found (the variable is unset).
    let url = crate::lifecycle::primary_public_url(&app.hostnames);
    out.push(json!({
        "name": crate::naming::public_url_env(), "secret": false,
        "value": if url.is_empty() { Value::Null } else { json!(url) },
        "reserved": true, "read_only": true, "updated_at": app.created_at,
    }));
    for r in rows
        .iter()
        .filter(|r| !validate::is_reserved_prefix(&r.name))
    {
        out.push(json!({
            "name": r.name, "secret": r.secret, "value": if r.secret { Value::Null } else { json!(r.value) },
            "reserved": false, "read_only": false, "updated_at": r.updated_at,
        }));
    }
    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    out
}

async fn load_vars(p: &Platform, id: &str) -> Result<(db::AppRow, Vec<db::VarRow>), ApiError> {
    let idc = id.to_string();
    let (app, rows) =
        p.db.run(move |c| {
            Ok::<_, rusqlite::Error>((db::get_app(c, &idc)?, db::list_variables(c, &idc)?))
        })
        .await?;
    match app {
        Some(a) if a.lifecycle != "deleting" => Ok((a, rows)),
        _ => Err(ApiError::app_not_found()),
    }
}

async fn list_variables(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let (app, rows) = load_vars(&p, &id).await?;
    Ok(ok(json!({"variables": variables_json(&p, &app, &rows)})))
}

fn reserved_err(name: &str, status: StatusCode, code: &'static str, msg: &str) -> ApiError {
    ApiError::new(status, code, msg.to_string()).details(json!({"name": name}))
}

/// Validate one `PLATFORM_*` entry and turn it into the stored operation.
pub(crate) fn reserved_change(name: &str, entry: &Value) -> Result<db::VarChange, ApiError> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    if name == "PLATFORM_HOSTNAME" {
        return Err(reserved_err(
            name,
            unprocessable,
            "unsupported_setting",
            "PLATFORM_HOSTNAME no longer exists: hostnames are managed with POST/DELETE /api/v1/apps/{id}/hostnames and PUT /api/v1/apps/{id}/primary-hostname (D51)",
        ));
    }
    if !SETTINGS_NOW.contains(&name) {
        return Err(reserved_err(
            name,
            unprocessable,
            "reserved_variable",
            "the PLATFORM_ prefix is reserved for platform settings and this name is not one",
        ));
    }
    let set = |v: String| db::VarChange {
        name: name.into(),
        op: db::VarOp::Set {
            plain_len: v.len(),
            value: Some(v),
            sealed: None,
            secret: false,
        },
    };
    if entry.is_null() {
        // Deleting a platform setting resets it to its default.
        return Ok(match name {
            "PLATFORM_MODE" => set("on-demand".into()),
            "PLATFORM_ADMIN_UI" | "PLATFORM_EGRESS" | "PLATFORM_LAN_EGRESS" => set("off".into()),
            "PLATFORM_NOTIFY" => set("on".into()),
            _ => db::VarChange {
                name: name.into(),
                op: db::VarOp::Delete,
            },
        });
    }
    let w = parse_write(entry)?;
    if w.secret {
        return Err(reserved_err(
            name,
            unprocessable,
            "validation_failed",
            "platform settings cannot be secret",
        ));
    }
    match name {
        "PLATFORM_MODE" if Mode::parse(&w.value).is_none() => Err(reserved_err(
            name,
            unprocessable,
            "validation_failed",
            "PLATFORM_MODE must be on-demand, always-on or disabled",
        )),
        "PLATFORM_IDLE_TIMEOUT"
            if !w
                .value
                .parse::<u64>()
                .is_ok_and(|n| (1..=86400).contains(&n))
                || w.value.starts_with('+') =>
        {
            Err(reserved_err(
                name,
                unprocessable,
                "validation_failed",
                "PLATFORM_IDLE_TIMEOUT is a whole number of seconds from 1 to 86400",
            ))
        }
        "PLATFORM_EXEC_TIMEOUT"
            if !w
                .value
                .parse::<u64>()
                .is_ok_and(|n| (1..=MAX_EXEC_SECONDS).contains(&n))
                || w.value.starts_with('+') =>
        {
            Err(reserved_err(
                name,
                unprocessable,
                "validation_failed",
                "PLATFORM_EXEC_TIMEOUT is a whole number of seconds from 1 to 600",
            ))
        }
        "PLATFORM_ADMIN_UI" => match crate::access::AdminUi::parse(&w.value) {
            Ok(_) => Ok(set(w.value.trim().to_string())),
            Err(m) => Err(reserved_err(
                name,
                unprocessable,
                "validation_failed",
                &format!("PLATFORM_ADMIN_UI {m}"),
            )),
        },
        "PLATFORM_EGRESS" if !matches!(w.value.as_str(), "off" | "on") => Err(reserved_err(
            name,
            unprocessable,
            "validation_failed",
            "PLATFORM_EGRESS must be off or on",
        )),
        // D66: LAN egress is a separate, per-app opt-in on top of egress. It is accepted
        // while egress is off (the pair simply allows nothing); the dashboard hides it
        // then, and the broker never consults it without egress.
        "PLATFORM_LAN_EGRESS" if !matches!(w.value.as_str(), "off" | "on") => Err(reserved_err(
            name,
            unprocessable,
            "validation_failed",
            "PLATFORM_LAN_EGRESS must be off or on",
        )),
        "PLATFORM_NOTIFY" if !matches!(w.value.as_str(), "off" | "on") => Err(reserved_err(
            name,
            unprocessable,
            "validation_failed",
            "PLATFORM_NOTIFY must be on or off",
        )),
        "PLATFORM_MEMORY_LIMIT" if !valid_memory_limit(&w.value) => Err(reserved_err(
            name,
            unprocessable,
            "validation_failed",
            "PLATFORM_MEMORY_LIMIT is `unlimited` or a whole number of bytes from 67108864 to 1099511627776",
        )),
        "PLATFORM_STORAGE_ALLOWANCE" if !valid_allowance(&w.value) => Err(reserved_err(
            name,
            unprocessable,
            "validation_failed",
            "PLATFORM_STORAGE_ALLOWANCE is `unlimited` or a whole number of bytes from 1048576",
        )),
        _ => Ok(set(w.value)),
    }
}

struct Write {
    value: String,
    secret: bool,
}
fn parse_write(entry: &Value) -> Result<Write, ApiError> {
    let obj = entry.as_object().ok_or_else(|| {
        ApiError::bad_request(
            "each variable is null (delete) or {\"value\": string, \"secret\": bool}",
        )
    })?;
    if let Some(k) = obj
        .keys()
        .find(|k| !matches!(k.as_str(), "value" | "secret"))
    {
        return Err(ApiError::bad_request(format!(
            "unknown field {k:?} in a variable"
        )));
    }
    let value = obj
        .get("value")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("a variable needs a string `value`"))?
        .to_string();
    let secret = match obj.get("secret") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ApiError::bad_request("`secret` must be a boolean")),
    };
    Ok(Write { value, secret })
}

async fn patch_variables(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> Result<Response, ApiError> {
    let Some(Value::Object(vars)) = body.get("variables") else {
        return Err(ApiError::bad_request(
            "expected {\"variables\": {NAME: {value, secret} | null}}",
        ));
    };
    if body.len() != 1 || vars.is_empty() || vars.len() > 500 {
        return Err(ApiError::bad_request(
            "`variables` must hold between 1 and 500 entries and nothing else may be sent",
        ));
    }
    let app_key_id = match caller {
        Caller::App { key_id, .. } | Caller::Apps { key_id, .. } => Some(key_id),
        _ => None,
    };
    // Pass 1: the central rule for app keys, before any other validation (D5).
    if app_key_id.is_some()
        && let Some(name) = vars.keys().find(|n| validate::is_reserved_prefix(n))
    {
        return Err(reserved_err(
            name,
            StatusCode::FORBIDDEN,
            "reserved_variable",
            "app keys cannot write PLATFORM_ settings",
        ));
    }
    let mut changes = Vec::new();
    for (name, entry) in vars {
        validate::variable_name(name)
            .map_err(|m| ApiError::validation(m).details(json!({"name": name})))?;
        if name.starts_with(RESERVED_VAR_PREFIX) {
            changes.push(reserved_change(name, entry)?);
            continue;
        }
        // Deleting is always allowed for a name the platform refuses to set: a
        // launcher-controlled row can only have been written by an older version, it is
        // never passed to a worker (`Platform::worker_env` skips it), and deleting must stay
        // possible or such a row could never be removed.
        if entry.is_null() {
            changes.push(db::VarChange {
                name: name.clone(),
                op: db::VarOp::Delete,
            });
            continue;
        }
        if validate::is_launcher_controlled(name) {
            return Err(reserved_err(
                name,
                StatusCode::UNPROCESSABLE_ENTITY,
                "reserved_variable",
                "this name is controlled by the launcher and cannot be set",
            ));
        }
        // D43: the gateway states the resolved client address to the worker under this name;
        // an app must not be able to replace that channel.
        if crate::access::is_worker_channel_name(name) {
            return Err(reserved_err(
                name,
                StatusCode::UNPROCESSABLE_ENTITY,
                "reserved_variable",
                "this name carries the client address the gateway resolves and cannot be set",
            ));
        }
        let w = parse_write(entry)?;
        changes.push(ordinary_change(&p, &id, name, w.value, w.secret)?);
    }
    // Keep the operation lock and finish the restart even if the client disconnects.
    tokio::spawn(apply_app_variables(p, id, changes, app_key_id))
        .await
        .map_err(|e| ApiError::internal("variable patch task", e))?
}

pub(crate) fn ordinary_change(
    p: &Platform,
    id: &str,
    name: &str,
    mut value: String,
    secret: bool,
) -> Result<db::VarChange, ApiError> {
    use zeroize::Zeroize;
    if let Err(m) = validate::variable_value(&value) {
        value.zeroize();
        return Err(ApiError::validation(m).details(json!({"name": name})));
    }
    let plain_len = value.len();
    let (value, sealed) = if secret {
        let sealed = p.crypto.seal(value.as_bytes(), &crypto::aad(id, name));
        value.zeroize();
        (None, Some(sealed))
    } else {
        (Some(value), None)
    };
    Ok(db::VarChange {
        name: name.into(),
        op: db::VarOp::Set {
            value,
            sealed,
            secret,
            plain_len,
        },
    })
}

async fn apply_app_variables(
    p: Arc<Platform>,
    id: String,
    changes: Vec<db::VarChange>,
    app_key_id: Option<String>,
) -> Result<Response, ApiError> {
    let (app, _) = load_vars(&p, &id).await?;
    let rt = p.runtime_for(&app.id, app.port);
    let Ok(_guard) = rt.op_lock.clone().try_lock_owned() else {
        return Err(ApiError::busy(
            p.load_app_json(&id)
                .await?
                .and_then(|v| v.get("state").cloned()),
        ));
    };
    // D11: a variable the active release requires cannot be deleted (checked under the lock,
    // so the active release cannot change meanwhile).
    let (app, _) = load_vars(&p, &id).await?;
    if let Some(active) = app.active_version.clone() {
        let (idc, v) = (id.clone(), active.clone());
        let required =
            p.db.run(move |c| db::get_release(c, &idc, &v))
                .await?
                .and_then(|r| serde_json::from_str::<crate::release::Manifest>(&r.manifest).ok())
                .map(|m| m.required_variables)
                .unwrap_or_default();
        if let Some(ch) = changes
            .iter()
            .find(|c| matches!(c.op, db::VarOp::Delete) && required.contains(&c.name))
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "required_variable",
                "the active release requires this variable; set a new value instead of deleting it",
            )
            .details(json!({"name": ch.name, "version": active})));
        }
    }
    let ordinary_changed = changes
        .iter()
        .any(|c| !validate::is_reserved_prefix(&c.name));
    // D30: the mode this patch writes, if any, and the mode it replaces.
    let new_mode = changes.iter().find_map(|c| match (&c.op, c.name.as_str()) {
        (db::VarOp::Set { value: Some(v), .. }, "PLATFORM_MODE") => Mode::parse(v),
        _ => None,
    });
    let (old_mode, runtime_changed, changed_names) = {
        let (_, rows) = load_vars(&p, &id).await?;
        let old = |name: &str| {
            rows.iter()
                .find(|r| r.name == name)
                .and_then(|r| r.value.clone())
        };
        let mode = old("PLATFORM_MODE")
            .as_deref()
            .and_then(Mode::parse)
            .unwrap_or(Mode::OnDemand);
        // D35/D37: a worker setting that really changes value restarts a running worker once.
        let runtime_changed = changes.iter().any(|c| {
            RUNTIME_SETTINGS.contains(&c.name.as_str())
                && match &c.op {
                    db::VarOp::Set { value, .. } => *value != old(&c.name),
                    db::VarOp::Delete => old(&c.name).is_some_and(|v| v != "unlimited"),
                }
        });
        // D120: which entries really change, by name only (never a value,
        // secret or otherwise). A set to the current plain value —
        // including a reserved setting's effective default — and a
        // delete of an absent name are no-ops and log nothing. A
        // secret set always counts: sealed values cannot be compared
        // without decrypting them, and the name alone leaks nothing.
        let effective_default = |name: &str| -> Option<String> {
            Some(match name {
                "PLATFORM_MODE" => "on-demand".to_string(),
                "PLATFORM_EXEC_TIMEOUT" => DEFAULT_EXEC_SECONDS.to_string(),
                "PLATFORM_ADMIN_UI" | "PLATFORM_EGRESS" | "PLATFORM_LAN_EGRESS" => {
                    "off".to_string()
                }
                "PLATFORM_STORAGE_ALLOWANCE" | "PLATFORM_MEMORY_LIMIT" => "unlimited".to_string(),
                "PLATFORM_NOTIFY" => "on".to_string(),
                "PLATFORM_IDLE_TIMEOUT" => DEFAULT_IDLE_SECONDS.to_string(),
                _ => return None,
            })
        };
        let changed_names: Vec<String> = changes
            .iter()
            .filter_map(|c| {
                let existing = rows.iter().find(|r| r.name == c.name);
                let changed = match &c.op {
                    db::VarOp::Delete => existing.is_some(),
                    db::VarOp::Set { value, secret, .. } => {
                        if *secret {
                            true
                        } else {
                            let old_plain: Option<String> = match existing {
                                Some(r) if !r.secret => r.value.clone(),
                                Some(_) => None,
                                None => effective_default(&c.name),
                            };
                            old_plain.as_deref() != value.as_deref()
                        }
                    }
                };
                changed.then(|| c.name.clone())
            })
            .collect();
        (mode, runtime_changed, changed_names)
    };
    let idc = id.clone();
    let applied =
        p.db.run(move |c| db::apply_variables(c, &idc, &changes, app_key_id.as_deref()))
            .await;
    if let Err(e) = applied {
        return Err(patch_error(&p, &id, e).await);
    }
    p.reload_routes().await?;
    if changed_names
        .iter()
        .any(|name| name == "PLATFORM_STORAGE_ALLOWANCE")
    {
        p.sample_storage(&id, "allowance_change").await;
    }
    // D134: the variables committed (a later restart failure still leaves
    // them saved, which the response says with `committed: true`). Only
    // names are logged — a secret variable's name, never its value.
    if !changed_names.is_empty() {
        log_app_updated(
            &p,
            &id,
            json!({"change": "variables", "variables": changed_names}),
        );
    }
    if let Some(m) = new_mode.filter(|m| *m != old_mode) {
        rt.manually_stopped
            .store(false, std::sync::atomic::Ordering::Release);
        p.log_event(
            &id,
            crate::events::Event::ModeChanged,
            crate::logs::Level::Info,
            format!("mode changed from {} to {}", old_mode.as_str(), m.as_str()),
            json!({"from": old_mode.as_str(), "to": m.as_str()}),
        );
    }
    // D30: becoming `disabled` drains ordinary requests (≤ 5 s) and stops the worker.
    let disabling = new_mode == Some(Mode::Disabled) && old_mode != Mode::Disabled;
    // D11: a running worker restarts once, through the activation path, when an ordinary
    // variable changed; platform settings apply without a restart; dormant apps stay dormant.
    let outcome = if disabling {
        rt.stop_preview(&p.hostlog, "disabled").await;
        match p.stop_for_mode(&id, &rt).await {
            Ok(true) => Ok("stopped"),
            Ok(false) => Ok("dormant"),
            Err(e) => return Err(e),
        }
    } else if (ordinary_changed || runtime_changed)
        && new_mode.unwrap_or(old_mode) != Mode::Disabled
    {
        p.restart_for_variables(&id, &rt).await
    } else if rt.runtime_name() == "stopped" {
        Ok("dormant")
    } else {
        Ok("not_needed")
    };
    let (app, rows) = load_vars(&p, &id).await?;
    let mode = rows
        .iter()
        .find(|r| r.name == "PLATFORM_MODE")
        .and_then(|r| r.value.clone())
        .unwrap_or_else(|| "on-demand".into());
    let variables = variables_json(&p, &app, &rows);
    match outcome {
        Ok(outcome) => Ok(ok(json!({
            "variables": variables,
            "restart": {"outcome": outcome},
            "state": p.state_json(&app, &mode),
        }))),
        Err(errors) => Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "restart_failed",
            "the variables were saved, but the app did not start again with them; fix them and patch again",
        )
        .details(json!({
            "committed": true,
            "variables": variables,
            "errors": errors.iter().map(|e| json!({"version": e.version, "stage": e.stage, "message": e.message})).collect::<Vec<_>>(),
        }))
        .state(p.state_json(&app, &mode))),
    }
}

async fn patch_error(p: &Platform, id: &str, e: db::PatchError) -> ApiError {
    use db::PatchError::*;
    match e {
        Key(error) => key_error(error),
        AppNotFound => ApiError::app_not_found(),
        Busy(_) => ApiError::busy(
            p.load_app_json(id)
                .await
                .ok()
                .flatten()
                .and_then(|v| v.get("state").cloned()),
        ),
        TooLarge(n) => ApiError::validation("the app's variables would exceed 256 KiB in total")
            .details(json!({"total_bytes": n, "limit_bytes": validate::MAX_APP_VARIABLE_BYTES})),
        Db(e) => ApiError::internal("database", e),
    }
}

// ---------------------------------------------------------------- releases and activation

pub(crate) fn app_key_of(caller: &Caller) -> Option<String> {
    match caller {
        Caller::App { key_id, .. } | Caller::Apps { key_id, .. } => Some(key_id.clone()),
        _ => None,
    }
}

async fn list_releases(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(ok(p.list_releases(&id).await?))
}

async fn download_release(
    State(p): State<Arc<Platform>>,
    Path((id, version)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let (file, len) = p.release_archive(&id, &version).await?;
    Ok(crate::backup::attachment(
        file,
        len,
        "application/gzip",
        &format!("{id}-{version}.tar.gz"),
    ))
}

/// D23: the upload body is read within 120 s and is at most the archive limit.
const UPLOAD_READ: Duration = Duration::from_secs(120);

/// D58: the optional plain-text release note rides in a header, so the raw ZIP body and
/// every existing upload caller stay exactly as they were. The value is opaque data:
/// it is never rendered, interpreted or evaluated, only stored and shown as text.
fn notes_invalid() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "release_notes_invalid",
        "release notes must be 1–1000 characters of single-line text with no control characters",
    )
}

async fn upload_release(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Result<Response, ApiError> {
    let media = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase());
    let format = match media.as_deref() {
        Some("application/zip") => crate::release::ArchiveFormat::Zip,
        Some("application/gzip" | "application/x-gzip") => crate::release::ArchiveFormat::TarGzip,
        Some("application/x-tar") => crate::release::ArchiveFormat::Tar,
        _ => {
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "send the raw archive with Content-Type: application/zip, application/gzip (.tar.gz), or application/x-tar",
            ));
        }
    };
    let base = if let Some(header) = req.headers().get("x-release-base") {
        let bad = || ApiError::bad_request("invalid release base for plain tar upload");
        let mut fields = header.to_str().map_err(|_| bad())?.split_ascii_whitespace();
        let version = fields.next().ok_or_else(bad)?;
        crate::validate::release_version(version).map_err(|_| bad())?;
        let hash = fields.next().ok_or_else(bad)?;
        let replace: Vec<String> = fields.map(str::to_owned).collect();
        if format != crate::release::ArchiveFormat::Tar
            || replace.iter().any(|d| {
                d != crate::release::SOURCE_DIR
                    && !crate::release::NATIVE_DIRS.contains(&d.as_str())
            })
        {
            return Err(bad());
        }
        Some(crate::release::Base {
            version: version.into(),
            hash: hash.into(),
            replace,
        })
    } else {
        None
    };
    let limit = crate::release::LIMITS.archive_bytes as usize;
    let too_large = || {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "release archives are limited to 64 MiB",
        )
        .details(json!({"archive_bytes": limit}))
    };
    // D58: refused before the body is read, so an over-long or malformed note costs nothing.
    let note = req
        .headers()
        .get(NOTES_HEADER)
        .map(|v| v.to_str().map_err(|_| notes_invalid()))
        .transpose()?;
    let note = crate::release::clean_notes(note).map_err(|_| notes_invalid())?;
    let declared = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit as u64) {
        return Err(too_large());
    }
    // Unknown apps are refused before the body is read.
    let idc = id.clone();
    let app =
        p.db.run(move |c| db::get_app(c, &idc))
            .await?
            .filter(|a| a.lifecycle != "deleting")
            .ok_or_else(ApiError::app_not_found)?;
    // Hold through detached inspection and extraction, including client cancellation.
    let permit = p.upload_slots.clone().try_acquire_owned().map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "capacity",
            "all release upload slots are busy",
        )
    })?;
    let body = tokio::time::timeout(UPLOAD_READ, to_bytes(req.into_body(), limit))
        .await
        .map_err(|_| ApiError::bad_request("the archive was not received within 120 s"))?
        .map_err(|_| too_large())?;
    if body.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "archive_invalid",
            "the request body is empty",
        ));
    }
    let key = app_key_of(&caller);
    // Detached: a dropped connection never leaves a half-published release.
    let (created, v) = tokio::spawn(async move {
        let _permit = permit;
        p.upload_from_base(app, key, body, note, format, base).await
    })
    .await
    .map_err(|e| ApiError::internal("upload task", e))??;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(v)).into_response())
}

async fn delete_release(
    State(p): State<Arc<Platform>>,
    Path((id, version)): Path<(String, String)>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    let key = app_key_of(&caller);
    tokio::spawn(async move { p.delete_release(&id, &version, key).await })
        .await
        .map_err(|e| ApiError::internal("release deletion task", e))??;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_active(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(ok(p.active_view(&id).await?))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivateReq {
    version: String,
}

async fn activate(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
    JsonBody(req): JsonBody<ActivateReq>,
) -> Result<Response, ApiError> {
    if validate::release_version(&req.version).is_err() {
        return Err(ApiError::bad_request(
            "version must match ^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$ without `..`",
        ));
    }
    let key = app_key_of(&caller);
    let v = p.activate(id, req.version, key).await?;
    Ok(ok(v))
}
