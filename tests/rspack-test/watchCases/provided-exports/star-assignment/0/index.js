import * as barrel from "./barrel";

it("should reassign the star export when the first branch stops providing it", () => {
	const { namedLast, lastNamespace, ...starExports } = barrel;
	expect(namedLast).toBe("last");
	expect(lastNamespace.last).toBe("last");
	expect(starExports).toEqual(
		WATCH_STEP === "0"
			? { value: "first", last: "last" }
			: { first: "first", value: "leaf", last: "last" }
	);
});
