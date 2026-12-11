/* Dashboard configuration seam (Phase 7, slice one).
 *
 * authMode "bearer" is the mode that works against the implemented API today:
 * the host key is kept in tab memory only. The second slice flips this to
 * "session" once POST /api/v1/sessions (D10) is served; api.js already
 * implements that client. Do not flip it before then — session sign-in fails
 * honestly with a "not available yet" error until the backend lands.
 * Served as its own script (never inline) so the dashboard CSP needs no
 * unsafe-inline.
 */
window.DASHBOARD_CONFIG = { authMode: "bearer" };
