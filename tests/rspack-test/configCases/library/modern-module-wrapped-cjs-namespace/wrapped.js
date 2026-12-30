import * as ns from "./a.cjs";
export { ns };
export const left = ns;
export { x as copied } from "./a.cjs";
export const readWrapped = () => ns;
export * as early from "./replace.cjs?early";
