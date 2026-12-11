import { current } from "./pkg/barrel.js";
import { current as direct } from "./pkg/target/index.js";
import { read } from "./other.js";

it("should forward names only to the current export * target", () => {
	expect(direct).toBe("old");
	expect(current).toBe(WATCH_STEP === "0" ? "old" : "new");
	expect(read()).toBe(WATCH_STEP === "3" ? "later" : undefined);

	const built = new Set(__STATS__.modules.filter(m => m.built).map(m => m.name));
	if (WATCH_STEP === "2") {
		expect(built.has("./pkg/target/index.js")).toBe(true);
		expect(built.has("./pkg/barrel.js")).toBe(false);
	}
	if (WATCH_STEP === "3") {
		expect(built.has("./other.js")).toBe(true);
		expect(built.has("./pkg/barrel.js")).toBe(false);
		expect(built.has("./pkg/target/index.js")).toBe(false);
	}
});
