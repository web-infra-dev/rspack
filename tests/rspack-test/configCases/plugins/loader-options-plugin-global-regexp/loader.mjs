/** @type {import("@rspack/core").LoaderDefinition<{}, { txtfile: boolean }>} */
export default function () {
	return "module.exports = " + JSON.stringify({ txtfile: this.txtfile });
};
