import { effects } from "./effects";

export * from "./value";

const extra = {
	[Symbol.iterator]() {
		effects.push("map-spread");
		return {
			next() {
				return { done: true };
			}
		};
	}
};

new Map([[1, 2], ...extra]);
