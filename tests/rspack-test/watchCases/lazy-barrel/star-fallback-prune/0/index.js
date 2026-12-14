import { leafA, subA } from "./pkg/index.js";
import { leaf2A } from "./pkg/only-leaf-barrel.js";
import { cycA } from "./pkg/cycle-a.js";

it("should prune non-barrel star targets and handle them becoming barrels later", () => {
	expect(leafA).toBe("leafA");
	expect(subA).toBe("subA");
	expect(leaf2A).toBe("leaf2A");
	expect(cycA).toBe("cycA");

	const built = new Set(__STATS__.modules.map(m => m.name));
	expect(built.has("./pkg/unused.js")).toBe(false);
	expect(built.has("./pkg/subB.js")).toBe(false);
	if (WATCH_STEP === "1") {
		expect(built.has("./pkg/leafB.js")).toBe(false);
		const rebuilt = new Set(__STATS__.modules.filter(m => m.built).map(m => m.name));
		expect(rebuilt.has("./pkg/leaf.js")).toBe(true);
		expect(rebuilt.has("./pkg/index.js")).toBe(false);
		expect(rebuilt.has("./pkg/only-leaf-barrel.js")).toBe(false);
		expect(rebuilt.has("./pkg/cycle-a.js")).toBe(false);
	}
});
