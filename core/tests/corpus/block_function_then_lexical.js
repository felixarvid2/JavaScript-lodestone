// A function in a block gets no var when a later lexical declaration has its
// name: that would be an error, and there is none (B.3.3.2, B.3.3.3).
{ function A() { return 1; } print(A()); } let A = 2; print(A);
{ function B() { return 1; } } const B = 3; print(B);
if (true) function C() {} class C { static c = 4 } print(C.c);
{ { function D() {} } } switch (1) { case 1: function D() {} } let D = 5; print(D);
{ function E1() { return 6; } } print(E1());
var F = ({ a: [G] } = { a: [7] }); { function G() {} } var G; print(typeof G);
print("H" in globalThis, "A" in globalThis, "E1" in globalThis);
eval("{ function J() { return 1; } } let J = 8; print(J)");
(0, eval)("{ function K() { return 1; } } let K = 9; print(K); { function L() { return 10; } }");
print(typeof J, typeof K, L());
(function () { eval("{ function M() {} } const M = 11; print(M); { function N() { return 12; } }"); print(typeof M, N()); })();
for (const source of ["var x; { function x() {} } let x", "let y; var y", "{ function z() {} } let z; let z", "{ function w() {} } let w; ]"]) {
  try { (0, eval)(source); print("no error"); } catch (e) { print(e.name); }
}
