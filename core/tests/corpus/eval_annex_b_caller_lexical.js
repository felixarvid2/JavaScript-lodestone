// A function in a block of sloppy `eval` code gets no `var` binding when a
// lexical of the caller has its name, and that is no error (B.3.3.3).
var p = print;
function t(src) { var r; try { r = String(Function(src)()) } catch (e) { r = e.name } p(r + ' <- ' + src) }
t('let x = eval("if (true) function x() {} 7"); return x');
t('let x = 1; eval("{ function x() {} }"); return x');
t('{ let x = 1; eval("if (true) function x() {}"); return x }');
t('let x = 1; eval("let y = 2; eval(\\"{ function x() {} function y() {} }\\")"); return x');
t('{ let x = 1 } eval("{ function x() {} }"); return typeof x');
