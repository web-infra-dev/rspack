function local() {
	return "original";
}

export default local;
export { local as live };

local = function () {
	return "updated";
};
