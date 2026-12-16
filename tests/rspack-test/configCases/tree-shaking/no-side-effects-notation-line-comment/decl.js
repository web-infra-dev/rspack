// @__NO_SIDE_EFFECTS__
const foo1 = () => { unreachable(); };
// #__NO_SIDE_EFFECTS__
const foo2 = function () { unreachable(); };
//@__NO_SIDE_EFFECTS__
const foo3 = async () => { unreachable(); };
//#__NO_SIDE_EFFECTS__
const foo4 = function* () { unreachable(); };
// @__NO_SIDE_EFFECTS__
const foo5 = async function* () { unreachable(); };

const foo6 =
  // @__NO_SIDE_EFFECTS__
  () => { unreachable(); };
const foo7 =
  // #__NO_SIDE_EFFECTS__
  function () { unreachable(); };

// @__NO_SIDE_EFFECTS__
function foo8() { unreachable(); }
// #__NO_SIDE_EFFECTS__
async function foo9() { unreachable(); }
// @__NO_SIDE_EFFECTS__
function* foo10() { unreachable(); }

export const foo11 =
  // @__NO_SIDE_EFFECTS__
  () => { unreachable(); };
export const foo12 =
  // #__NO_SIDE_EFFECTS__
  function () { unreachable(); };

// @__NO_SIDE_EFFECTS__
export const foo13 = () => { unreachable(); };
// #__NO_SIDE_EFFECTS__
export const foo14 = function () { unreachable(); };
// @__NO_SIDE_EFFECTS__
export const foo15 = async () => { unreachable(); };

// @__NO_SIDE_EFFECTS__
export function foo16() { unreachable(); }
// #__NO_SIDE_EFFECTS__
export async function foo17() { unreachable(); }

// @__NO_SIDE_EFFECTS__
export default function foo18() { unreachable(); }

foo1();
foo2();
foo3();
foo4();
foo5();
foo6();
foo7();
foo8();
foo9();
foo10();
foo11();
foo12();
foo13();
foo14();
foo15();
foo16();
foo17();
foo18();
