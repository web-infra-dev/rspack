'use strict';

(function () {
  if (this !== undefined) throw new Error('Expected strict mode');
})();

export const mount = () => ++globalThis.mountCount;
mount();
export default mount;
