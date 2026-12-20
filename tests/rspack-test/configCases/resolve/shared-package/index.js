import value from "shared";
import other from "./other";
import sibling from "./sibling";
import custom from "./custom";

it("keeps dependency categories and per-rule resolve options separate", () => {
	expect(value).toBe("esm");
	expect(other).toBe("esm");
	expect(sibling).toBe("esm");
	expect(custom).toBe("override");
	expect(require("shared")).toBe("common");
});
