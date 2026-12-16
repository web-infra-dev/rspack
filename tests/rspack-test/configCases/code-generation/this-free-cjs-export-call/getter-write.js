"use strict";

exports.viaGetter = () => "first";
Object.defineProperty(exports, "trigger", {
	enumerable: true,
	get: function () {
		this.viaGetter = function () {
			return this;
		};
		return true;
	}
});
