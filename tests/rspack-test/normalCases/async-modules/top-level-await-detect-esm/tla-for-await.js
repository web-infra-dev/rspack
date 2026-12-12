const topThis = this;
const state = require("./state");

function getThis() {
	return this;
}

const items = [];
for await (const item of [Promise.resolve("a"), Promise.resolve("b")]) {
	items.push(item);
}

state.results.forAwait = {
	topThis,
	strictThis: getThis(),
	items
};
state.order.push("tla-for-await");
