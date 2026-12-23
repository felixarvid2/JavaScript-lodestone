// Literals with many index keys, as a bundle writes its modules: far apart
// (kept as named properties), close together (elements), out of order,
// repeated, with methods, accessors and names in between.
var far = { 1725: (e, t) => t + 1725, 8588: (e, t) => t + 8588, 17094: (e, t) => t + 17094, 25132: (e, t) => t + 25132, 30714: (e, t) => t + 30714, 31190: (e, t) => t + 31190, 33994: (e, t) => t + 33994, 48490: (e, t) => t + 48490, 52053: (e, t) => t + 52053, 61503: (e, t) => t + 61503, 61638: (e, t) => t + 61638, 62135: (e, t) => t + 62135, 62436: (e, t) => t + 62436, 70906: (e, t) => t + 70906, 71333: (e, t) => t + 71333, 72041: (e, t) => t + 72041, 72192: (e, t) => t + 72192, 76133: (e, t) => t + 76133, 77678: (e, t) => t + 77678, 79157: (e, t) => t + 79157, 79377: (e, t) => t + 79377, 82014: (e, t) => t + 82014, 83763: (e, t) => t + 83763, 93998: (e, t) => t + 93998 };
var near = { 40: 80, 41: 82, 42: 84, 43: 86, 44: 88, 45: 90, 46: 92, 47: 94, 48: 96, 49: 98, 50: 100, 51: 102, 52: 104, 53: 106, 54: 108, 55: 110, 56: 112, 57: 114, 58: 116, 59: 118, 60: 120, 61: 122, 62: 124, 63: 126 };
var back = { 85: '85', 80: '80', 75: '75', 70: '70', 65: '65', 60: '60', 55: '55', 50: '50', 45: '45', 40: '40', 35: '35', 30: '30', 25: '25', 20: '20', 15: '15', 10: '10', 5: '5', 0: '0' };
var methods = { 1725(a) { return a + 1725; }, 8588(a) { return a + 8588; }, 17094(a) { return a + 17094; }, 25132(a) { return a + 25132; }, 30714(a) { return a + 30714; }, 31190(a) { return a + 31190; }, 33994(a) { return a + 33994; }, 48490(a) { return a + 48490; }, 52053(a) { return a + 52053; }, 61503(a) { return a + 61503; }, 61638(a) { return a + 61638; }, 62135(a) { return a + 62135; }, 62436(a) { return a + 62436; }, 70906(a) { return a + 70906; }, 71333(a) { return a + 71333; }, 72041(a) { return a + 72041; }, 72192(a) { return a + 72192; }, 76133(a) { return a + 76133; }, 77678(a) { return a + 77678; }, 79157(a) { return a + 79157; } };
var mixed = { name: 1, 1725: 1725, 8588: 8588, 17094: 17094, 25132: 25132, 30714: 30714, 31190: 31190, 33994: 33994, 48490: 48490, 52053: 52053, 61503: 61503, 61638: 61638, 62135: 62135, 62436: 62436, 70906: 70906, 71333: 71333, 72041: 72041, 72192: 72192, 76133: 76133, 25132: 'again', get 30714() { return 'got'; }, last: 2, [Symbol.iterator]: 0, 4294967295: 'name', 4294967294: 'index' };
var twice = { 40: '40', 41: '41', 42: '42', 43: '43', 44: '44', 45: '45', 46: '46', 47: '47', 48: '48', 49: '49', 50: '50', 51: '51', 52: '52', 53: '53', 54: '54', 55: '55', 40: '40', 41: '41', 42: '42', 43: '43', 44: '44', 45: '45', 46: '46', 47: '47', 48: '48', 49: '49', 50: '50', 51: '51', 52: '52', 53: '53', 54: '54', 55: '55' };
function check(name, o) {
  var keys = Object.keys(o), seen = []; for (var k in o) seen.push(k);
  print(name, keys.length, keys.join() === seen.join(), keys.join());
  var copy = { ...o }, assigned = Object.assign({}, o), merged = {}; for (var k in o) if (Object.prototype.hasOwnProperty.call(o, k)) merged[k] = o[k];
  print(Object.keys(copy).join() === keys.join(), Object.keys(assigned).join() === keys.join(), Object.keys(merged).join() === keys.join(), keys.every((k) => copy[k] === o[k] && merged[k] === o[k] && k in o && o[+k] === o[k]));
  delete o[keys[2]]; o[keys[3]] = 'set'; o[7] = 'new'; o[123456] = 'far'; o.named = 1;
  print(Object.keys(o).join(), o[keys[2]], o[keys[3]], o[7], o[123456], keys[2] in o, 8 in o);
  Object.freeze(o); o[7] = 0; o[9] = 0; print(o[7], o[9], Object.isFrozen(o), Object.getOwnPropertyNames(o).length);
}
check('far', far); check('near', near); check('back', back); check('methods', methods); check('mixed', mixed); check('twice', twice);
print(far[1725](1, 2), methods[8588](1), methods[8588].name, far[31190].name);
for (var i = 0; i < 3; i++) { var o = { 1725: i, 8588: i, 17094: i, 25132: i, 30714: i, 31190: i, 33994: i, 48490: i, 52053: i, 61503: i, 61638: i, 62135: i, 62436: i, 70906: i, 71333: i, 72041: i, 72192: i }; o[i] = i; print(JSON.stringify(o).length, o[33994]); }
print(Reflect.ownKeys(near).length, Object.getOwnPropertyDescriptor(mixed, 4294967294).value);
