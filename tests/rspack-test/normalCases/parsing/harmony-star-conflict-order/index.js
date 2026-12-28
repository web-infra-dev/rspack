import * as barrel from "./barrel";

it("should report conflicts against the first star that supplied each name", () => {
	expect({ ...barrel }).toEqual({
		left: 1,
		right: 2,
		own: 3,
		tail: 4
	});
});
