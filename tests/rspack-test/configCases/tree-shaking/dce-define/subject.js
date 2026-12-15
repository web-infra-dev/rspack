export function live() {
  function unused() { return DEAD_LOAD; }
  function bar() { return 21; }
  const shorthand = { RUN };
  return [RUN(), SECOND(), OPTIONS.handler(), shorthand.RUN()];
}
export function other() {
  return RUN();
  function bar() { return 42; }
}
export function shadow(RUN) {
  function bar() { return import('./missing-shadow.js'); }
  return RUN();
}
export function math() { return FACTOR * 3; }
export function lazy() { return LOAD; }
export function afterDefine() { return 'after-multiline-define'; }
export { readHidden } from './eval';
export function singlePass() { return FIRST; }

export function destructure() {
  function handler() { return 42; }
  function unusedHandler() { return import('./missing-handler'); }
  const { run } = HANDLERS;
  return [run(), typeof HANDLERS, typeof HANDLERS.run, HANDLER_LIST[0]()];
}
