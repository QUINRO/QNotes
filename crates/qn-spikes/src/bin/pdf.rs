//! S4: PDFium on a worker: open time, first tile, sustained tile rate, text layer, memory.
//!
//! Generates a 500-page text-and-vector PDF with PDFium itself, then measures. The generated file
//! is small, so this measures renderer speed and per-page cost, not the 300 MB file-size case.

use pdfium_render::prelude::*;
use qn_spikes::{gfx::{qpc, qpc_to_ms}, stats::Samples};
use std::time::Instant;
use windows::Win32::System::{ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS}, Threading::GetCurrentProcess};

fn rss_mb() -> f64 {
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        c.WorkingSetSize as f64 / 1e6
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pages: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(500);
    let path = std::env::temp_dir().join("qn_spike_500.pdf");

    let t = Instant::now();
    let dll = std::path::PathBuf::from(std::env::var("USERPROFILE")?).join(".cache/pdfium-bundled/pdfium-8066/pdfium.dll");
    let pdfium = Pdfium::new(Pdfium::bind_to_library(&dll)?);
    println!("bind (download on first run): {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    println!("rss after bind: {:.0} MB", rss_mb());

    // ---- generate (raw PDF writer: object 1 catalog, 2 pages, 3 font, then page+content pairs) ----
    let t = Instant::now();
    {
        let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
        let mut offsets: Vec<usize> = Vec::new();
        let mut obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, body: String| {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", offsets.len(), body).as_bytes());
        };
        let kids: String = (0..pages).map(|i| format!("{} 0 R ", 4 + i * 2)).collect();
        obj(&mut out, &mut offsets, "<< /Type /Catalog /Pages 2 0 R >>".into());
        obj(&mut out, &mut offsets, format!("<< /Type /Pages /Count {pages} /Kids [{kids}] >>"));
        obj(&mut out, &mut offsets, "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>".into());
        for n in 0..pages {
            let mut s = String::new();
            s.push_str("BT /F1 10 Tf 48 780 Td 15 TL\n");
            for line in 0..48 {
                s.push_str(&format!("(Page {n} line {line}: the quick brown fox jumps over the lazy dog, integral of x squared dx equals x cubed over three plus C.) '\n"));
            }
            s.push_str("ET\n0.16 0.35 0.78 rg 0.78 0.86 1 RG\n");
            for r in 0..12 {
                s.push_str(&format!("{} 60 50 {} re B\n", 40 + r * 40, 40 + (r % 5) * 20));
            }
            obj(&mut out, &mut offsets, format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", 5 + n * 2));
            obj(&mut out, &mut offsets, format!("<< /Length {} >>\nstream\n{}endstream", s.len(), s));
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
        for o in &offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1).as_bytes());
        std::fs::write(&path, out)?;
    }
    let size = std::fs::metadata(&path)?.len();
    println!("generated {pages} pages, {:.1} MB in {:.0} ms ({})", size as f64 / 1e6, t.elapsed().as_secs_f64() * 1000.0, path.display());

    // ---- open ----
    let rss0 = rss_mb();
    let t0 = qpc();
    let doc = pdfium.load_pdf_from_file(&path, None)?;
    let n = doc.pages().len();
    println!("open + page count ({n} pages): {:.1} ms", qpc_to_ms(qpc() - t0));

    // ---- first page ----
    let t0 = qpc();
    let page = doc.pages().get(0)?;
    let bmp = page.render_with_config(&PdfRenderConfig::new().set_target_width(1024))?;
    println!("first page, 1024 px wide: {:.1} ms ({}x{})", qpc_to_ms(qpc() - t0), bmp.width(), bmp.height());

    // ---- tile rates ----
    for (label, width) in [("thumbnail 256 px", 256), ("fit-width 1000 px", 1000), ("zoomed 2000 px", 2000), ("zoomed 3000 px", 3000)] {
        let mut s = Samples::default();
        for i in 0..60usize {
            let page = doc.pages().get(((i * 7) as i32) % n as i32)?;
            let t0 = qpc();
            let bmp = page.render_with_config(&PdfRenderConfig::new().set_target_width(width))?;
            let _bytes = bmp.as_raw_bytes().len();
            s.push(qpc_to_ms(qpc() - t0));
        }
        println!("{}", s.summary(&format!("render {label}")));
    }
    println!("rss after rendering: {:.0} MB (delta {:.0} MB)", rss_mb(), rss_mb() - rss0);

    // ---- sequential flick: pages 0..120 at fit-width ----
    let t0 = qpc();
    for i in 0..120i32 {
        let page = doc.pages().get(i)?;
        let _ = page.render_with_config(&PdfRenderConfig::new().set_target_width(1000))?;
    }
    let total = qpc_to_ms(qpc() - t0);
    println!("flick through 120 pages at 1000 px: {:.0} ms total, {:.1} ms/page", total, total / 120.0);

    // ---- text layer ----
    let t0 = qpc();
    let page = doc.pages().get(250)?;
    let text = page.text()?;
    let chars = text.chars().len();
    let first = text.chars().iter().next().and_then(|c| c.loose_bounds().ok());
    println!("text layer page 250: {chars} chars, extracted in {:.1} ms, first char box {:?}", qpc_to_ms(qpc() - t0), first.map(|b| (b.left().value, b.bottom().value)));

    // ---- search across the document ----
    let t0 = qpc();
    let mut hits = 0usize;
    for i in 0..n as i32 {
        let page = doc.pages().get(i)?;
        let text = page.text()?;
        let search = text.search("cubed", &PdfSearchOptions::new())?;
        while search.find_next().is_some() {
            hits += 1;
        }
    }
    println!("search 'cubed' across {n} pages: {hits} hits in {:.0} ms", qpc_to_ms(qpc() - t0));

    // ---- select-by-rectangle style query on page 250 ----
    let t0 = qpc();
    let r = PdfRect::new_from_values(0.0, 700.0, 300.0, 800.0);
    let s = page.text()?.inside_rect(r);
    println!("text inside a rectangle: {} chars in {:.2} ms", s.len(), qpc_to_ms(qpc() - t0));
    println!("final rss: {:.0} MB", rss_mb());
    Ok(())
}
