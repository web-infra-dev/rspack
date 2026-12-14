import { read } from "./consumer";
import { value } from "./dep";
import defer * as ns from "./dep";

import.meta.webpackHot.accept("./consumer");
import.meta.webpackHot.accept("./dep");

it("should refresh eager and deferred bindings after switching to import defer", async () => {
	expect([read(), value, ns.value]).toEqual([1, 1, 1]);
	await NEXT_HMR();
	expect(read()).toBe(1);
	await NEXT_HMR();
	expect([read(), value, ns.value]).toEqual([2, 2, 2]);
});

it("should load deferred imports through either runtime receiver", () => {
	const id = require.resolve("./dep");
	const loader = __webpack_require__;
	const context = { r: loader, zO: loader.zO };
	expect(loader.zO(id, 8).a.value).toBe(value);
	expect(context.zO(id, 8).a.value).toBe(value);
});
