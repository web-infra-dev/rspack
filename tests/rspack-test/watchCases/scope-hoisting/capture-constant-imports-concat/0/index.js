import { readValue } from "./target";

const reader = require("./reader");
const target = require("./target");
const dependency = require("./dependency");

it("should not reuse a captured import after its module joins a cycle", () => {
	expect(typeof readValue()).toBe("function");
	expect(reader.read()).toEqual([1, 1, 1, 1]);
	expect((0, target.value)()).toBe(1);
	expect(typeof dependency.dependency).toBe("function");
	const captured = !/\.value\)?(?: \/\*.*?\*\/)?\(/.test(reader.read.toString());
	expect(captured).toBe(WATCH_STEP !== "1");
});
