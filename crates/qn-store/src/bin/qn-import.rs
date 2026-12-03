//! `qn-import --state <state.json> --out <new library folder>`
//!
//! Imports a legacy library into a new QNotes 2.0 library folder and verifies it. The legacy files are only read.

use qn_store::{Store, import::import_legacy, store::DB_FILE};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut state, mut out) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--state" => state = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let (Some(state), Some(out)) = (state, out) else {
        eprintln!("usage: qn-import --state <state.json> --out <folder>");
        std::process::exit(2);
    };
    if out.join(DB_FILE).exists() {
        eprintln!("{} already holds a library; refusing to overwrite it", out.display());
        std::process::exit(2);
    }
    let mut store = Store::open(&out).unwrap_or_else(|e| fail(e));
    let report = import_legacy(&state, &mut store).unwrap_or_else(|e| fail(e));
    println!("{report}");
    println!("integrity_check: {}", store.integrity_check().unwrap_or_else(|e| fail(e)));
    std::process::exit(i32::from(!report.is_clean()));
}

fn fail(e: qn_store::Error) -> ! {
    eprintln!("error: {e}");
    std::process::exit(1);
}
