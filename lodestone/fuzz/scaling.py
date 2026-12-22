#!/usr/bin/env python3
"""Compiles forms of growing length and reports those whose time grows faster than they do.

    scaling.py QJS [NAME,NAME...]

Nothing interrupts a compilation, so a page must not be able to make one take minutes. Prints the
CPU seconds at 5,000, 20,000 and 60,000 repetitions when the last is above 0.6 s, or an error that
is not a TypeError or ReferenceError of running the program (limits of the engine, mostly).
"""

import pathlib
import resource
import subprocess
import sys
import tempfile


def inside(body):
    return "(function(){" + body + "})"


W = inside
FORMS = {
    "vars": lambda n: W("var " + ",".join(f"v{i}={i}" for i in range(n))),
    "lets": lambda n: W("".join(f"let v{i}={i};" for i in range(n))),
    "lets-cap": lambda n: W(
        "".join(f"let v{i}={i};" for i in range(n))
        + "return ()=>["
        + ",".join(f"v{i}" for i in range(n))
        + "]"
    ),
    "funcs": lambda n: "".join(f"function f{i}(){{return f{i}}}" for i in range(n)),
    "infuncs": lambda n: W("".join(f"function f{i}(){{return f{(i*7)%n}}}" for i in range(n))),
    "blockfuncs": lambda n: "".join(f"{{function f{i}(){{}}}}" for i in range(n)),
    "blockfuncs-let": lambda n: "".join(f"{{function f{i}(){{}}}} let f{i};" for i in range(n)),
    "inblockfuncs": lambda n: W("".join(f"{{function f{i}(){{}}}}" for i in range(n))),
    "plus": lambda n: W("return " + "+".join(["a"] * n)),
    "plusstr": lambda n: W("return " + "+".join(['a+"x"'] * n)),
    "and": lambda n: W("return " + "&&".join(["a"] * n)),
    "comma": lambda n: W(",".join(["a()"] * n)),
    "cases": lambda n: W("switch(x){" + "".join(f"case {i}:f();break;" for i in range(n)) + "}"),
    "cases-fn": lambda n: W(
        "switch(x){" + "".join(f"case {i}:let q{i}=()=>q{i};" for i in range(n)) + "}"
    ),
    "ternary": lambda n: W("return " + "".join(f"a=={i}?{i}:" for i in range(n)) + "0"),
    "elseif": lambda n: W("".join(f"if(a=={i})b({i});else " for i in range(min(n, 900))) + ";"),
    "array": lambda n: "[" + ",".join(["1"] * n) + "]",
    "arrobj": lambda n: "[" + ",".join(["{a:1,b:[2]}"] * n) + "]",
    "obj": lambda n: "({" + ",".join(f"k{i}:1" for i in range(n)) + "})",
    "objdup": lambda n: "({" + ",".join("k:1" for i in range(n)) + "})",
    "tmpl": lambda n: W("return `" + "${a}x" * n + "`"),
    "tagged": lambda n: W("return " + "+".join(["f`x`"] * n)),
    "regex": lambda n: "[" + ",".join(f"/a{i}/" for i in range(n)) + "]",
    "class": lambda n: "class A{" + "".join(f"m{i}(){{}}" for i in range(n)) + "}",
    "fields": lambda n: "class A{" + "".join(f"m{i}={i};" for i in range(n)) + "}",
    "priv": lambda n: "class A{"
    + "".join(f"#m{i}={i};g{i}(){{return this.#m{i}}}" for i in range(n))
    + "}",
    "loops": lambda n: W("for(;;){f();}" * n),
    "trys": lambda n: W("try{f()}catch(e){g(e)}finally{h()}" * n),
    "yield": lambda n: "(function*(){" + "yield a;" * n + "})",
    "await": lambda n: "(async function(){" + "await a;" * n + "})",
    "destr": lambda n: W("var {" + ",".join(f"a{i}=1" for i in range(n)) + "}=x"),
    "destrarr": lambda n: W("[" + ",".join(f"a[{i}]" for i in range(n)) + "]=x"),
    "params": lambda n: "(function(" + ",".join(f"a{i}" for i in range(min(n, 60000))) + "){})",
    "defparams": lambda n: "(function("
    + ",".join(f"a{i}=()=>a{i}" for i in range(min(n, 60000)))
    + "){})",
    "labels": lambda n: W("".join(f"l{i}:for(;;){{break l{i}}}" for i in range(n))),
    "chain": lambda n: W("return a" + ".b()" * n),
    "optchain": lambda n: W("return a" + "?.b" * n),
    "assignchain": lambda n: W("a=" * min(n, 900) + "1"),
    "using": lambda n: W(
        "using a=null;f(a);".join(["{"] * 1)
        + "".join(f"{{using a{i}=null;}}" for i in range(n))
        + "}"
    ),
    "forlet": lambda n: W("".join(f"for(let i{j}=0;i{j}<2;i{j}++)f(()=>i{j});" for j in range(n))),
    "args": lambda n: W("f(" + ",".join(["a"] * n) + ")"),
    "spread": lambda n: W("f(" + ",".join(["...a"] * n) + ")"),
    "evals": lambda n: W('eval("");' * n),
    "evalvars": lambda n: W("".join(f"let v{i};" for i in range(n)) + 'eval("v1")'),
    "evals2": lambda n: W("".join(f'{{let v{i};eval("v{i}")}}' for i in range(n))),
    "with": lambda n: W("with(a){" + "b(c);" * n + "}"),
    "strings": lambda n: "[" + ",".join(f'"s{i}"' for i in range(n)) + "]",
    "nums": lambda n: "[" + ",".join(f"{i}.5" for i in range(n)) + "]",
    "comments": lambda n: "/*a*/" * n,
    "parens": lambda n: "(" * min(n, 900) + "1" + ")" * min(n, 900),
    "iifes": lambda n: "(function(){var a;return a})();" * n,
    "arrows": lambda n: "[" + ",".join(["(a,b)=>a+b"] * n) + "]",
    "arrowparen": lambda n: "[" + ",".join(["(a,b)"] * n) + "]",
    "objpat": lambda n: "[" + ",".join(["({a:b}={})"] * n) + "]",
    "nestfn": lambda n: "(function(a){return " * min(n, 400) + "a" + "})" * min(n, 400),
    "bigstr": lambda n: '"' + "ab\\n" * n * 5 + '"',
    "bigint": lambda n: "9" * n + "n",
    "bignum": lambda n: "9" * n,
}


def cpu():
    return resource.getrusage(resource.RUSAGE_CHILDREN).ru_utime


def main():
    only = sys.argv[2].split(",") if len(sys.argv) > 2 else FORMS
    with tempfile.TemporaryDirectory() as directory:
        script = pathlib.Path(directory) / "form.js"
        for name in only:
            times, error = [], ""
            for count in (5_000, 20_000, 60_000):
                script.write_text(FORMS[name](count) + ";0")
                before = cpu()
                command = [sys.argv[1], str(script)]
                try:
                    done = subprocess.run(command, capture_output=True, text=True, timeout=60)
                    error = done.stderr.strip().split("\n")[0][:80]
                except subprocess.TimeoutExpired:
                    error = "timeout"
                times.append(round(cpu() - before, 3))
                if error == "timeout":
                    break
            expected = not error or error.startswith(("TypeError", "ReferenceError"))
            if times[-1] > 0.6 or not expected:
                print(name, times, error, flush=True)


if __name__ == "__main__":
    main()
