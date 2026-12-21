import { getInstance } from '@module-federation/runtime';

export default function runtimePlugin() {
  return {
    name: 'global-runtime-plugin',
    beforeInit(args) {
      void getInstance;
      return args;
    },
  };
}
