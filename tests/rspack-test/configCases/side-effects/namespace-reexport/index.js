import "./unused-facade";
import { usedFn } from "./facade";
import { deadFnUsed } from "./used-mod";
import { keepAlive } from "./defer-facade";

it("should prune unused ESM namespace member re-exports and preserve deferred namespace evaluation", () => {
	expect(usedFn()).toBe(42);
	expect(deadFnUsed).toBe(false);
	expect(keepAlive).toBe("ok");
	expect(globalThis.__deferredNamespaceEvaluated).toBe(true);
	delete globalThis.__deferredNamespaceEvaluated;

	expect(
		__STATS__.modules.find(m => m.name.includes("unused-mod.js"))
	).toEqual(
		expect.objectContaining({
			orphan: true
		})
	);
	expect(
		__STATS__.modules.find(m => m.name.includes("unused-facade.js"))
	).toEqual(
		expect.objectContaining({
			orphan: true
		})
	);
});
