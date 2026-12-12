import { current } from "./consumer";

import.meta.webpackHot.accept("./consumer");

it("should stop refreshing an ESM binding after switching to require", async () => {
	expect(current).toBe(1);
	await NEXT_HMR();
	expect(current).toBe(1);
	await NEXT_HMR();
	expect(current).toBe(2);
});
