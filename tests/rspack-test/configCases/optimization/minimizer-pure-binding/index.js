function discard(value) {
	throw new Error(value);
}

it("drops a configured local call and keeps argument effects", () => {
	let calls = 0;
	discard(calls++);
	expect(calls).toBe(1);
});
