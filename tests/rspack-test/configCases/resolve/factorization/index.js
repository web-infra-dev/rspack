import value from "shared";
import sibling from "./sibling";

it("keeps both imports connected and respects nested issuer rules", () => {
	expect(value).toBe("value");
	expect(sibling.trim()).toBe(AS_SOURCE ? 'export default "value";' : "value");
});
