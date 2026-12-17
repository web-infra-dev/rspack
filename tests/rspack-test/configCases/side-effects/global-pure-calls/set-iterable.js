import { effects } from "./effects";

export * from "./value";

new Set({
	[Symbol.iterator]() {
		effects.push("set-iterable");
		return {
			next() {
				return { done: true };
			}
		};
	}
});
