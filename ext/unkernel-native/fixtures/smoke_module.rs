// The G1 smoke module (tasks.md 2.2, 2.3), assembled byte by byte so it can
// use the overlong `call_indirect` table index the kernel uses
// (target feature call-indirect-overlong), which text-format tools would
// encode canonically.
//
// Imports env.memory (1 page). Table of 2 funcref: [add1, id64].
// Functions (index: name, type):
//   0 add1      (i32) -> i32           x + 1
//   1 id64      (i64) -> i64           x
//   2 pair      () -> (i32, i64)       (7, 9)          multivalue
//   3 call      (i32 idx, i32 x) -> i32  call_indirect type 0, table index
//                                       encoded overlong (0x80 0x00)
//   4 load      (i32 addr) -> i32
//   5 store     (i32 addr, i32 v)
//   6 pairsum   () -> i64              i64(pair.0) + pair.1 = 16
//   7 start     ()                     stores 0xC0FFEE at address 16
//   8 boom      ()                     unreachable
//   9 recurse   (i32 x) -> i32         unbounded, non-tail recursion

const I32: u8 = 0x7f;
const I64: u8 = 0x7e;

fn uleb(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn sleb(mut v: i64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0);
        out.push(if done { b } else { b | 0x80 });
        if done {
            return;
        }
    }
}

fn section(id: u8, body: Vec<u8>, out: &mut Vec<u8>) {
    out.push(id);
    uleb(body.len() as u64, out);
    out.extend(body);
}

fn name(s: &str, out: &mut Vec<u8>) {
    uleb(s.len() as u64, out);
    out.extend(s.as_bytes());
}

fn functype(params: &[u8], results: &[u8], out: &mut Vec<u8>) {
    out.push(0x60);
    uleb(params.len() as u64, out);
    out.extend(params);
    uleb(results.len() as u64, out);
    out.extend(results);
}

pub fn bytes() -> Vec<u8> {
    let mut m = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

    // Types.
    let types: [(&[u8], &[u8]); 7] = [
        (&[I32], &[I32]),      // 0
        (&[I64], &[I64]),      // 1
        (&[], &[I32, I64]),    // 2
        (&[I32, I32], &[]),    // 3
        (&[], &[]),            // 4
        (&[], &[I64]),         // 5
        (&[I32, I32], &[I32]), // 6
    ];
    let mut b = Vec::new();
    uleb(types.len() as u64, &mut b);
    for (p, r) in types {
        functype(p, r, &mut b);
    }
    section(1, b, &mut m);

    // Import env.memory, min 1 page, no max.
    let mut b = vec![1];
    name("env", &mut b);
    name("memory", &mut b);
    b.extend([0x02, 0x00, 0x01]);
    section(2, b, &mut m);

    // Functions -> types.
    let funcs = [0u8, 1, 2, 6, 0, 3, 5, 4, 4, 0];
    let mut b = Vec::new();
    uleb(funcs.len() as u64, &mut b);
    b.extend(funcs);
    section(3, b, &mut m);

    // Table: funcref, min 2, no max.
    section(4, vec![1, 0x70, 0x00, 0x02], &mut m);

    // Exports.
    let exports = [("call", 3u8), ("load", 4), ("store", 5), ("pairsum", 6), ("boom", 8), ("recurse", 9)];
    let mut b = Vec::new();
    uleb(exports.len() as u64, &mut b);
    for (n, f) in exports {
        name(n, &mut b);
        b.extend([0x00, f]);
    }
    section(7, b, &mut m);

    // Start.
    section(8, vec![7], &mut m);

    // Element segment: active, table 0, offset 0, [0, 1].
    section(9, vec![1, 0x00, 0x41, 0x00, 0x0b, 2, 0, 1], &mut m);

    // Code.
    let mut start_body = vec![0x00, 0x41, 0x10, 0x41];
    sleb(0xC0FFEE, &mut start_body);
    start_body.extend([0x36, 0x02, 0x00, 0x0b]);
    let bodies: Vec<Vec<u8>> = vec![
        vec![0x00, 0x20, 0x00, 0x41, 0x01, 0x6a, 0x0b],                   // add1
        vec![0x00, 0x20, 0x00, 0x0b],                                     // id64
        vec![0x00, 0x41, 0x07, 0x42, 0x09, 0x0b],                         // pair
        vec![0x00, 0x20, 0x01, 0x20, 0x00, 0x11, 0x00, 0x80, 0x00, 0x0b], // call: overlong table 0
        vec![0x00, 0x20, 0x00, 0x28, 0x02, 0x00, 0x0b],                   // load
        vec![0x00, 0x20, 0x00, 0x20, 0x01, 0x36, 0x02, 0x00, 0x0b],       // store
        // pairsum: (local i64) call pair; local.set 0; i64.extend_i32_u; local.get 0; i64.add
        vec![0x01, 0x01, I64, 0x10, 0x02, 0x21, 0x00, 0xad, 0x20, 0x00, 0x7c, 0x0b],
        start_body,
        vec![0x00, 0x00, 0x0b], // boom
        // recurse: mem[0] = x; r = recurse(x + 1); r + mem[0]
        vec![
            0x00, 0x41, 0x00, 0x20, 0x00, 0x36, 0x02, 0x00, 0x20, 0x00, 0x41, 0x01, 0x6a, 0x10, 0x09, 0x41,
            0x00, 0x28, 0x02, 0x00, 0x6a, 0x0b,
        ],
    ];
    let mut b = Vec::new();
    uleb(bodies.len() as u64, &mut b);
    for body in bodies {
        uleb(body.len() as u64, &mut b);
        b.extend(body);
    }
    section(10, b, &mut m);
    m
}
