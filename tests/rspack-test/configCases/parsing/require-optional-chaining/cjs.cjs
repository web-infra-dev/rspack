exports.present = {};
exports.nested = {
	value: 42,
	getThis() {
		return this;
	},
	getObject(value) {
		return { value };
	}
};
exports.getThis = function () {
	return this;
};
