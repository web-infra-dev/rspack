export * as ns from "./lib.cjs";
export * as number from "./number.cjs";
export * as other from "./number.cjs?other";
import * as captured from "./replace.cjs";
import source from "./replace.cjs";
export { captured };
export const read = () => captured;
source.replace();
