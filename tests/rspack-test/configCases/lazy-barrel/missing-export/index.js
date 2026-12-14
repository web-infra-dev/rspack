import { named, missing as missingFromNamed } from "./named-barrel.js";
import { missing as missingFromStar } from "./star-barrel.js";

it("should keep the imports of a barrel asked for an export it does not provide", () => {
	expect(named).toBe("named");
	expect(missingFromNamed).toBe(undefined);
	expect(missingFromStar).toBe(undefined);
});
