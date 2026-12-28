export function receiver() {
	return this;
}

const value = "from values";
export { value as "special-name" };
