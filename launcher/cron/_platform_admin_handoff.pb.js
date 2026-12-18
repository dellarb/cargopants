/// Image-owned, composed next to the release's hooks ONLY as a spike (opt-in `ADMIN_HANDOFF`,
/// default off). It mints a short-lived, non-refreshable native PocketBase superuser token for
/// the record the gateway names, and is inert unless the gateway started this worker with its
/// per-start random key. It never mints for app input: only a request carrying that key is
/// answered, and the subject comes from the worker's own environment, not the request.
///
/// The token is returned in the response body to the gateway's server-side call. It never
/// appears in a URL, a log line, or a referrer; nothing here writes it anywhere.
routerAdd("POST", "/_/handoff/token", (e) => {
  const key = $os.getenv("PB_ADMIN_HANDOFF_KEY");
  const subject = $os.getenv("PB_ADMIN_HANDOFF_SUBJECT");
  if (!key || !subject) {
    return e.json(404, { message: "not found" });
  }
  if (e.request.header.get("X-PB-Handoff") !== key) {
    return e.json(403, { message: "forbidden" });
  }
  let rec;
  try {
    rec = $app.findRecordById("_superusers", subject);
  } catch (err) {
    return e.json(404, { message: "not found" });
  }
  if (!rec) {
    return e.json(404, { message: "not found" });
  }
  // 120 s: short enough that a copied token is useless quickly; the dashboard revalidates it.
  const seconds = 120;
  const token = rec.newStaticAuthToken(seconds * 1e9);
  return e.json(200, {
    token: token,
    expires_in: seconds,
    record: {
      id: rec.id,
      collectionId: rec.collectionId,
      collectionName: "_superusers",
      email: rec.getString("email"),
      verified: rec.getBool("verified"),
    },
  });
});
