import * as barrel from "./barrel";

it("should reassign the star export when the first branch changes or becomes cyclic", () => {
	expect({ ...barrel }).toEqual(
		WATCH_STEP === "1"
			? { first: "first", value: "leaf", last: "last" }
			: { value: "leaf", last: "last" }
	);
});
