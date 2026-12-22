// Computed keys that become new atoms, held across allocations (collection at
// every allocation finds a missed root).
var h = { get get() { [{}, {}]; return (t, k) => k }, get set() { [{}]; return (t, k, v) => { print('set ' + k); return true } }, get has() { [{}]; return (t, k) => { print('has ' + k); return true } }, get deleteProperty() { [{}]; return (t, k) => { print('del ' + k); return true } }, get defineProperty() { [{}]; return (t, k) => { print('def ' + k); return true } }, get getOwnPropertyDescriptor() { [{}]; return (t, k) => { print('gopd ' + k); } } };
var p = new Proxy({}, h);
print(p[-1]); print(p[1.5]); p[-2] = 1; print(-3 in p); delete p[-4]; Object.defineProperty(p, -5, {value: 1}); print(Object.getOwnPropertyDescriptor(p, -6));
print(Reflect.get(p, -7)); Reflect.set(p, -8, 1); print(Reflect.has(p, -9)); Reflect.deleteProperty(p, -10); Reflect.defineProperty(p, -11, {}); print(Object.prototype.hasOwnProperty.call(p, -12)); print(Object.hasOwn(p, -13));
var o = { [-14]: 1, get [-15]() { return 15 }, set [-16](v) {}, [-17]() {}, async *[-18]() {} }; print(Object.keys(o)); print(o[-17].name, Object.getOwnPropertyDescriptor(o, -15).get.name);
class C { static [-19]() {} [-20] = () => 1; static [-21] = function () {}; get [-22]() { return 1 } } print(Object.getOwnPropertyNames(C)); print(new C()[-20].name, C[-21].name);
var q = { [-23]: function () {}, [-24]: class {}, [-25]: () => {} }; print(q[-23].name, q[-24].name, q[-25].name);
var { [-26]: a, ...rest } = { [-26]: 1, b: 2 }; print(a, Object.keys(rest));
var s = 'x'; s[-27]; (5)[-28]; print(Object.fromEntries([[-29, 1]])[-29]); print(Object.groupBy([1], () => -30)[-30]); print(__defineGetter__.call({}, -31, () => 1)); print(Object.create(null, {[-32]: {value: 1}})[-32]);
