import { leafA, leafB, subA, subB } from "./pkg/index.js";
import { leaf2A, leaf2B } from "./pkg/only-leaf-barrel.js";
import { cycA, cycB } from "./pkg/cycle-a.js";

it("should resolve exports added after star target pruning", () => {
	expect(leafA).toBe("leafA");
	expect(leafB).toBe("leafB");
	expect(subA).toBe("subA");
	expect(subB).toBe("subB");
	expect(leaf2A).toBe("leaf2A");
	expect(leaf2B).toBe("leaf2B");
	expect(cycA).toBe("cycA");
	expect(cycB).toBe("cycB");

	const built = new Set(__STATS__.modules.map(m => m.name));
	expect(built.has("./pkg/unused.js")).toBe(false);

	const rebuilt = new Set(__STATS__.modules.filter(m => m.built).map(m => m.name));
	expect(rebuilt.has("./index.js")).toBe(true);
	expect(rebuilt.has("./pkg/leafB.js")).toBe(true);
	expect(rebuilt.has("./pkg/index.js")).toBe(false);
	expect(rebuilt.has("./pkg/only-leaf-barrel.js")).toBe(false);
	expect(rebuilt.has("./pkg/cycle-a.js")).toBe(false);
});
