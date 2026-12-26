import { format, readAnswer, version } from "./lib.cjs";
import { format as forwardedFormat, version as forwardedVersion } from "./facade.js";
import * as namespace from "./namespace.js";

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

it("should keep dependencies of an unused CommonJS re-export that still executes", () => {
	expect(readAnswer()).toBe(42);
});

it("should skip the ESM facade for both imports and named re-exports", () => {
	// Reading the whole namespace keeps its named re-exports in the bundle.
	expect({ ...namespace }).toEqual({ pretty: format, release: version });
	expect(__webpack_modules__["./lib.cjs"]).toBeDefined();
	expect(__webpack_modules__["./facade.js"]).toBeUndefined();
});
