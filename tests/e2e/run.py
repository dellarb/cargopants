"""Runs the e2e groups and writes a JSON report. Usage: run.py [group ...] (default: all)."""
import json
import os
import platform
import sys
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

GROUPS = {"launcher": "test_launcher", "gateway": "test_gateway", "platform": "test_platform", "releases": "test_releases", "phase3": "test_phase3", "phase4": "test_phase4", "phase5": "test_phase5", "dashboard": "test_dashboard", "notifications": "test_notifications", "phase10": "test_phase10", "clientaddress": "test_client_address", "stockcompat": "test_stock_compat", "hostnames": "test_hostnames", "backups": "test_backups", "runtimes": "test_runtimes", "mail": "test_mail"}

# Fan-out shards used by scripts/test.sh's parallel full run: each name is one
# container holding only the listed tests from the module. `phase4` stays a
# single selectable group (direct e2e.sh runs, `--suite e2e phase4`, and the
# TEST_PARALLEL=0 / TEST_E2E_JOBS=1 serial fallback run every phase4 test in
# one container), but the four scheduled-job tests each wait out a
# wall-clock minute boundary (40-105 s, by each test's setup budget in
# test_phase4.due_after) plus a real PocketBase job run, so back-to-back
# they cost ~300 s of e2e wall — nearly the whole suite.
# Sharding them into separate containers runs those waits concurrently; the
# native-log regression (D82) waits out the same dormant interval, so it has a
# shard of its own for the same reason; the
# tests are independent (own gateway, own data dir, dynamic ports), and the
# equality of the shard partition with the module is what keeps coverage
# unchanged: every phase4 test runs exactly once across the shards.
# Shards are deliberately excluded from the default all-groups run above:
# including both a group and its shards there would run tests twice.
#
# The gateway/notifications/phase3/releases shards (fan-out packing,
# 2026-12-13) split out each module's one long test from its remainder:
# `test_pb2_regressions_through_the_api` (~19 s of the gateway group's ~32 s),
# the notifications delivery mega-test (~24 s of ~25 s), the phase3 eviction
# test (~10 s of ~23 s) and the releases interrupted-client test (~8.5 s of
# ~14 s), measured in `.scratch/test-logs/run-20261213T132042-3630820/tests.txt`.
# As single-test containers they start at t=0 under the fan-out's
# longest-first launch order instead of queueing behind the scheduled shards,
# and the remainder containers pack into the slots the minute-boundary waits
# leave idle. Like the phase4 shards, each module's shards partition it
# exactly once; the whole group stays selectable for direct runs.
SHARDS = {
    # Keep the real cron wait in the fast gate. Launch it immediately so
    # other containers can work while the apps wait for the next UTC tick.
    "runtimes-cron": ("test_runtimes", ["Runtimes.test_every_runtime_keeps_the_web_and_job_surface_the_platform_relies_on"]),
    "runtimes-rest": ("test_runtimes", [
        "Runtimes.test_an_empty_cache_offline_fails_visibly_and_a_cached_runtime_needs_no_network",
        "Runtimes.test_an_upgrade_can_keep_the_active_release",
        "Runtimes.test_archives_carry_their_runtime_across_hosts",
        "Runtimes.test_custom_release",
        "Runtimes.test_security_regressions_hold_on_every_runtime",
        "Runtimes.test_two_apps_run_different_runtimes_with_independent_lifecycles",
        "Runtimes.test_upgrade_succeeds_and_a_failed_upgrade_puts_everything_back",
    ]),
    "phase4-egress": ("test_phase4", ["Egress"]),
    "phase4-scheduled-reconcile": ("test_phase4", ["ScheduledJobs.test_runtime_jobs_follow_the_current_registrations_and_named_zones_load"]),
    "phase4-scheduled-timezone": ("test_phase4", ["ScheduledJobs.test_a_cron_timezone_is_followed_by_pocketbase_and_never_slept_through"]),
    "phase4-scheduled-default": ("test_phase4", ["ScheduledJobs.test_default_off_known_schedule_stays_awake_and_runs_unscheduled_sleeps"]),
    "phase4-scheduled-monitor": ("test_phase4", ["ScheduledJobs.test_wake_monitor_reports_readiness_lead_and_changes_nothing"]),
    "phase4-scheduled-gated": ("test_phase4", ["ScheduledJobs.test_sleep_allowed_discovery_wake_completion_restart_and_fallback"]),
    "phase4-scheduled-close": ("test_phase4", ["ScheduledJobs.test_a_schedule_started_worker_closes_when_its_job_ends_not_on_the_idle_timeout"]),
    "phase4-scheduled-native-log": ("test_phase4", ["ScheduledJobs.test_a_native_log_read_while_dormant_leaves_no_gateway_owned_sqlite_files"]),
    "phase4-memory": ("test_phase4", ["MemoryLimit"]),
    "gateway-pb2": ("test_gateway", ["GatewayLifecycle.test_pb2_regressions_through_the_api"]),
    "gateway-rest": ("test_gateway", [
        "GatewayLifecycle.test_app_boundaries",
        "GatewayLifecycle.test_provisioning_logs_launcher_failure_before_fifo_open",
        "GatewayCapacityAndEviction",
    ]),
    "notifications-delivery": ("test_notifications", ["Notifications.test_delivery_cooldown_toggle_failure_isolation_and_no_leaks"]),
    "notifications-rest": ("test_notifications", ["Notifications.test_routine_events_and_changes_are_logged_and_not_sent"]),
    "phase3-eviction": ("test_phase3", ["LifecycleAndResources.test_eviction_modes_durability_restart_and_resources"]),
    "phase3-rest": ("test_phase3", [
        "DashboardPolicy",
        "Logs",
        "HostLog",
        "LifecycleAndResources.test_disabling_drains_an_in_flight_request_and_the_exec_timeout_applies",
        "LifecycleAndResources.test_storage_protections_reactive_flag_and_the_raised_file_cap",
        "LifecycleAndResources.test_bursts_slow_downloads_and_files_over_2_gib_work",
    ]),
    "releases-interrupted": ("test_releases", ["ReleaseFlows.test_interrupted_client_reads_the_outcome_from_get_active"]),
    "releases-rest": ("test_releases", [
        "ReleaseFlows.test_agent_drives_an_app_end_to_end_and_recovers_code",
        "ReleaseFlows.test_activation_under_concurrent_traffic_drains_and_never_replays",
        "ReleaseFlows.test_activation_stops_sse_without_waiting_for_the_drain_deadline",
        "ReleaseFlows.test_large_uploads_and_backups_do_not_stay_in_gateway_memory",
        "ReleaseFlows.test_gateway_crash_mid_activation_and_restarts_keep_state",
    ]),
    # The backups group's two minute-boundary tests (scheduled archive then
    # rotation ~120 s; the restore rebuild waits for a schedule too ~60 s) are
    # serial in one container and alone set the group's wall. As separate
    # containers those waits overlap; the cheap remainder packs into a slot
    # the waits leave idle. They partition the module exactly once, like the
    # other module shards (the whole `backups` group stays selectable).
    "backups-scheduled": ("test_backups", ["LocalBackups.test_scheduled_backup_and_restore_round_trip"]),
    "backups-restore": ("test_backups", ["LocalBackups.test_restore_rebuilds_a_missing_or_damaged_release"]),
    # The two real-restic tests are the longest fast e2e tests (36.7 s + 23.7 s
    # in run-20261223T172627-56936): each drives a restic-rest-server and a
    # gateway through ~25 restic invocations, at ~0.67 s per restic start.
    # They are independent (own gateway, own data dir, own restic-rest-server
    # on a free_port, fresh tmpfs /data per container) so they run as their own
    # containers concurrently with each other and with the short remainder.
    "backups-restic-recovery": ("test_backups", ["LocalBackups.test_remote_restic_and_clean_host_recovery"]),
    "backups-restic-identity": ("test_backups", ["LocalBackups.test_remote_backup_identity_and_retention"]),
    "backups-rest": ("test_backups", [
        "LocalBackups.test_importing_an_archive_on_an_app_attaches_it_to_that_app",
        "LocalBackups.test_pre_activation_backup_and_a_failed_one_blocks_activation",
    ]),
}

SELECTABLE = {**GROUPS, **SHARDS}


class TimedResult(unittest.TextTestResult):
    """TextTestResult that also records each test's wall time.

    The layered runner (scripts/test_report.py) files these into tests.txt,
    so a slow group can be broken down per test from the run folder alone —
    no re-run to find where the time went. Timing only; results, output and
    exit behaviour are the stock result's.
    """

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.test_seconds = {}
        self._started_at = {}

    def startTest(self, test):
        super().startTest(test)
        self._started_at[test.id()] = time.monotonic()

    def stopTest(self, test):
        started = self._started_at.pop(test.id(), None)
        if started is not None:
            self.test_seconds[test.id()] = round(time.monotonic() - started, 3)
        super().stopTest(test)


def main():
    wanted = sys.argv[1:] or list(GROUPS)
    report = {"architecture": platform.machine(), "kernel": platform.release(), "groups": {}}
    ok = True
    for name in wanted:
        entry = SELECTABLE[name]
        if isinstance(entry, tuple):
            module, selections = entry
            suite = unittest.defaultTestLoader.loadTestsFromNames(
                [f"{module}.{selection}" for selection in selections])
        else:
            suite = unittest.defaultTestLoader.loadTestsFromName(entry)
        started = time.time()
        result = unittest.TextTestRunner(verbosity=2, buffer=False, resultclass=TimedResult).run(suite)
        report["groups"][name] = {
            "tests": result.testsRun, "failures": len(result.failures), "errors": len(result.errors),
            "skipped": len(result.skipped), "seconds": round(time.time() - started, 1),
            "test_seconds": result.test_seconds,
        }
        ok &= result.wasSuccessful()
    report["passed"] = ok
    print(json.dumps(report, indent=2), flush=True)
    out = os.environ.get("E2E_REPORT")
    if out:
        Path(out).write_text(json.dumps(report, indent=2) + "\n")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
