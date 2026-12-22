// case: waitAsync gives a settled result for an unequal value
(function(){var result=Atomics.waitAsync(new Int32Array(new SharedArrayBuffer(4)),0,1);return result.async+'|'+result.value})()
