// What a script can see of resolving functions and of the promises `then`
// returns. records.txt is what V8 answers.
const log=[];const L=(...a)=>log.push(a.join(' '));
const show=o=>Reflect.ownKeys(o).map(k=>{const d=Object.getOwnPropertyDescriptor(o,k);
 return `${String(k)}=${JSON.stringify(d.value)}/${+d.writable}${+d.enumerable}${+d.configurable}`}).join(' ');
const pair=()=>{let f;const p=new Promise((...a)=>{f=a});return {p,resolve:f[0],reject:f[1],count:f.length}};
const watch=(name,p)=>p.then(v=>L(name,'ok',typeof v,String(v)),e=>L(name,'no',e instanceof TypeError?'TypeError':String(e&&e.message||e)));

// the functions as objects
{
 const {resolve,reject,count}=pair();
 L(count,typeof resolve,typeof reject,resolve===reject);
 L(show(resolve),'|',show(reject));
 L(Object.getPrototypeOf(resolve)===Function.prototype,resolve instanceof Function,Object.isExtensible(reject));
 L(resolve.hasOwnProperty('prototype'),'length' in resolve,resolve.length,JSON.stringify(resolve.name));
 try{new resolve()}catch(e){L(e instanceof TypeError)}
}
// each operation on a pair nothing has looked at yet
{
 const one=f=>{const {resolve}=pair();const r=f(resolve);L(String(r),show(resolve))};
 one(f=>{f.x=1;return f.x});
 one(f=>delete f.name);
 one(f=>delete f.length);
 one(f=>{f.name='n';return f.name});
 one(f=>Object.defineProperty(f,'name',{value:'q'}).name);
 one(f=>Object.freeze(f)===f);
 one(f=>Object.keys(f).length);
 one(f=>{let s='';for(const k in f)s+=k;return s});
 one(f=>f.bind(null).name+f.bind(null).length);
 one(f=>Object.assign({},f).name);
 one(f=>Object.setPrototypeOf(f,null)===f);
 one(f=>Object.prototype.toString.call(f));
}
// the first call decides, whichever and however late
{
 const a=pair();a.resolve(1);a.resolve(2);a.reject(3);watch('a',a.p);
 const b=pair();b.reject(1);b.resolve(2);b.reject(3);watch('b',b.p);
 const c=pair();c.resolve(c.p);c.resolve(1);watch('c',c.p);
 const d=pair();watch('d',d.p);setTimeoutish(9,()=>{d.resolve('late');d.reject('later')});
 const e=pair();L(e.resolve.call(null),e.reject.apply(undefined,[1]),Reflect.apply(e.resolve,null,[]));watch('e',e.p);
 const f=pair();[4,5,6].forEach(f.resolve);watch('f',f.p);
 watch('g',new Promise((r,j)=>{r(1);throw 2}));
 watch('h',new Promise((r,j)=>{throw 2}));
 watch('i',new Promise((r,j)=>{j(1);throw 2}));
}
// every executor gets both functions that can tell
{
 const n=(name,f)=>{try{watch('exec '+name,new Promise(f))}catch(e){L(name,e instanceof TypeError)}};
 const t=x=>typeof x;let out;
 n('none',()=>{throw 1});n('one',r=>r(1));n('one throws',r=>{throw 1});n('both',(r,j)=>j(t(r)+t(j)));
 n('one late throw',r=>{r(1);throw 2});n('thenable throw',r=>{r({then(q){q('q')}});throw 2});
 n('default',(r,j=5)=>r(t(j)));n('rest',(...a)=>a[1](a.length));n('rest after',(r,...a)=>r(a.length));
 n('pattern',(r,{length})=>r(length));n('three',(r,j,k)=>r(t(k)));
 n('arguments',function(){arguments[1](arguments.length)});n('arguments 1',function(r){r(arguments.length)});
 n('inner',function(r){(()=>arguments[1]('i'))()});n('eval',function(r){eval('arguments[1]')('e')});
 n('eval arrow',r=>r(eval('typeof j')));n('strict',function(r){'use strict';r(arguments.length+t(this))});
 n('bound',function(a,r,j){j(a+t(r))}.bind(null,'b'));n('bound one',function(a,r){r(a)}.bind(null,'b'));
 n('proxy',new Proxy(r=>r(1),{apply(f,self,a){L('apply',a.length);return f(...a)}}));
 n('plain proxy',new Proxy((r,j)=>j(2),{}));n('async',async(r)=>{await 0;r('async')});
 n('async throws',async(r)=>{out=r;throw 0});n('generator',function*(r,j){r(1)});out('out');
 n('method',{m(r){r(t(super.x))}}.m);n('native',Array.of);n('not one',{});n('class',class{});
 n('function',new Function('r','r(typeof j)'));n('deep',function(r){return (function(){return r(arguments.length)})()});
}
// a thenable gets a pair of its own: the first stays used, and so on
{
 const seen=[];let depth=0;
 const next=v=>({then(r,j){seen.push([r,j]);v(r,j)}});
 const {p,resolve,reject}=pair();
 resolve(next(r=>{resolve('old');reject('old');
  r(next((r2,j2)=>{seen[0][0]('old');seen[0][1]('old');
   r2(next((r3,j3)=>{seen[1][0]('old');j2('old');j3('third');r3('old');throw 'old'}))}))}));
 resolve('old');
 p.then(v=>L('chain ok',v),e=>{L('chain no',e,seen.length,new Set([resolve,reject,...seen.flat()]).size);
  for(const [r,j] of seen){r('x');j('x')}
  watch('chain after',p)});
 watch('get',new Promise(r=>r({get then(){throw new Error('getter')}})));
 watch('never read twice',new Promise(r=>{let n=0;const t={get then(){L('read',++n);return undefined}};r(t);r(t)}));
 watch('calls then throws',Promise.resolve({then(r){r('kept');throw 'lost'}}));
 watch('native then',new Promise(r=>r(Promise.resolve('inner'))));
 watch('native no',new Promise(r=>r(Promise.reject('inner'))));
}
// what `then` returns keeps its handlers to itself until they run
{
 const {p,resolve}=pair();
 const x=p.then(v=>{L('x ran',v);return v+1},e=>L('BAD'));
 L(show(x),x instanceof Promise,x.constructor===Promise,Object.keys(x).length);
 const y=x.then(undefined,()=>L('BAD')).then(null,3).then({}, 'x').then();
 watch('y',y);
 watch('x twice',x);watch('x twice',x);
 watch('caught',x.then(v=>{throw v}).catch(v=>{L('catch',v);return v*2}).finally((...a)=>L('finally',a.length)));
 watch('skip',Promise.reject('r').then(()=>L('BAD')).then(()=>L('BAD')));
 watch('both',Promise.reject('r').then(()=>L('BAD'),v=>v+'!'));
 watch('self',(()=>{const q=Promise.resolve().then(()=>q);return q})());
 watch('to thenable',Promise.resolve().then(()=>({then(r){r('t')}})));
 watch('to promise',Promise.resolve().then(()=>Promise.resolve('p')));
 watch('to rejected',Promise.resolve().then(()=>Promise.reject('p')));
 watch('non error',Promise.resolve().then(()=>{throw undefined}));
 resolve(1);
}
// other constructors have functions of their own
{
 class P extends Promise{constructor(f){super((r,j)=>f(v=>{L('P resolve',typeof v);r(v)},j))}}
 const p=P.resolve(1).then(v=>v+1);L(p instanceof P);watch('sub',p);
 const s=Promise.resolve(5);s.constructor={[Symbol.species]:function(f){L('species',f.length);f(v=>L('own resolve',v),()=>{});this.mine=1}};
 L(s.then(v=>v*2).mine);
 const w=Promise.withResolvers();L(Object.keys(w),show(w.resolve));w.reject('w');watch('w',w.promise);
 watch('all',Promise.all([1,Promise.resolve(2),{then(r){r(3);r(4)}}]));
 watch('any',Promise.any([Promise.reject(1),new Promise((r,j)=>j(2))]).catch(e=>e.errors.join()));
 watch('settled',Promise.allSettled([Promise.reject(1),2]).then(a=>a.map(o=>o.status).join()));
 watch('race',Promise.race([new Promise(()=>{}),Promise.resolve('fast')]));
}
// awaits and `then` on the same promise, in order
(async()=>{
 const {p,resolve}=pair();
 (async()=>{L('await 1',await p)})();p.then(v=>L('then 2',v));(async()=>{L('await 3',await p)})();
 const q=p.then(v=>v+1);(async()=>{L('await q',await q)})();q.then(v=>L('then q',v));
 resolve(7);L('sync');
 let s=0;for(let i=0;i<50;i++)s+=await new Promise(r=>r(i));L('sum',s);
 let c=Promise.resolve(0);for(let i=0;i<50;i++)c=c.then(x=>x+1);L('chain',await c);
})();
function setTimeoutish(n,f){let p=Promise.resolve();while(n--)p=p.then(()=>{});p.then(f)}
var answer={toString:()=>log.join('\n')};
