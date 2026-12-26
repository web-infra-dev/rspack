import * as path from "virtual-path";

export { basename } from "virtual-path";
export function readBasename() {
  return path.basename;
}
export { value, increment } from "./dep.js";
export const marker = 1;
export * as promises from "fs-promises";
export { F_OK } from "fs-constants";
