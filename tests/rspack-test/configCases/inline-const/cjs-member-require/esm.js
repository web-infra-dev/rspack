import { DEBUG } from "./flags";

export function read() {
  if (DEBUG) {
    require("./cold");
  }
  return DEBUG;
}
