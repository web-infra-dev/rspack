import * as ns from "./lib.cjs";
import { other } from "./barrel.js";
export { ns, other };
export const read = () => ({ ns, other });
