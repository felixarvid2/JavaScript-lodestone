// Long substrings share their units; every use of one sees only its own.
var text = ""; for (var i = 0; i < 4000; i++) text += String.fromCharCode(97 + i * 7 % 26);
var same = (a, b) => { if (a.length !== b.length) return false; for (var i = 0; i < a.length; i++) if (a.charCodeAt(i) !== b.charCodeAt(i)) return false; return a === b; };
var copy = (s, i, j) => { var r = []; for (; i < j; i++) r.push(s[i]); return r.join(""); };
var parts = [text.substring(1), text.slice(500, 3000), text.substr(100, 2000), text.slice(2990), text.slice(3999)];
print(parts.map(p => p.length).join(), same(parts[0], copy(text, 1, 4000)), same(parts[1], copy(text, 500, 3000)), same(parts[2], copy(text, 100, 2100)), same(parts[3], copy(text, 2990, 4000)));
var inner = parts[1].slice(10, 1500), o = { [inner]: 1 };
print(same(inner, copy(text, 510, 2000)), o[copy(text, 510, 2000)], inner.indexOf(text.slice(1990, 2010)), inner.indexOf("zzz"), inner.at(-1) === text[1999]);
var rest = text, n = 0; while (rest.length) { var k = 1 + n % 5; n += k; rest = rest.substring(k); } print(n);
var m = /b(.*)c/.exec(parts[0]); print(m.index, m[0].length, m[1] === parts[0].slice(m.index + 1, m.index + m[0].length - 1), m.input === parts[0]);
print(parts[1].split("a").length, parts[1].replace(/a/g, "").length, (parts[1] + "!").endsWith("!"), JSON.parse(JSON.stringify(parts[1])) === parts[1], parts[1].toUpperCase().length);
var wide = text + "\u4e2d", w = wide.slice(5); print(w.length, w.endsWith("\u4e2d"), wide.slice(5, 4000) === text.slice(5), wide.slice(5, 3000).length);
print("constructor".repeat(200).slice(11, 2000).startsWith("constructor"), new Map([[parts[1], 1]]).get(copy(text, 500, 3000)));
var keep = []; for (var i = 0; i < 300; i++) { var s = "q".repeat(5000) + i; s.length && s.charCodeAt(1); keep.push(s.slice(1000)); } print(keep.every((s, i) => s.length === 4000 + String(i).length && s.endsWith("q" + i)));
// The same with units that need two bytes, in the middle and at the end.
var wide2 = text.slice(0, 1500) + "\u03c0" + text + "\u4e2d" + text, cut = [[1, 1400], [1, 1502], [1499, 4000], [1501, 5000], [1501, 5501], [1501, 5502], [2000, 9000], [5502, 9000], [6000, 7100], [9502, 9502]];
for (var [i, j] of cut) { var p = wide2.slice(i, j); print(i, j, p.length, same(p, copy(wide2, i, j)), p === copy(wide2, i, j), ({ [p]: 1 })[copy(wide2, i, j)], p.indexOf("\u4e2d"), String(/[^a-z]/.exec(p)?.index), (p + "x").length, p.slice(1).slice(3) === copy(wide2, Math.min(i + 4, j), j)); }
