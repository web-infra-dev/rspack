import * as barrel from "./barrel";

it("should reassign the star export when the first branch stops providing it", () => {
	expect({ ...barrel }).toEqual(
		WATCH_STEP === "0"
			? { value: "leaf", last: "last" }
			: { first: "first", value: "leaf", last: "last" }
	);
});
