# SPDX-License-Identifier: MIT
"""Compare the two read loops on a deterministic short-read source."""
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROGRAM = r"""
use std::{io::Read, time::Instant};
const CHUNK: usize = 65536;

fn main() {
    let input = vec![42u8; CHUNK * 2 + 39];
    let mut buf = Vec::with_capacity(CHUNK);
    buf.push(7);
    let mut source = input.as_slice();
    let start = Instant::now();
    let n = append_stream(&mut buf, |out| {
        let len = out.len().min(17);
        source.read(&mut out[..len])
    }).unwrap();
    let ns = start.elapsed().as_nanos();
    assert_eq!(n, input.len());
    assert_eq!(buf[0], 7);
    assert_eq!(&buf[1..], input);
    println!("{ns}");
}
"""


def build(work, name, source):
    # Compile the private function verbatim, without exposing a benchmark API.
    start = source.index("fn append_stream")
    end = source.index("\n}", start) + 2
    path = work / name
    path.with_suffix(".rs").write_text(source[start:end] + PROGRAM)
    subprocess.run(["rustc", "--edition=2021", "-O", "-C", "lto", "-C", "codegen-units=1",
                    path.with_suffix(".rs"), "-o", path], check=True)
    return path


with tempfile.TemporaryDirectory() as directory:
    work = Path(directory)
    first = subprocess.check_output(
        ["git", "show", "4024ba51a76263fdb7709831171938323f4224b0:src/file_system.rs"],
        cwd=ROOT, text=True)
    workers = [build(work, "first", first),
               build(work, "reuse", (ROOT / "src/file_system.rs").read_text())]
    print("pair,first_ns,reuse_ns")
    for pair in range(-2, 12):
        result = {exe.name: int(subprocess.check_output([exe], timeout=30))
                  for exe in (workers if pair % 2 == 0 else reversed(workers))}
        if pair >= 0:
            print(pair, result["first"], result["reuse"], sep=",")
