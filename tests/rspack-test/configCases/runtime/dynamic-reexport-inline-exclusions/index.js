import fs from "fs";
import * as one from "./one";
import * as two from "./two";
import * as three from "./three";
import * as four from "./four";

it("should preserve dynamic reexport exclusion semantics", () => {
	expect(Object.keys(one).sort()).toEqual(["a", "b", "c", "keep"]);
	expect(one.a).toBe("from-source-a");
	expect(one.b).toBe("from-source-b");
	expect(one.c).toBe("from-source-c");
	expect(one.keep).toBe("from-source-keep");
	expect(Object.prototype.hasOwnProperty.call(one, "default")).toBe(false);

	expect(Object.keys(two).sort()).toEqual(["a", "b", "c", "keep"]);
	expect(two.a).toBe("local-a");
	expect(two.b).toBe("from-source-b");
	expect(two.c).toBe("from-source-c");
	expect(two.keep).toBe("from-source-keep");
	expect(Object.prototype.hasOwnProperty.call(two, "default")).toBe(false);

	expect(Object.keys(three).sort()).toEqual(["a", "b", "c", "keep"]);
	expect(three.a).toBe("local-a");
	expect(three.b).toBe("local-b");
	expect(three.c).toBe("from-source-c");
	expect(three.keep).toBe("from-source-keep");
	expect(Object.prototype.hasOwnProperty.call(three, "default")).toBe(false);

	expect(Object.keys(four).sort()).toEqual(["a", "b", "c", "keep"]);
	expect(four.a).toBe("local-a");
	expect(four.b).toBe("local-b");
	expect(four.c).toBe("local-c");
	expect(four.keep).toBe("from-source-keep");
	expect(Object.prototype.hasOwnProperty.call(four, "default")).toBe(false);
});

it("should use chained inequalities for up to three inline exclusions", () => {
	const source = fs.readFileSync(__filename, "utf-8");
	const key = "__rspack_" + "import_key";

	expect(source).toContain(`if(${key} !== "default") `);
	expect(source).toContain(`if(${key} !== "a" && ${key} !== "default") `);
	expect(source).toContain(
		`if(${key} !== "a" && ${key} !== "b" && ${key} !== "default") `
	);
	expect(source).toContain(
		`if(["a","b","c","default"].indexOf(${key}) < 0) `
	);
	expect(source).not.toContain(`["a","default"].indexOf(${key})`);
	expect(source).not.toContain(`["a","b","default"].indexOf(${key})`);
});
