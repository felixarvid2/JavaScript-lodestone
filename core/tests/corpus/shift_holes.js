// `shift` of an array lengthened past its storage panicked.
var c = []; c.push(1); c.length=0; c.length = 2; print(c.shift(), c.length)
var d = new Array(0); d.push(0); d.pop(); d.length = 2; print(d.shift(), d.length)
var e = []; e.length = 3; print(e.shift(), e.length)
