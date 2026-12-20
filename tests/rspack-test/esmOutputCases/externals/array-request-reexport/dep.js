export let selected = { value: 1 };
export function replace() {
  selected = { value: 2, __esModule: true, default: { value: 3 } };
}
