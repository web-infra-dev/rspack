import generation from "./generation.js";
import { x } from "./barrels/b.js";

import.meta.webpackHot.accept("./generation.js");

it("should expand every barrel in an export * cycle once a local export is used", async () => {
	expect(x).toBe("x");
	const start = generation;
	const d = import("./d.js");
	await NEXT_HMR_DEFERRED();
	expect((await d).default).toBe("c");
	expect(generation).toBe(start + 1);
	const e = import("./e.js");
	await NEXT_HMR_DEFERRED();
	expect((await e).default).toBe("z");
	expect(generation).toBe(start + 2);
});
