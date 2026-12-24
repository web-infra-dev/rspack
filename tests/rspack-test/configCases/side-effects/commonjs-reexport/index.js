import { format, version } from "./lib.cjs";
import { format as forwardedFormat, version as forwardedVersion } from "./facade.js";

it("should preserve a JSON property re-exported by a side-effect-free CommonJS module", () => {
	expect(version).toBe("1.2.0");
});

it("should preserve a function re-exported by a side-effect-free CommonJS module", () => {
	expect(format("a")).toBe("<a>");
});

it("should preserve CommonJS values through an ESM re-export", () => {
	expect(forwardedFormat("b")).toBe("<b>");
	expect(forwardedVersion).toBe("1.2.0");
});
