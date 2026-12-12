import * as reexport from "./reexport";
import * as computed from "./reexported?computed";

it("should generate optimized code or correct code based on strictThisContextOnImports", () => {
	expect(reexport.reexported.that().value).toBe(STRICT_THIS_CONTEXT_ON_IMPORTS ? "reexported" : undefined);
    expect(reexport.reexported.usedExports).toEqual(STRICT_THIS_CONTEXT_ON_IMPORTS ? true : ["that", "usedExports"]);
});

it("tracks the receiver of a computed method call", () => {
	const key = "that";
	expect(computed[key]().value).toBe(STRICT_THIS_CONTEXT_ON_IMPORTS ? "reexported" : undefined);
	expect(computed.usedExports).toEqual(STRICT_THIS_CONTEXT_ON_IMPORTS ? true : ["that", "usedExports"]);
});
