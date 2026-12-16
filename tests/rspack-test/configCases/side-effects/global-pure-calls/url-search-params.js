import { effects } from "./effects";

export * from "./value";

new URLSearchParams({
	[Symbol.iterator]() {
		effects.push("url-search-params");
		return {
			next() {
				return { done: true };
			}
		};
	}
});
