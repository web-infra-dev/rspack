import { state } from "./state.js";
import { UNUSED } from "./barrel.js";

export { LIMIT } from "./barrel.js";
state.outer = true;

export function unused() {
  return UNUSED;
}
