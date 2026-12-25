import UiLib from 'ui-lib';
import { Button } from 'ui-lib-es';
import UiLibScopeSc from '@scope-sc/ui-lib';
import uiLibCjs from 'ui-lib-cjs';
import uiLibAwaitedCjs from 'ui-lib-awaited-cjs';
import * as uiLibAwaited from 'ui-lib-awaited-namespace';
import * as uiLibWhole from 'ui-lib-whole-namespace';
import { List as aliasedList } from 'ui-lib-whole-namespace-alias';

export default () => {
  return `default Uilib has ${Object.keys(UiLib).join(
    ', ',
  )} exports not tree shaking, and ui-lib-es Button value is ${Button} should tree shaking`;
};

export const scopeScUILib = () => {
  return `scope-sc Uilib has ${Object.keys(UiLibScopeSc).join(
    ', ',
  )}`;
};

export const dynamicUISpecificExport = async () => {
  const { List } = await import('ui-lib-dynamic-specific-export');
  return `dynamic Uilib has ${List} exports tree shaking`;
};

export const dynamicUIDefaultExport = async () => {
  const uiLib = await import('ui-lib-dynamic-default-export');
  return `dynamic Uilib has ${uiLib.List} exports tree shaking`;
};

export const dynamicUISideEffectExport = async () => {
  const uiLibSideEffect = await import('ui-lib-side-effect');
  return `dynamic Uilib has ${uiLibSideEffect.List} exports not tree shaking`;
};

export const awaitedNamespace = async () => {
  const { Button } = await uiLibAwaited;
  return [Button, uiLibAwaited.List];
};

export const awaitedCommonJs = async () => {
  const {} = await uiLibAwaitedCjs;
  return uiLibAwaitedCjs.List;
};

export const commonJsDefault = () => {
  const {} = uiLibCjs;
  return uiLibCjs.List;
};

const getKeys = (namespace) => Object.keys(namespace).sort();

export const wholeNamespace = () => {
  return [getKeys(uiLibWhole), uiLibWhole.Button, aliasedList];
};
