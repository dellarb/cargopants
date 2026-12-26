/// Image-owned, copied next to the release's hooks by the platform (D36). It reports
/// PocketBase's own cron registrations so the platform can wake this app before a job is due,
/// and marks running jobs so the app stays awake until they finish. It schedules nothing.

// First request a worker serves (the platform's readiness check): every startup registration,
// including those made in onBootstrap handlers, exists by now. After every request, a changed
// registration list (a job added, changed or removed) is reported at once; the platform also
// sends such a request just before it would stop an idle worker.
routerUse((e) => {
  const cron = require(`${__hooks}/_platform_cron.js`);
  if (!$app.store().has("__platform_cron_reported")) {
    cron.first();
  }
  try {
    return e.next();
  } finally {
    cron.check();
  }
});

// While awake: report again each minute so jobs registered elsewhere (e.g. by a timer) are noticed.
cronAdd("__platform_cron_report__", "* * * * *", () => {
  const cron = require(`${__hooks}/_platform_cron.js`);
  cron.check();
  cron.report("tick");
});
