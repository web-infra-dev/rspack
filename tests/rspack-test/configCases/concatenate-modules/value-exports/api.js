import { base } from "./base";

let count = 1;
export { count as counter };
export default count;
export { current as active, update as advance } from "./base";
export const before = base;
export const increment = () => ++count;
export const read = () => base + 2;
