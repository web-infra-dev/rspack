export function fallback() {
  function bar() { return 7; }
  if (false) return INVALID;
  return RUN();
}
