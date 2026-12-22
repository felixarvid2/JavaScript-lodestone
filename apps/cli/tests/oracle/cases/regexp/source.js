// case: source of an escaped line terminator reads back
(function(){var regexp=new RegExp('\\\u2028');return escape(regexp.source)})()
