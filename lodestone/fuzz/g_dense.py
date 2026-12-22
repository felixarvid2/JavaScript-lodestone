# string slices (long strings cut up and joined), dense array paths and typed element access
def strcase(r):
    out = ['var s = %s;' % r.choice(['"abcdefghij".repeat(%d)' % r.randrange(1,400), '"é€𐐷x".repeat(%d)' % r.randrange(1,200), 'Array.from({length:%d},(_, i)=>String.fromCharCode(32+i%%90)).join("")' % r.randrange(1,3000), '"a".repeat(%d)+"Ω"+"b".repeat(%d)' % (r.randrange(2000), r.randrange(2000))]), 'var k = [s];']
    idx = lambda: r.choice(['0','1','-1','%d' % r.randrange(-500,3000),'s.length','s.length>>1','NaN','Infinity','-Infinity','(s.length-%d)' % r.randrange(300)])
    pick = lambda: 'k[%d %% k.length]' % r.randrange(20)
    for _ in range(r.randrange(3,30)):
        x = r.randrange(9)
        if x < 4: out.append('k.push(%s.%s(%s, %s));' % (pick(), r.choice(['slice','substring','substr']), idx(), idx()))
        elif x == 4: out.append('k.push(%s + %s);' % (pick(), pick()))
        elif x == 5: out.append('k.push(%s.%s);' % (pick(), r.choice(['trim()','toUpperCase()','split("a")[1] || ""','replace("b","$&$\'")','normalize("NFD")','concat("q")','repeat(2)','at(%s) || ""' % idx(), 'padStart(%d)' % r.randrange(500),'match(/.{0,70}/)[0]','replace(/a(.{40})/, "$1")'])))
        elif x == 6: out.append('log(%s.%s);' % (pick(), r.choice(['length','charCodeAt(%s)' % idx(),'codePointAt(%s)' % idx(),'indexOf(%s)' % pick(),'lastIndexOf(%s)' % pick(),'includes(%s)' % pick(),'endsWith(%s, 3)' % pick(),'endsWith(%s)' % pick(),'startsWith(%s, %s)' % (pick(), idx()), 'search(/b+/)'])))
        elif x == 7: out.append('var p = %s, q = %s; log([p === q, p < q, p == q]);' % (pick(), pick()))
        else: out.append('var o = {}; o[%s] = 1; log([o[%s], Object.keys(o)[0].length, new Set(k).size, new Map([[%s,1]]).has(%s)]);' % (pick(), pick(), pick(), pick()))
    out.append('log(k.map(x => x.length + ":" + x.slice(0,8).toWellFormed() + x.slice(-8).toWellFormed() + ":" + [...x].reduce((h,c)=>(h*31+c.codePointAt(0))|0, 0)));')
    return ' '.join(out)
def arrcase(r):
    val = lambda: r.choice(['1','2.5','-0','NaN','"s"','{}','null','undefined','[3]','7n','true'])
    mk = lambda: r.choice(['[1,2,3,4,5]','[]','[1,,3]','Array.from({length:%d},(_, i)=>i)' % r.randrange(40),'new Array(%d)' % r.randrange(5),'[1.5,2.5,"x"]','Object.assign([1,2,3],{x:1})','Object.defineProperty([1,2,3], %d, {get(){log("get"); return 9}, configurable:true})' % r.randrange(3),'Object.freeze([3,1,2])','Object.seal([3,1,2])','Object.preventExtensions([1,2])','Object.defineProperty([1,2,3],"length",{writable:false})'])
    idx = lambda: r.choice(['0','1','2','-1','%d' % r.randrange(-8,60),'a.length','NaN','Infinity','{valueOf(){ log("vo"); a.length = %d; return %d }}' % (r.randrange(8), r.randrange(8)),'{valueOf(){ log("push"); a.push(1,2); return 1 }}','{valueOf(){ Array.prototype[2] = "P"; return 0 }}'])
    cb = lambda: r.choice(['x=>x','x=>x>1','(x,i)=>{ if(i==1) a.length=2; return x }','(x,i)=>{ if(i<3) a.push(i); return 1 }','(x,i)=>{ if(i==0) delete a[1]; return x }','(x,i)=>{ if(i==0) a[%d] = i; return 0 }' % r.randrange(20),'(x,i)=>{ if(i==0) Object.defineProperty(a, 1, {get(){return "G"}, configurable:true}); return x }'])
    op = lambda: r.choice(['push(%s)' % val(),'push(%s,%s)' % (val(),val()),'pop()','shift()','unshift(%s)' % val(),'slice(%s,%s)' % (idx(),idx()),'splice(%s,%s)' % (idx(),idx()),'splice(%s,%s,%s,%s)' % (idx(),idx(),val(),val()),'indexOf(%s,%s)' % (val(),idx()),'lastIndexOf(%s)' % val(),'includes(%s,%s)' % (val(),idx()),'join()','reverse()','fill(%s,%s,%s)' % (val(),idx(),idx()),'copyWithin(%s,%s,%s)' % (idx(),idx(),idx()),'concat([%s], a)' % val(),'map(%s)' % cb(),'filter(%s)' % cb(),'forEach(%s)' % cb(),'some(%s)' % cb(),'every(%s)' % cb(),'find(%s)' % cb(),'findLastIndex(%s)' % cb(),'reduce((p,x,i)=>(%s)(x,i), 0)' % cb(),'reduceRight((p,x)=>p+","+x)','flat()','flatMap(%s)' % cb(),'sort()','sort((x,y)=>x-y)','toSorted()','toReversed()','with(%s,%s)' % (idx(),val()),'toSpliced(%s,%s,%s)' % (idx(),idx(),val()),'at(%s)' % idx(),'entries().next()'])
    out = ['var a = %s;' % mk()]
    for _ in range(r.randrange(2,10)):
        x = r.randrange(8)
        if x == 0: out.append('try { a[%s] = %s } catch(e) { log(en(e)) }' % (r.randrange(-1,50), val()))
        elif x == 1: out.append('try { a.length = %d } catch(e) { log(en(e)) }' % r.randrange(20))
        elif x == 2: out.append('log([...a]); var [p, ...q] = a; log([p, q, Math.max(...a)]);')
        else: out.append('try { var v = a.%s; log(v === a ? "self" : v) } catch(e) { log(en(e)) }' % op())
    out.append('log([a, a.length, Object.keys(a)]); delete Array.prototype[2];')
    return ' '.join(out)
TA = ['Int8Array','Uint8Array','Uint8ClampedArray','Int16Array','Uint16Array','Int32Array','Uint32Array','Float32Array','Float64Array','BigInt64Array','BigUint64Array']
def typedcase(r):
    big = r.random() < .2
    t = r.choice(TA[9:] if big else TA[:9])
    val = lambda: r.choice(['1n','-1n','2n**70n','"5"','true'] if big and r.random()<.9 else ['1','-1','255','256','2.5','3.5','-0','NaN','Infinity','-Infinity','1e300','2**31','2**32+3','-2.5','"7"','true','null','undefined','{valueOf(){ log("vo"); return 3 }}','{valueOf(){ log("detach"); if (b.transfer) b.transfer(); return 4 }}','{valueOf(){ log("resize"); if (b.resizable) b.resize(%d); return 5 }}' % r.randrange(40), '1n'])
    idx = lambda: r.choice(['0','1','2','7','-1','%d' % r.randrange(20),'1.5','-0','"1"','"-0"','"1.0"','NaN','4294967295','4294967296','"length"','a.length','a.length-1'])
    n = r.randrange(0,5)
    out = ['var b = new ArrayBuffer(%s);' % r.choice(['32','40','32, {maxByteLength: 64}','0, {maxByteLength: 64}']), 'var a = new %s(b%s);' % (t, r.choice(['','',', 8',', 8, 2',', 0, 3']))]
    for _ in range(r.randrange(2,14)):
        x = r.randrange(7)
        if x < 3: out.append('try { a[%s] = %s } catch(e) { log(en(e)) }' % (idx(), val()))
        elif x == 3: out.append('try { log(a[%s]) } catch(e) { log(en(e)) }' % idx())
        elif x == 4: out.append('if (b.resizable) b.resize(%d);' % r.randrange(65))
        elif x == 5: out.append('try { for (let i = 0; i < 12; i++) a[i] = a[i+1] %s } catch(e) { log(en(e)) }' % ('+ 1n' if big else r.choice(['+ 1','* 1000.5','- 200',''])))
        else: out.append(r.choice(['try { log([a.length, a.join(), Object.keys(a)]) } catch(e) { log(en(e)) }','try { "use strict"; log(Reflect.set(a, %s, %s)) } catch(e) { log(en(e)) }' % (idx(), val()), 'try { var u = Object.create(a); u[%s] = 1; log(Object.keys(u)); %s } catch(e) { log(en(e)) }' % (idx(), val()), 'try { log(delete a[%s]) } catch(e) { log(en(e)) }' % idx(), 'log(%s in a);' % idx()]))
    out.append('try { log([a.length, Array.from(new Uint8Array(b))]) } catch(e) { log(en(e)) }')
    return ' '.join(out)
def gen(r):
    return r.choice([strcase, arrcase, typedcase])(r)
