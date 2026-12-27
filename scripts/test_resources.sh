# Shared by test.sh and standalone Docker wrappers. Units are MiB.
test_cpus=${TEST_CPUS:-$(nproc 2>/dev/null || getconf _NPROCESSORS_ONLN 2>/dev/null || true)}
test_ram=${TEST_RAM_MB:-$(awk '/^MemTotal:/ {print int($2/1024)}' /proc/meminfo 2>/dev/null || true)}
test_cpus=${test_cpus:-1}
test_ram=${test_ram:-4096}
rust_image=platform-rust-ci:1.90
for value in "$test_cpus" "$test_ram" "${TEST_E2E_JOBS:-1}" "${TEST_READY_JOBS:-1}" "${TEST_SCRATCH_MB:-1}"; do
  [[ $value =~ ^[1-9][0-9]*$ ]] || { echo "invalid test resource value: $value" >&2; exit 2; }
done
test_limits() {
  local mb=$1
  [[ $mb =~ ^[1-9][0-9]*$ ]] || { echo "invalid test memory: $mb" >&2; exit 2; }
  limits=(--memory "${mb}m" --memory-swap "${mb}m")
  scratch=()
  case ${TEST_TMPFS:-1} in
    1) scratch=(--tmpfs "/tmp:exec,nosuid,nodev,size=${TEST_SCRATCH_MB:-$((mb/2))}m") ;;
    0) ;;
    *) echo "TEST_TMPFS must be 0 or 1" >&2; exit 2 ;;
  esac
}

release_test_image() {
  local tag
  [ -s "$1" ] || return 0
  read -r tag < "$1" || return 0
  [[ $tag =~ ^platform-test-run:[0-9a-f-]{36}$ ]] || return 0
  docker image rm --no-prune "$tag" >/dev/null
}
