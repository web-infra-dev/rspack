import * as barrel from "./barrel";

it("should refresh the getter when the provider changes but the exports stay the same", () => {
	expect({ ...barrel }).toEqual({ value: 4 });
});
