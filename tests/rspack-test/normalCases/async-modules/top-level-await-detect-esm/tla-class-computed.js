const topThis = this;
const state = require("./state");

class Example {
	[await Promise.resolve("computed")]() {
		return "ok";
	}
}

state.results.classComputed = {
	topThis,
	value: new Example().computed()
};
state.order.push("tla-class-computed");
