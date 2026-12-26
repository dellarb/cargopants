// Helper for _platform_cron.pb.js (D36). Writes only below the worker's own temp directory.
const HANDLER = "__platform_cron_job:";
const WRAPPER = "__platform_cron_wrapper:";
const LOCK = "__platform_cron_wrapping";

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

function find(id) {
  return $app.cron().jobs().find((j) => j.id() === id);
}

// Wrap each app job that is not wrapped yet (same id and expression), including jobs added or
// replaced after startup, so a run leaves a marker while it executes. PocketBase still decides
// when a job runs and runs it.
function wrap() {
  const store = $app.store();
  const token = $security.randomString(12);
  // One wrapper at a time (requests and jobs run concurrently); whoever skips tries again on
  // the next request or report.
  if (store.getOrSet(LOCK, () => token) !== token) {
    return;
  }
  try {
    const self = JSON.stringify(__hooks + "/_platform_cron.js");
    for (const job of $app.cron().jobs()) {
      const id = job.id();
      if (id.startsWith("__pb") || id.startsWith("__platform")) {
        continue;
      }
      const ours = store.get(WRAPPER + id);
      // The second look narrows the window in which a concurrent cronRemove or cronAdd of
      // this id would be undone by re-adding the job.
      if ((ours && ours === job) || find(id) !== job) {
        continue;
      }
      // Keyed by id so replacing a job does not grow the store. The lock keeps our own wrapper
      // from ever being stored as the handler.
      store.set(HANDLER + id, job);
      cronAdd(id, job.expression(), "function () { require(" + self + ").run(" + JSON.stringify(id) + "); }");
      store.set(WRAPPER + id, find(id));
    }
  } finally {
    store.remove(LOCK);
  }
}

function write(name, phase, jobs) {
  const d = dir();
  const tmp = d + "/report-" + $security.randomString(12) + ".tmp";
  $os.writeFile(tmp, JSON.stringify({ v: 1, phase: phase, jobs: jobs }), 0o600);
  $os.rename(tmp, d + "/" + name);
}

function report(phase) {
  // Look again after writing: a concurrent, older report may have landed last.
  for (let i = 0; i < 5; i++) {
    const jobs = list();
    const written = signature(jobs);
    write(phase === "first" ? "first.json" : "report.json", phase, jobs);
    $app.store().set("__platform_cron_signature", written);
    if (phase === "first" || signature(list()) === written) {
      return;
    }
  }
}

// Cheap check after every request and job run: wrap new jobs, and rewrite the report only when
// the registrations changed.
function check() {
  wrap();
  if ($app.store().get("__platform_cron_signature") !== signature(list())) {
    report("tick");
  }
}

module.exports = {
  report: report,
  check: check,

  first() {
    wrap();
    report("first");
    $app.store().set("__platform_cron_reported", true);
  },

  run(id) {
    const job = $app.store().get(HANDLER + id);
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
        // Publish what this run added or removed before the run stops being visible.
        check();
      } catch (err) {
        $app.logger().warn("scheduled job report failed", "error", String(err));
      }
      try {
        $os.remove(marker);
      } catch (_) {}
    }
  },
};
