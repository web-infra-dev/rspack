import * as ns from "./lib.cjs";
import { other } from "./barrel.js";
export { ns, other };
export { value } from "./lib.cjs";
export { named } from "./star.cjs";
export const read = () => ({ ns, other });
export const load = () => import("./consumer.js").then(m => m.readShared());
