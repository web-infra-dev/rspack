it("should not evaluate identifiers that a with statement may shadow", () => {
	expect(require("./with")).toEqual({
		undefinedValue: "with",
		undefinedType: "with",
		closure: "with",
		switchCase: "with",
		exportsType: "with",
		outer: "with",
		inner: "inner",
		numberCall: "with",
		regExp: "with",
		required: "dep",
		after: "after"
	});
});
