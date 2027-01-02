import { format, version, label, literalDefault, data, raw } from "./lib.cjs";
import * as bridge from "./bridge.js";
import { ns } from "./ns.js";
import direct from "./with-default.cjs";
import { colors, forwarded } from "./bridge.js";
import { formatFromAuto } from "./auto.js";

it("should read the require result and its properties through a CommonJS re-export", () => {
	expect(format("a")).toBe("<a>");
	expect(version).toBe("1.2.0");
	expect(label).toBe("named");
	expect(literalDefault).toBe("literal");
});

it("should preserve the property path when an ESM re-export is kept", () => {
	const { pretty, release } = { ...bridge };
	expect(pretty("b")).toBe("<b>");
	expect(release).toBe("1.2.0");
});

it("should keep a nested re-export separate from each access path", () => {
	expect(colors.text.primary).toBe("blue");
	expect(colors.accent).toBe("red");
	expect({ ...bridge }.colors).toBe(colors);
});

it("should check properties on the JSON value using their emitted names", () => {
	expect("version" in data).toBe(true);
	expect("missing" in data).toBe(false);
});

it("should keep the ESM namespace distinct from the require result", () => {
	expect(typeof ns).toBe("object");
	expect(ns.default).toBe(format);
});

it("should not follow a literal default re-export in place of the whole object", () => {
	const { marker } = raw;
	expect(marker).toBe(42);
	expect(raw.marker).toBe(42);
	expect(raw?.marker).toBe(42);
	expect(raw.default).toBe(format);
	expect({ ...bridge }.raw).toBe(raw);
	expect(direct.default("c")).toBe("<c>");
	expect(forwarded.default("d")).toBe("<d>");
	expect({ ...bridge }.forwarded).toBe(raw);
});

it("should still skip the side-effect-free CommonJS wrapper", () => {
	const stats = __STATS__.children[__STATS_I__];
	const wrapper = stats.modules.find(m => m.name.endsWith("/lib.cjs"));
	expect(wrapper.usedExports).toBe(false);
});

it("should preserve the strict ESM default when consumed from javascript/auto", () => {
	expect(formatFromAuto("e")).toBe("<e>");
});
