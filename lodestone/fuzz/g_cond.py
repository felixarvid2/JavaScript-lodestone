# nested conditions in nested control flow: what the compiler threads and inverts
R = None
def cond(d):
    r=R.random()
    if d<=0 or r<.25: return R.choice(['a','b','c','d','!a','!b','t(a)','t(b)','t(c)','a===null','null!==b','b==null','typeof c===\'number\'','\'string\'!=typeof b','c!==void 0','d>1','1','0','null','true','false','k&1','k===2','(a=c)','(b=k)','a?.x','a?.length?.y','[a,b][k&1]'])
    if r<.45: return f'({cond(d-1)}&&{cond(d-1)})'
    if r<.65: return f'({cond(d-1)}||{cond(d-1)})'
    if r<.75: return f'({cond(d-1)}?{cond(d-1)}:{cond(d-1)})'
    if r<.83: return f'!{cond(d-1)}'
    if r<.9: return f'({cond(d-1)}??{cond(d-1)})'
    if r<.93: return f'({R.choice("abcd")}{R.choice(["&&","||","??"])}={cond(d-1)})'
    return f'({cond(d-1)},{cond(d-1)})'
def case():
    return R.choice(['1','null','t(b)','\'x\'','a','2','undefined','c'])
def stmt(d,loop):
    r=R.random(); m=R.randrange(1000)
    if d<=0 or r<.1: return f'l({m});'
    if loop and r<.27: return f'if({cond(2)}){R.choice(["break","continue"])}{R.choice([";"," o;"])}'
    if r<.32: return f'if({cond(2)})return {R.choice([str(m),cond(1)])};'
    if r<.52: return f'if({cond(3)}){{{block(d-1,loop)}}}else{{{block(d-1,loop)}}}'
    if r<.62: return f'if({cond(3)}){stmt(d-1,loop)}'
    if r<.67: return f'l(({cond(3)})+"");'
    if r<.71: return f'{cond(2)};'
    if r<.77: return f'for(let i=0;i<3&&{cond(1)};i++){{k++;{block(d-1,1)}}}'
    if r<.79: return f'for(let i of [a,b]){{k++;{block(d-1,1)}}}'
    if r<.81: return f'for(let i in {{p:a,q:b}}){{k++;{block(d-1,1)}}}'
    if r<.85: return f'{{let i=0;while(i++<2&&{cond(1)}){{k++;{block(d-1,1)}}}}}'
    if r<.89: return f'{{let i=0;do{{k++;{block(d-1,1)}}}while(i++<2&&{cond(1)})}}'
    if r<.96:
        s=f'switch({cond(1)}){{'
        for _ in range(R.randint(1,5)):
            s+=f'case {case()}:'
            if R.random()<.55: s+=block(d-1,loop)
            if R.random()<.5: s+='break;'
        if R.random()<.6: s+='default:'+block(d-1,loop)
        return s+'}'
    return f'try{{{block(d-1,loop)}if({cond(1)})throw 1}}catch(e){{{block(d-1,loop)}}}finally{{l({m});if({cond(1)})k++}}'
def block(d,loop): return ''.join(stmt(d,loop) for _ in range(R.randint(1,3)))
def gen(r):
    global R
    R = r
    return ("""var L;
function l(x) { L.push(x); if (L.length > 300) throw 'long' }
function t(x) { L.push('t' + String(x)); return x }
var V = [0, 1, null, undefined, '', 2, 'x', NaN];
function f(a, b, c, d) { var k = 0; o: for (let q = 0; q < 2; q++) { %s } return k }
for (var j = 0; j < 24; j++) {
  L = [];
  var r;
  try { r = f(V[j & 7], V[(j * 3 + 1) & 7], V[(j * 5 + 2) %% 8], V[(j >> 2) & 7]) } catch (e) { r = String(e && e.name || e) }
  log(L.join() + '=' + String(r));
}""" % block(3, 1))
