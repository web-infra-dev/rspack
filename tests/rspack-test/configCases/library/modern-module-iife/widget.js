export const mount = () => ++globalThis.mountCount;
mount();
export default mount;
