import defaultUser, { user, userId } from "./module.js";
import * as ns from "./module.js";

it("should keep a keyword apart from a parenthesized import binding", () => {
	expect(typeof(user).name).toBe("string");
	expect(typeof((user)).name).toBe("string");
	expect(typeof(user)["name"]).toBe("string");
	expect(typeof(defaultUser).name).toBe("string");
	expect(void(userId).toString()).toBe(undefined);
});

it("should keep a keyword apart from a parenthesized namespace import", () => {
	const key = "name";
	expect(typeof(ns).user).toBe("object");
	expect(typeof(ns.user).name).toBe("string");
	expect(typeof(ns).user?.name).toBe("string");
	expect(typeof(ns).getName()).toBe("string");
	expect(key in(ns).user).toBe(true);
});

it("should keep return apart from a parenthesized import binding", () => {
	function getUserName() {
		return(user).name;
	}
	expect(getUserName()).toBe("alice");
});
