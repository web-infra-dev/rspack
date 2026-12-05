import { depValue } from "./dep";

globalThis.__pureEntryDepValue = depValue;

export const unusedInPureEntry = "UNUSED_IN_PURE_ENTRY_MARKER";
