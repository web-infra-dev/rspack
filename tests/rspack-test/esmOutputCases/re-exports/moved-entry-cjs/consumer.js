import * as ns from "./lib.cjs";
import * as sharedOther from "./other.cjs";
export const readShared = () => ({ ns, answer: Reflect.get(sharedOther, "answer") });
