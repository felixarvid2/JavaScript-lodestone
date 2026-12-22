// case: the proposed iterator functions exist
[typeof Iterator.zip,typeof Iterator.zipKeyed].concat(['chunks','windows','includes','join'].map(function(name){return typeof Iterator.prototype[name]})).join()
