export * as ns from "./a.cjs";
export * as mirror from "./a.cjs";
export { x } from "./a.cjs";
import * as captured from "./replace.cjs";
import source from "./replace.cjs";
export { captured };
export const readCaptured = () => captured;
source.replace();
