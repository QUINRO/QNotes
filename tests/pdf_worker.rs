#![cfg(windows)]

mod support;

use std::{
    fs, io,
    os::windows::process::CommandExt as _,
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RASTER_WIDTH: u32 = 512;

fn run_worker(source: &Path, destination: &Path) -> io::Result<Output> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_qnotes-native"))
        .arg("--qnotes-render-pdf")
        .arg(source)
        .arg("0")
        .arg(RASTER_WIDTH.to_string())
        .arg(destination)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let deadline = Instant::now() + Duration::from_secs(45);
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            child.kill()?;
            let output = child.wait_with_output()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "PDF worker timed out (PNG published: {})\n{}",
                    destination.is_file(),
                    diagnostics(&output),
                ),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output()
}

fn diagnostics(output: &Output) -> String {
    format!(
        "PDF worker {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    )
}

#[test]
fn worker_renders_a_copied_pdf_and_exits_cleanly() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let original = temp.path().join("original.pdf");
    let copied = temp.path().join("library copy.pdf");
    let destination = temp.path().join("page.png");
    fs::write(&original, support::pdf_fixture())?;
    fs::copy(&original, &copied)?;
    fs::remove_file(&original)?;

    let output = run_worker(&copied, &destination)?;
    let details = diagnostics(&output);
    eprintln!("{details}");
    assert!(
        destination.is_file(),
        "worker did not publish a raster\n{details}"
    );
    let image = image::open(&destination)?.into_rgb8();
    assert!(image.width() >= RASTER_WIDTH);
    assert!(image.width().abs_diff(2 * image.height()) <= 1);
    let mark = image.get_pixel(image.width() / 4, image.height() / 2);
    let paper = image.get_pixel(image.width() * 3 / 4, image.height() / 2);
    assert!(mark.0.iter().all(|&channel| channel < 10), "{mark:?}");
    assert!(paper.0.iter().all(|&channel| channel > 245), "{paper:?}");
    assert!(output.status.success(), "{details}");
    Ok(())
}

#[test]
fn worker_reports_a_missing_pdf_without_publishing_a_raster() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let missing = temp.path().join("missing.pdf");
    let destination = temp.path().join("page.png");

    let output = run_worker(&missing, &destination)?;
    let details = diagnostics(&output);
    eprintln!("{details}");
    assert_eq!(output.status.code(), Some(1), "{details}");
    assert!(!output.stderr.is_empty(), "{details}");
    assert!(!destination.exists(), "{details}");
    Ok(())
}
