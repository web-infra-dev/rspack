export const table = {
	"\uD800": "high",
	"\uDC00": "low",
	"\uFFFD": "replacement",
	nested: { "\uD800": { value: "nested" } },
	"\uD800method"() {
		return this["\uD800"];
	}
};
