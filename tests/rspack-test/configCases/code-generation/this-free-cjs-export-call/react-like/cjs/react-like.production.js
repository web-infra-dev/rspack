"use strict";

var dispatcher = {
	useState: function (initialState) {
		return [initialState, function () {}];
	}
};

function Component(props) {
	this.props = props;
}
Component.prototype.isReactComponent = {};

function jsxProd(type, props) {
	return { type: type, props: props };
}

exports.Component = Component;
exports.jsx = jsxProd;
exports.useState = function (initialState) {
	return dispatcher.useState(initialState);
};
