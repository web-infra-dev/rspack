import "./tla-await";
import "./tla-for-await";
import "./tla-class-computed";
import nonTla from "./non-tla-cjs";
import state from "./state";

state.order.push("index");

it("should treat modules with top-level await as ESM and wait for them", async () => {
	expect(state.order[state.order.length - 1]).toBe("index");
	expect(state.order.slice(0, 3).sort()).toEqual([
		"tla-await",
		"tla-class-computed",
		"tla-for-await"
	]);
	expect(state.results.awaitExpr).toEqual({
		topThis: undefined,
		strictThis: undefined,
		hasModule: true
	});
	expect(state.results.forAwait).toEqual({
		topThis: undefined,
		strictThis: undefined,
		items: ["a", "b"]
	});
	expect(state.results.classComputed).toEqual({
		topThis: undefined,
		value: "ok"
	});
});

it("should keep non-top-level await modules as CommonJS", async () => {
	expect(nonTla.topThisIsExports).toBe(true);
	expect(nonTla.sloppyThisDefined).toBe(true);
	expect(nonTla.awaitCall).toBe(42);
	expect(await nonTla.asyncFn()).toBe(1);
	expect(await nonTla.asyncArrow()).toBe(2);
	const holder = new nonTla.Holder();
	expect(await holder.method()).toBe(3);
	expect(await holder.field()).toBe(4);
});
