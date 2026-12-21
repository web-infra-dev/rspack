export function read() {
  const { rs } = require('@rstest/core');
  return rs.requireActual('./only-resolvable-at-runtime');
}
