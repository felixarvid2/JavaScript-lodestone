#!/usr/bin/env python3
# run.py GEN QJS FIRST LAST : batches FIRST..LAST of 100 seeded cases, in node
# and in qjs, compared line by line. Scratch files go to $FUZZ_OUT.
import sys, subprocess, os, importlib.util, random, tempfile
D = os.path.dirname(os.path.abspath(__file__))
OUT = os.environ.get('FUZZ_OUT') or tempfile.mkdtemp(prefix='fuzz-')
gen, q, a, b = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
per = 100
spec = importlib.util.spec_from_file_location('g', gen); g = importlib.util.module_from_spec(spec); spec.loader.exec_module(g)
prel = open(D + '/prelude.js').read()
def ex(cmd):
    try:
        r = subprocess.run(cmd, capture_output=True, timeout=30, env=dict(os.environ, TZ=os.environ.get('TZ','UTC')))
        return r.returncode, r.stdout.decode('utf-8', 'replace'), r.stderr.decode('utf-8', 'replace')
    except subprocess.TimeoutExpired:
        return -999, '', 'timeout'
bad = 0; shown = 0
name = os.path.basename(gen)[:-3] + os.environ.get('TAG', '')
for batch in range(a, b):
    cases = []
    for i in range(per):
        seed = batch * per + i
        r = random.Random(seed)
        cases.append((seed, g.gen(r)))
    src = prel + getattr(g, 'PRE', '') + '\n'.join(g.wrap(s, c) if hasattr(g, 'wrap') else 'run(%d, function () {\n%s\n});' % (s, c) for s, c in cases) + getattr(g, 'POST', '')
    p = OUT + '/p_%s.js' % name
    open(p, 'w').write(src)
    rn = ex(['node', p]); rq = ex([q, p])
    if rq[0] < 0 or 'panicked' in rq[2]:
        print('CRASH batch', batch, rq[0], rq[2][:500]); open(OUT + '/crash_%s_%d.js' % (name, batch), 'w').write(src); bad += 1; continue
    if hasattr(g, 'norm'): rn = (rn[0], g.norm(rn[1]), rn[2]); rq = (rq[0], g.norm(rq[1]), rq[2])
    if rn[1] != rq[1] or (rn[0] != 0) != (rq[0] != 0):
        ln = rn[1].split('\n'); lq = rq[1].split('\n')
        n = 0
        for x, y in zip(ln, lq):
            if x != y:
                n += 1
                if n <= 2 and shown < 25:
                    seed = x.split(' ')[0]
                    c = dict((str(s), c) for s, c in cases).get(seed)
                    print('--- seed', seed); print(c); print(' node', x[:600]); print(' qjs ', y[:600]); shown += 1
        bad += n
        if n == 0:
            print('--- batch', batch, 'rc', rn[0], rq[0], len(ln), len(lq), rn[2][:400], rq[2][:400]); bad += 1; open(OUT + '/bad_%s_%d.js' % (name, batch), 'w').write(src)
print(name, 'cases', (b - a) * per, 'differences', bad)
print('scratch files in', OUT)
