module.exports = function () {
	if (module.hot) {
		module.hot.accept("./leaf", () => {});
	}
};
