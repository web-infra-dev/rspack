#!/usr/bin/env bash
set -euo pipefail

# Rstest and each worker's Rust pools can see every CPU on a shared host.
# Sample from the allowed CPUs so concurrent jobs do not all use the first cores.
allowed_cpus() {
  local first last
  awk '/^Cpus_allowed_list:/ { print $2 }' /proc/self/status |
    tr ',' '\n' |
    while IFS=- read -r first last; do
      seq "$first" "${last:-$first}"
    done
}

max_cpus=$1
shift
cpus=$(allowed_cpus | shuf -n "$max_cpus" | paste -sd, -)
exec taskset -c "$cpus" "$@"
