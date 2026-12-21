import fallback, { value } from "selected";

export { default as promises } from "fs-promises";
export * as ns from "selected";
export * as missing from "missing";
export { value };
export function readLocal() {
  return [value, fallback.value];
}
