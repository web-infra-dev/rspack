#!/usr/bin/env bash
set -euo pipefail

# Rstest and each worker's Rust pools can see every CPU on a shared host.
# Sample from the allowed CPUs so concurrent jobs do not all use the first cores.
allowed_cpus() {
  local range
  for range in $(awk '/^Cpus_allowed_list:/ { gsub(/,/, " ", $2); print $2 }' /proc/self/status); do
    seq "${range%-*}" "${range#*-}"
  done
}

cpus=$(allowed_cpus | shuf -n 8 | paste -sd, -)
exec taskset -c "$cpus" "$@"
