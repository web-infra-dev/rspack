import { forwarded as left } from "./left";
import { forwarded as right } from "./right";
import { forwarded as fallback } from "./fallback";

it("should keep the shared dynamic binding instead of creating mutually recursive getters", () => {
	expect(left).toBe(42);
	expect(right).toBe(42);
});

it("should skip an unrelated dynamic star when a known provider points back", () => {
	expect(fallback).toBe(42);
});
