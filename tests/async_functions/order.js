// The order and the outcome of awaits, returns and async generator requests.
// order.txt is what V8 answers.
const log=[];const L=(...a)=>log.push(a.join(' '));
const tick=(name,n)=>{let p=Promise.resolve();for(let i=1;i<=n;i++)p=p.then(()=>L(name,i));return p};
(async()=>{
 // values, order between several chains
 tick('t',12);
 const a=async n=>{L(n,'s');await 1;L(n,'1');await null;L(n,'2');await Promise.resolve();L(n,'3');return n};
 a('A').then(v=>L('done',v));
 (async()=>{L('ret promise');return Promise.resolve('RP')})().then(v=>L(v));
 (async()=>{L('ret thenable');return {then(r){L('then called');r('TH')}}})().then(v=>L(v));
 (async()=>{const v=await {then(r){L('await then');r('AT')}};L(v)})();
 (async()=>{const v=await {then:5};L('non callable',v.then)})();
 L('sync end');
 await a('B');await tick('w',20);
 // sync throws
 const thr=async()=>{throw new Error('x')};let p;try{p=thr();L('no sync throw',p instanceof Promise)}catch(e){L('BAD')}
 await p.catch(e=>L('caught',e.message));
 const dflt=async(a=(()=>{throw 1})())=>{};try{await dflt()}catch(e){L('param',e)}
 // try/finally around return and await in various positions
 const tf=async()=>{try{return await 'r'}finally{L('fin');await 0;L('fin2')}};L(await tf());
 const tf2=async()=>{try{throw 1}catch(e){return 'c'+e}finally{L('f3')}};L(await tf2());
 const tf3=async()=>{for(const x of [1,2,3]){try{if(x==2)return x}finally{L('it',x)}}};L(await tf3());
 // getter on constructor throws at await, catchable
 const bad=Promise.resolve(1);Object.defineProperty(bad,'constructor',{get(){throw new Error('ctor')}});
 L(await (async()=>{try{await bad;return 'no'}catch(e){return e.message}})());
 L(await (async()=>{await 0;try{await bad;return 'no'}catch(e){return e.message}})());
 L(await (async()=>{await bad})().catch(e=>'rej '+e.message));
 // then getter throws
 const tg={get then(){throw new Error('tg')}};
 L(await (async()=>tg)().catch(e=>e.message));L(await (async()=>{await tg})().catch(e=>e.message));
 // rejected awaits
 L(await (async()=>{try{await Promise.reject(7)}catch(e){return 'got '+e}})());
 L(await (async()=>{await 0;try{await Promise.reject(8)}catch(e){return 'got '+e}})());
 // callbacks of builtins
 const ps=[1,2,3].map(async x=>{if(x==2)throw 'two';await 0;return x*2});
 L(JSON.stringify(await Promise.allSettled(ps)));
 const ps2=[3,1,2].map(async x=>x);L(ps2.every(p=>p instanceof Promise),await Promise.all(ps2));
 L([1,2].filter(async()=>false).length,[2,1].sort(async()=>0).length,[1,2].reduce(async(a,x)=>(await a)+x,0) instanceof Promise);
 L(await [1,2,3].reduce(async(a,x)=>(await a)+x,0));
 // arguments, this, closures, extra args
 async function ar(){const b=arguments.length;await 0;return b+':'+[...arguments].join()+this.z}
 L(await ar.call({z:9},1,2,3,4));
 async function cl(){let x=1;const f=()=>++x;f();await 0;f();return x+f()}L(await cl());
 L(await (async(a,...r)=>{await 0;return r.length+a})(1,2,3));
 // self resolution
 let self;self=(async()=>{await 0;return self})();L(await self.catch(e=>e.constructor.name));
 // async generators
 async function* g(){try{const x=yield 1;L('x',x);yield Promise.resolve(2);throw new Error('g')}finally{L('gfin');yield 'f'}}
 const it=g();const rs=[it.next('a'),it.next('b'),it.next('c'),it.next(),it.next(),it.return('q'),it.throw(3)];
 L(JSON.stringify(await Promise.allSettled(rs)).replace(/"reason":\{\}/,'E'));
 const h=g();L(JSON.stringify(await h.return(Promise.resolve(5))),JSON.stringify(await h.next()));
 const k=g();await k.next();L(JSON.stringify(await k.return('e')),JSON.stringify(await k.next()),JSON.stringify(await k.next()));
 L(await g().throw(4).catch(e=>e));L(await g.prototype.__proto__.next.call({}).catch(e=>e.constructor.name));
 for await(const x of [Promise.resolve(1),2])L('fa',x);
 try{for await(const x of (async function*(){yield 1;throw 'z'})())L('fa',x)}catch(e){L(e)}
 const rj=(async function*(){yield Promise.reject('yr')})();L(await rj.next().catch(e=>e),JSON.stringify(await rj.next()));
 // subclass and patched then
 class P2 extends Promise{};const p2=P2.resolve(3);L(await p2,p2.then(()=>{}) instanceof P2);
 const o=Promise.prototype.then;let n=0;Promise.prototype.then=function(...a){n++;return o.apply(this,a)};
 await (async()=>{await 1;await Promise.resolve(2)})();const c1=n;await (async()=>Promise.resolve(1))();const c2=n;Promise.prototype.then=o;L('then calls',c1,c2);
 // constructor lookups count
 let cc=0;const q=Promise.resolve(1);Object.defineProperty(q,'constructor',{get(){cc++;return Promise}});await q;L('ctor',cc);
 // new Promise
 L(await new Promise((r,j)=>{r(1);j(2);r(3)}),await new Promise((r,j)=>{j(1);throw 2}).catch(e=>e),await new Promise(()=>{throw 5}).catch(e=>e));
 // stack lines
 const st=async()=>{const e=new Error('s');return e.stack.split('\n').filter(l=>/at |@/.test(l)).length>=2};L(await st());
 // order of interleaved
 log.push('--');const ord=async(n,k)=>{for(let i=0;i<k;i++){await i;L(n+i)}};await Promise.all([ord('a',3),ord('b',3),tick('c',4)]);
 // async in class, getters, super, new.target
 class K{async m(){return this.v}get g(){return (async()=>this.v)()}static async s(){return new.target}}
 class M extends K{v=4;async m(){const x=await super.m();return x+await super.m()}}
 L(await new M().m(),await new M().g,await K.s());
})().catch(e=>L('FAIL',e&&e.stack||e)).then(()=>{globalThis.answer=log.join('\n')});
