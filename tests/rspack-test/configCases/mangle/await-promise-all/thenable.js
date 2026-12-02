export const longValueName = 21;

export function then(resolve) {
	resolve({ longValueName: this.longValueName * 2 });
}
