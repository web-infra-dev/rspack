import { direct } from "./direct";
import { reexported } from "./reexport";

it("should keep the call wrapper in sync with the CommonJS export", () => {
	expect(direct()).toBe(WATCH_STEP === "0" ? "free" : "undefined");
	expect(reexported()).toBe(WATCH_STEP === "0" ? "free" : "undefined");
});

it("should render the call wrapper only for exports that read this", () => {
	const source = require("fs").readFileSync(__filename, "utf-8");
	const wrapped = source.match(/\(0,\s*_(?:direct|reexport)__/g) || [];
	expect(wrapped.length).toBe(WATCH_STEP === "0" ? 0 : 2);
});
