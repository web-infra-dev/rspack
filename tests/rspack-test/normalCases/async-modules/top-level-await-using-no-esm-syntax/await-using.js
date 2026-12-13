const state = require("./state");
state.topThis = this;

await using resource = {
	async [Symbol.asyncDispose]() {
		await Promise.resolve();
		state.order.push("disposed");
	}
};

state.order.push("body");
void resource;
