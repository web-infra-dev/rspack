import { value } from "source";

let current = require("./dep.js");
import.meta.webpackHot.accept("./dep.js", () => {
	current = require("./dep.js");
});

it("should only refresh imports of the accepted module in this compiler", async () => {
	const previous = current;
	const imported = value;
	previous.invalidate();
	await import.meta.webpackHot.apply();
	expect(current).not.toBe(previous);
	expect(value).toBe(imported === previous.value ? current.value : imported);
});
