const { owner, reserve, minLength, ids } = require("./ids");

it("should extend compact-hashed module ids only when shorter prefixes collide", () => {
	if (reserve) expect(module.id).toBe("q");
	expect(ids.slice(0, 4)).toEqual(
		minLength === 1 && !reserve
			? ["q", "q5", "q5J", "q5JD"]
			: ["q5", "q5J", "q5JR", "q5JD"]
	);
	const assigned = new Set([module.id, owner]);
	for (const id of ids) {
		expect(id).toMatch(/^[A-Za-z][A-Za-z0-9]*$/);
		expect(id.length).toBeGreaterThanOrEqual(minLength);
		expect(assigned.has(id)).toBe(false);
		for (let length = minLength; length < id.length; length++) {
			expect(assigned.has(id.slice(0, length))).toBe(true);
		}
		assigned.add(id);
	}
});
