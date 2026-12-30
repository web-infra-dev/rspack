import * as inactive from "./usage.cjs?bridge";
import * as active from "./lib.cjs?bridge";

const { default: lib } = inactive;
export function unused() {
	return lib.unused;
}
export const used = inactive.used;

const { default: other } = active;
export function greet(name) {
	return other.greet(name);
}
