// A template converts each substitution before it evaluates the next.
var s = [];
function t(f) { try { print(f()); } catch (e) { print(e.name); } }
var o = { toString() { s.push('o'); return 'x'; } };
`${o}${s.push('b')}${o}${s.push('c')}`;
print(s.join());
t(() => { s = 0; try { `${Symbol()}${s = 1}`; } catch (e) { return e.name + s; } });
t(() => { s = 0; try { `a${({__proto__: null})}b${s = 1}c`; } catch (e) { return e.name + s; } });
print(`${1}-${2.5}-${null}-${undefined}-${true}-${9n}-${[1, 2]}-${'s'}`);
