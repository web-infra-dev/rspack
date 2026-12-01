import { demoModuleId, aaaaa } from "./demo";
import { smallModuleId, id, fn, in as kwIn, alpha, beta, gamma } from "./small";

it("should mangle 1-2 used exports to single char even when module has many unused exports", () => {
	expect(aaaaa()).toBe(11);
	const keys = Object.keys(require.cache[demoModuleId].exports);
	expect(keys.length).toBe(2);
	expect(keys.every(k => k.length === 1)).toBe(true);
});

it("should mangle multiple used exports (including 2-char names and keywords) to single chars", () => {
	expect(id()).toBe("id");
	expect(fn()).toBe("fn");
	expect(kwIn()).toBe("in");
	expect(alpha()).toBe("alpha");
	expect(beta()).toBe("beta");
	expect(gamma()).toBe("gamma");
	const keys = Object.keys(require.cache[smallModuleId].exports);
	expect(keys.length).toBe(7);
	expect(keys.every(k => k.length === 1)).toBe(true);
});
