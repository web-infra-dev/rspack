import * as ns from "./lib.cjs";
import { answer } from "./other.cjs";
export * as otherAlias from "./other.cjs";
export const readShared = () => ({ ns, answer });
