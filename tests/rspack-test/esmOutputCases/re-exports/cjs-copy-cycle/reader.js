import * as early from "./replace.cjs?early";
import source from "./replace.cjs?early";
export { early };
export const readEarly = () => early;
source.replace();
