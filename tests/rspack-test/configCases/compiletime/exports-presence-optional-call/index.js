import * as ns from "./module";
import { direct } from "./module";

it("should not report an export that is only called optionally", () => {
	expect(ns.optional?.()).toBe(undefined);
	expect(ns.obj.optional?.()).toBe(undefined);
});

it("should still report missing exports outside of the optional call", () => {
	expect(direct?.()).toBe(undefined);
	expect(ns.member?.value).toBe(undefined);
	expect(() => ns.receiver.fn?.()).toThrow(TypeError);
	expect(() => ns.required()).toThrow(TypeError);
});
