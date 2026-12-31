import value from "shared";
import sibling from "./sibling";

it("keeps both imports connected and respects issuer rules and externals", () => {
	expect(value).toBe("value");
	expect(sibling.trim()).toBe(EXPECTED);
});
