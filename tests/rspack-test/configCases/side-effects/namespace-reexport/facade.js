import * as usedMod from "./used-mod";
import * as unusedMod from "./unused-mod";
import * as flaggedMod from "./cjs-flagged-esm.cjs";

export const usedFn = usedMod.usedFn;
export const deadFromUsedMod = usedMod.deadFn;
export const deadFromUnusedMod = unusedMod.deadModuleFn;
export const usedFlagged = flaggedMod.usedVal;
export const deadFromFlaggedMod = flaggedMod.deadVal;

const localFn = /*#__PURE__*/ usedMod.deadHelper();
export const deadFromLocalCall = /*#__PURE__*/ localFn(usedMod.deadFn);
