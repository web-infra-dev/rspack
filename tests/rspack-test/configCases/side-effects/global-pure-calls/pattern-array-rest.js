import { effects } from "./effects";

export * from "./value";

const [...[{ boxed }]] = [
	{
		get boxed() {
			effects.push("pattern-array-rest");
			return 1;
		}
	}
];
