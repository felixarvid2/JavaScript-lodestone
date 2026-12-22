// A catch parameter pattern that throws still reaches `finally`.
var out = [];
function t(f) { out = []; try { out.push(f()); } catch (e) { out.push(e.name); } print(out.join()); }
t(() => { try { throw 1; } catch ([a]) {} finally { out.push('f'); } });
t(() => { try { throw null; } catch ({a}) {} finally { out.push('f'); } });
t(() => { try { throw {}; } catch ({a = null.x}) {} finally { out.push('f'); } });
t(() => { try { try { throw 1; } catch ([a]) {} finally { out.push('f'); } } catch (e) { return 'caught ' + e.name; } });
t(() => { try { throw 1; } catch ([a]) {} finally { return 'from finally'; } });
t(() => { for (;;) { try { throw 1; } catch ([a]) {} finally { break; } } return 'broke'; });
t(() => { try { throw [2]; } catch ([a]) { return a; } finally { out.push('f'); } });
t(() => { try { throw {a: 3}; } catch ({a, b = () => a}) { return b(); } });
t(() => { var k = 'a'; try { throw {a: 4}; } catch ({[k]: v, w = eval('v + 1')}) { return v + ',' + w; } });
t(() => { function* g() { try { throw {}; } catch ({a = yield 5}) { yield a; } finally { out.push('f'); } }
  var i = g(); var x = i.next().value; var y = i.next(6).value; i.next(); return x + ',' + y; });
print(eval('try { throw [7] } catch ([a]) { a } finally {}'));

