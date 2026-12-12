const topThis = this;
const state = require("./state");

function getThis() {
	return this;
}

await new Promise(r => setTimeout(r, 20));

state.results.awaitExpr = {
	topThis,
	strictThis: getThis(),
	hasModule: typeof module === "object"
};
state.order.push("tla-await");
