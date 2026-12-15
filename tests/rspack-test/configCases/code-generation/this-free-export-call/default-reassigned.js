export default function defaultReassigned() {
	return "original";
}

export function reassignDefault() {
	defaultReassigned = function () {
		return this;
	};
}
