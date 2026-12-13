// Helper for _platform_cron.pb.js (D36). Writes only below the worker's own temp directory.
const PREFIX = "__platform_cron_job:";

function dir() {
  const d = $os.getenv("TMPDIR") + "/.platform-cron";
  $os.mkdirAll(d, 0o700);
  return d;
}

function list() {
  return $app.cron().jobs().map((j) => ({ id: j.id(), expression: j.expression() }));
}

function signature(jobs) {
  return jobs.map((j) => j.id + " " + j.expression).sort().join("\n");
}

function report(phase) {
  const d = dir();
  const jobs = list();
  $app.store().set("__platform_cron_signature", signature(jobs));
  const tmp = d + "/report-" + $security.randomString(12) + ".tmp";
  $os.writeFile(tmp, JSON.stringify({ v: 1, phase: phase, jobs: jobs }), 0o600);
  $os.rename(tmp, d + (phase === "first" ? "/first.json" : "/report.json"));
}

module.exports = {
  report: report,

  // Cheap per-request check: rewrite the report only when the registrations changed.
  check() {
    if ($app.store().get("__platform_cron_signature") !== signature(list())) {
      report("tick");
    }
  },

  // Wrap each app job (same id and expression) so a run leaves a marker while it executes,
  // then publish the list. PocketBase still decides when a job runs and runs it.
  first() {
    const self = JSON.stringify(__hooks + "/_platform_cron.js");
    for (const j of $app.cron().jobs()) {
      const id = j.id();
      if (id.startsWith("__pb") || id.startsWith("__platform") || $app.store().has(PREFIX + id)) {
        continue;
      }
      $app.store().set(PREFIX + id, j);
      cronAdd(id, j.expression(), "function () { require(" + self + ").run(" + JSON.stringify(id) + "); }");
    }
    report("first");
    $app.store().set("__platform_cron_reported", true);
  },

  run(id) {
    const job = $app.store().get(PREFIX + id);
    // The marker is written before the first statement of app code, so a run that is
    // already underway always shows up before anything in it can return.
    const marker = dir() + "/run-" + $security.randomString(12);
    $os.writeFile(marker, JSON.stringify({ id: id }), 0o600);
    try {
      if (job) {
        job.run();
      }
    } finally {
      try {
        $os.remove(marker);
      } catch (_) {}
    }
  },
};
