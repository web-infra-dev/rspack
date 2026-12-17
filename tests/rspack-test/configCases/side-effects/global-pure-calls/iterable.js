import { effects } from "./effects";

export const iterable = {
	[Symbol.iterator]() {
		effects.push("pattern-iterator");
		return {
			next() {
				return { done: true };
			}
		};
	}
};
