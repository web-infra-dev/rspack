import cjs from "./cjs.js";
export * as strictCjsNs from "./cjs.js";

export function callStrictCjs() {
	return cjs.who();
}
