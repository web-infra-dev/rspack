import { effects } from "./effects";

export * from "./value";

const [boxed] = [
	...{
		[Symbol.iterator]() {
			effects.push("pattern-array-spread");
			return {
				next() {
					return { done: true };
				}
			};
		}
	}
];
