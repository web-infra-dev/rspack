import lib from "./lib.cjs";

export function parenthesizedDefault() {
  let count = 0
  count++
  (lib.ok && count++)
  return count;
}
