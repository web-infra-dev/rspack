import * as ns from "./barrel";

it("should invalidate a captured re-export when its origin becomes live", () => {
	const descriptor = Object.getOwnPropertyDescriptor(ns, "value");
	expect(typeof descriptor.get).toBe(WATCH_STEP === "0" ? "undefined" : "function");
	expect(ns.value).toBe(1);
	ns.update();
	expect(ns.value).toBe(WATCH_STEP === "0" ? 1 : 2);
});
