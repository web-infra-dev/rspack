function annexB() {
	return "outer";
}
{
	function annexB() {
		return this;
	}
}
exports.annexB = annexB;
