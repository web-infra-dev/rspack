import * as commonjs from "./lib.cjs";
import * as json from "./data.json";
import * as esm from "./esm.js";
import * as mixed from "./usage.cjs?mixed";
import * as dead from "./usage.cjs?dead";
import * as unused from "./usage.cjs?unused";
import * as indirect from "./usage.cjs?indirect";
import { greet, used } from "./bridge.js";

const { default: lib } = indirect;
function neverCalled() {
	return lib.unused;
}

it("should keep CommonJS exports when destructuring the namespace default", () => {
	const { default: lib } = commonjs;
	expect(lib.greet("Ann")).toBe("hi Ann");
});

it("should expose the entire JSON value through the namespace default", () => {
	const { default: data } = json;
	expect(data.name).toBe("Ann");
	expect(data.default).toBe("own");
});

it("should still tree shake unused exports for a real ESM default", () => {
	const { default: unusedUsed } = esm;
	expect(unusedUsed).toBe(false);
});

it("should keep tree shaking mixed namespace patterns", () => {
	const { default: ignored, used } = mixed;
	expect(used).toBe(false);
});

it("should only keep a namespace default for exports used by the consumer", () => {
	expect(used).toBe(false);
	expect(greet("Ann")).toBe("hi Ann");
});

it("should ignore a default binding without live reads", () => {
	const { default: ignored } = unused;
	const { default: dev } = dead;
	if (process.env.NODE_ENV !== "production") console.log(dev);
	expect(process.env.NODE_ENV).toBe("production");
	expect(unused.used).toBe(false);
	expect(dead.used).toBe(false);
	expect(indirect.used).toBe(false);
});
