// Each case has a line without a semicolon before a statement that is removed.
// Unless a `;` takes its place, that line is called with what follows it.
it("should keep a directive separate when the import after it is removed", () => {
	expect(require("./directive-import").result).toBe("ran");
});

it("should keep a directive separate when the star export after it is removed", () => {
	expect(require("./directive-export-star").result).toBe("ran");
});

it("should keep an expression separate when the import after it is removed", () => {
	expect(require("./expression-import").result).toBe("ran");
});

it("should keep an expression separate when the star export after it is removed", () => {
	expect(require("./expression-export-star").result).toBe("ran");
});

it("should keep an expression separate when the named reexport after it is removed", () => {
	expect(require("./expression-export-from").result).toBe("ran");
});

it("should keep an expression separate when the local export after it is removed", () => {
	expect(require("./expression-export-local").result).toBe("ran");
});

it("should keep an expression separate when the empty export after it is removed", () => {
	expect(require("./expression-export-empty").result).toBe("ran");
});

it("should keep an expression separate when several statements after it are removed", () => {
	expect(require("./consecutive").result).toBe("ran");
});

it("should keep a function directive separate when the export before the function is removed", () => {
	expect(require("./function-directive").run()).toBe("ran");
});
