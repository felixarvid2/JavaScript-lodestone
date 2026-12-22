// mode: print
// flags: -m
// case: a string is a module export name beside from
export { "a b" as "c d" } from "./no-such-module.js"; export * as "s t" from "./no-such-module.js";
