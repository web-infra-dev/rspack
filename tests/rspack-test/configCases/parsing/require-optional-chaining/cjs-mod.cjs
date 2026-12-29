const nested = {
	inner: { value: 42 },
	getThis() {
		return this;
	},
	getObj(arg) {
		return { bar: arg ?? "ok" };
	}
};

exports.nested = nested;
exports.present = {};
exports.getThis = function () {
	return this;
};
