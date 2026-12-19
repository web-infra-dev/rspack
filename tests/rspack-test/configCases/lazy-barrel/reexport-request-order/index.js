import { foo as fooBefore } from "./before/barrel.js";
import { local as localAfter } from "./after/barrel.js";
import { read as readAfter } from "./after/consumer.js";

it("should keep re-exports working whether they are requested before or after the barrel is built", () => {
	expect(fooBefore()).toBe("foo");
	expect(localAfter()).toBe("local");
	expect(readAfter()).toBe("foo");
});
