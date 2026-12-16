import * as m from "./constants";
import { aaa, nil, text } from "./constants";
import cjs from "./cjs";

it("should keep 'in' existence check working when exports are inlined", () => {
	expect("aaa" in m).toBe(true);
	expect("bbb" in m).toBe(true);
	expect("obj" in m).toBe(true);
	expect("ccc" in m).toBe(false);
});

it("should keep 'in' on an inlined export working", () => {
	expect(nil !== null && "debug" in nil).toBe(false);
	expect(() => "debug" in nil).toThrow(TypeError);
	expect(() => "x" in aaa).toThrow(TypeError);
});

it("should keep the property path of an inlined export on the right of 'in'", () => {
	expect(text.constructor.name).toBe("String");
	expect("fromCharCode" in text.constructor).toBe(true);
});

it("should render an inlined export on the right of 'in' at a statement start", () => {
	let thrown;
	try {
		const q = 0
		"debug" in nil;
	} catch (error) {
		thrown = error;
	}
	expect(thrown).toBeInstanceOf(TypeError);
});

it("should render a default import on the right of 'in' at a statement start", () => {
	let found = false
	"debug" in cjs;
	found = "debug" in cjs;
	expect(found).toBe(true);
});
