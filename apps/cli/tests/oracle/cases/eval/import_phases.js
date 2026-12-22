// case: import.defer and import.source are calls
(function(){return typeof eval("(function(){return [import.defer('m'),import.source('m')]})")})()
