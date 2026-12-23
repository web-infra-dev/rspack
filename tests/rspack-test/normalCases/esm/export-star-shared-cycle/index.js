import * as left from "./left";
import * as right from "./right";

it("should resolve a shared live binding on both sides of a star cycle", () => {
	expect(left.opaque).toBe(42);
	expect(right.forwarded).toBe(24);
	expect(left.right).toBe("right");
	expect(right.left).toBe("left");
	expect(left.value).toBe(1);
	right.increment();
	expect(left.value).toBe(2);
	expect(right.value).toBe(2);
});
