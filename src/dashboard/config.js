/* Dashboard configuration seam (Phase 7).
 *
 * authMode "session" (the default now that the D10 session endpoints are
 * served): the host key is exchanged once at POST /api/v1/sessions for an
 * HttpOnly cookie; the key itself is never stored and a reload resumes the
 * session. "bearer" keeps the earlier mode (key held in tab memory only; a
 * reload signs out) for a platform build without sessions.
 * Served as its own script (never inline) so the dashboard CSP needs no
 * unsafe-inline.
 */
window.DASHBOARD_CONFIG = { authMode: "session" };
