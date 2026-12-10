import { callDirect, callReexported } from "./calls";

it("should keep the call wrapper in sync with the CommonJS export", () => {
	expect(callDirect()).toBe(WATCH_STEP === "0" ? "free" : "undefined");
	expect(callReexported()).toBe(WATCH_STEP === "0" ? "free" : "undefined");
});

it("should render the call wrapper only for exports that read this", () => {
	const source = require("fs").readFileSync(__filename, "utf-8");
	expect(source).toContain("CONCATENATED MODULE: ./calls.js");
	const wrapped =
		source.match(/\(0,\s*(?:direct|reexport)(?:\/\*[^*]*\*\/)?\./g) || [];
	expect(wrapped.length).toBe(WATCH_STEP === "0" ? 0 : 2);
});
