export const keep = "correct";

export const simple = { "\uD800": "high" };

export const table = {
	"\uD800": "high",
	"\uDC00": "low",
	"\uFFFD": "replacement",
};

export const methods = {
	"\uD800"() {
		return "high-method";
	},
};
