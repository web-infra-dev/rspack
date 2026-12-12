import { run as RUN } from './eval';

export function imported() {
  function unusedImport() { return import('./missing-import-shadow.js'); }
  return RUN();
}
