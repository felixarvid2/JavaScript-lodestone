//! What a script sees when the system has no memory left for it.
use std::process::Command;

/// A buffer larger than the address space allows is an error of the script, not its process.
#[test]
fn a_buffer_without_memory_is_a_range_error() {
    let source = "let out=[];\
        for(const make of [()=>new Int32Array(2**29-1),()=>new ArrayBuffer(2**31-1),\
            ()=>new SharedArrayBuffer(2**31-1)])\
            try{make();out.push('made')}catch(e){out.push(e.name)}\
        print(out.join(),new ArrayBuffer(1<<24).byteLength)";
    let output = Command::new("sh")
        .args(["-c", "ulimit -v 1000000 && exec \"$0\" -e \"$1\""])
        .args([env!("CARGO_BIN_EXE_qjs"), source])
        .output()
        .expect("run qjs under a memory limit");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "RangeError,RangeError,RangeError 16777216",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
