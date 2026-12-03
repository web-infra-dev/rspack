import * as usedMod from "./used-mod";
import * as unusedMod from "./unused-mod";

export const usedFn = usedMod.usedFn;
export const deadFromUsedMod = usedMod.deadFn;
export const deadFromUnusedMod = unusedMod.deadModuleFn;
